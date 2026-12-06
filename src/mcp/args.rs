//! What each MCP tool takes. The doc comments are what the agent reads about each argument.

use schemars::JsonSchema;
use serde::Deserialize;

use crate::{
    hid::Button,
    keyboard::Key,
    phone::{Direction, Until},
    screen::{Format, Region},
    shortcuts::SystemView,
};

/// What to look at once an action's effect on the screen has settled.
#[derive(Debug, Clone, Copy, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Then {
    Elements,
    Screenshot,
}

/// The `then` argument the action tools share.
#[derive(Deserialize, JsonSchema)]
pub struct Look {
    /// After the action, wait for the screen to settle (at most about 3 s) and return "elements" or a
    /// "screenshot" of it, saving a separate call.
    pub then: Option<Then>,
}

#[derive(Deserialize, JsonSchema)]
pub struct ScreenshotArgs {
    /// "jpeg" (the default) is small and fine for reading the screen; "png" is exact.
    #[serde(default)]
    pub format: Format,
    /// Only this part of the screen, in points. Its top-left corner is the image's (0, 0).
    pub region: Option<Region>,
    /// Outline each element list_elements lists and label it with its number, to match what you see to an
    /// element you can tap by number. Takes about as long again as a plain screenshot.
    #[serde(default)]
    pub marked: bool,
}

#[derive(Deserialize, JsonSchema)]
pub struct TapArgs {
    /// Distance from the left edge, in points.
    pub x: f64,
    /// Distance from the top edge, in points.
    pub y: f64,
    /// How many taps in quick succession: 2 for a double tap, 3 for a triple tap. Defaults to 1.
    #[serde(default = "one")]
    pub count: u32,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct LongPressArgs {
    pub x: f64,
    pub y: f64,
    /// How long to hold, in milliseconds. Defaults to 1000.
    #[serde(default = "default_hold_ms")]
    pub duration_ms: u64,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct SwipeArgs {
    pub from_x: f64,
    pub from_y: f64,
    pub to_x: f64,
    pub to_y: f64,
    /// How long the finger takes to move, in milliseconds. Defaults to 300. Slower swipes scroll less.
    #[serde(default = "default_swipe_ms")]
    pub duration_ms: u64,
    /// How long to hold still before moving, in milliseconds. Defaults to 0. About 1000 picks up an app icon
    /// or a list row to drag it.
    #[serde(default)]
    pub hold_ms: u64,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct ButtonArgs {
    pub button: Button,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct ViewArgs {
    pub view: SystemView,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct TextArgs {
    /// The text to type. Only characters on a US keyboard work; "\n" presses Return.
    pub text: String,
    /// Select everything in the field first, so the text replaces it. With empty text, clears the field.
    #[serde(default)]
    pub replace: bool,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct KeyArgs {
    pub key: Key,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct AppArgs {
    /// The app's name as shown under its icon, such as "Clock", or its bundle ID.
    pub app: String,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct FindArgs {
    /// Text the element shows. An exact label is preferred over one that only contains the text.
    pub text: Option<String>,
    /// Instead of text: the element's number, which list_elements shows in brackets, such as 12 for
    /// `[12] Button "Done"`. An element keeps its number while it stays on screen.
    #[serde(rename = "ref")]
    pub number: Option<u32>,
    /// Only elements of this kind, as list_elements shows them, such as "Button", "Cell" or "TextField".
    pub kind: Option<String>,
    /// If it isn't on screen, scroll down to look for it, until it shows or the content can't move further.
    #[serde(default)]
    pub scroll: bool,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct ScrollArgs {
    /// "down" shows what's below, "up" what's above, and "left" and "right" what's beside.
    pub direction: Direction,
    /// Text shown inside the area to scroll, when there's more than one, such as a row of cards. Without it,
    /// the area in the middle of the screen scrolls.
    pub within: Option<String>,
    #[serde(flatten)]
    pub look: Look,
}

/// Which way to move a slider, stepper or picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Change {
    Up,
    Down,
}

#[derive(Deserialize, JsonSchema)]
pub struct AdjustArgs {
    /// Text the slider, stepper or picker shows, such as its label or value.
    pub text: String,
    /// "up" or "down".
    pub direction: Change,
    /// How many steps to move. Defaults to 1.
    #[serde(default = "one")]
    pub steps: u32,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct GoBackArgs {
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct WaitArgs {
    /// Text to wait for.
    pub text: String,
    /// Wait until the text "appears" (the default) or "disappears", such as a loading message.
    #[serde(default)]
    pub until: Until,
    /// How long to wait, in milliseconds. Defaults to 5000.
    #[serde(default = "default_wait_ms")]
    pub timeout_ms: u64,
}

#[derive(Deserialize, JsonSchema)]
pub struct UrlArgs {
    /// A web address or any link an installed app handles, such as "maps://?q=coffee".
    pub url: String,
    #[serde(flatten)]
    pub look: Look,
}

#[derive(Deserialize, JsonSchema)]
pub struct LocationArgs {
    /// Degrees north of the equator, from -90 to 90.
    pub latitude: f64,
    /// Degrees east of Greenwich, from -180 to 180.
    pub longitude: f64,
}

/// One action in a batch: an action tool's name, holding that tool's arguments.
#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    Tap(TapArgs),
    LongPress(LongPressArgs),
    Swipe(SwipeArgs),
    TapElement(FindArgs),
    Scroll(ScrollArgs),
    Adjust(AdjustArgs),
    GoBack(GoBackArgs),
    TypeText(TextArgs),
    PressKey(KeyArgs),
    PressButton(ButtonArgs),
    OpenSystemView(ViewArgs),
    WaitForText(WaitArgs),
    LaunchApp(AppArgs),
    OpenUrl(UrlArgs),
}

#[derive(Deserialize, JsonSchema)]
pub struct BatchArgs {
    /// The actions, in order, such as [{"tap_element": {"text": "Search"}}, {"type_text": {"text":
    /// "coffee\n"}}].
    pub steps: Vec<Step>,
}

pub fn one() -> u32 {
    1
}

pub fn default_hold_ms() -> u64 {
    1000
}

pub fn default_swipe_ms() -> u64 {
    300
}

pub fn default_wait_ms() -> u64 {
    5000
}
