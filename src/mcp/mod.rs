//! The MCP tools an agent sees.
//!
//! Each tool is a thin wrapper around a [`Phone`] method. Failures come back as tool errors with a readable
//! message, not as protocol errors, so the agent can see what went wrong and decide what to do next.

mod args;
mod batch;
mod look;

use look::element_lines;

use std::time::Duration;

use anyhow::anyhow;
use args::*;
use base64::{Engine, engine::general_purpose::STANDARD as BASE64};
use rmcp::{
    ErrorData, ServerHandler,
    handler::server::wrapper::Parameters,
    model::{CallToolResult, ContentBlock},
    tool, tool_handler, tool_router,
};

use crate::{
    apps::App,
    hid::Button,
    location::Coordinate,
    phone::{Front, Readback, Sender, Tapped, Until, Waited, pages},
    screen::Point,
    worker::Worker,
};

#[derive(Clone)]
pub struct Tools {
    phone: Worker,
}

#[tool_router]
impl Tools {
    pub fn new(phone: Worker) -> Self {
        Self { phone }
    }

    #[tool(
        description = "Name, model and iOS version of the iPhone, its screen size in points when held \
                          upright, and the app in front."
    )]
    async fn status(&self) -> Result<CallToolResult, ErrorData> {
        let result = self
            .phone
            .run(|p| {
                Box::pin(async move {
                    let info = p.info().await?;
                    Ok(match p.front().await {
                        Some(Front::App(app)) => format!("{info} In front: {app}."),
                        Some(Front::System) => format!(
                            "{info} No app is in front: the Home Screen, the Lock Screen or another \
                             system view is showing."
                        ),
                        None => info,
                    })
                })
            })
            .await;
        Ok(text(result))
    }

    #[tool(
        description = "A screenshot of the iPhone, one pixel per point, as JPEG unless png is asked for. \
                          A region shows just part of the screen, for a closer look at small things. Marked \
                          outlines the elements and labels them with their numbers."
    )]
    async fn screenshot(
        &self,
        Parameters(args): Parameters<ScreenshotArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let ScreenshotArgs { format, region, marked } = args;
        Ok(match self.phone.run(move |p| Box::pin(p.screenshot(region, format, marked))).await {
            Ok(image) => CallToolResult::success(vec![ContentBlock::image(
                BASE64.encode(image),
                format.mime_type(),
            )]),
            Err(e) => failure(e),
        })
    }

    #[tool(
        description = "Tap the screen at (x, y), in points, once or several times in quick succession."
    )]
    async fn tap(
        &self,
        Parameters(args): Parameters<TapArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let at = Point { x: args.x, y: args.y };
        let count = args.count;
        Ok(self
            .act(args.look, move |p| {
                Box::pin(async move {
                    p.tap(at, count).await?;
                    Ok(match count {
                        1 => format!("Tapped ({}, {}).", at.x, at.y),
                        n => format!("Tapped ({}, {}) {n} times.", at.x, at.y),
                    })
                })
            })
            .await)
    }

    #[tool(description = "Touch and hold at (x, y), in points.")]
    async fn long_press(
        &self,
        Parameters(args): Parameters<LongPressArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let at = Point { x: args.x, y: args.y };
        let ms = args.duration_ms;
        Ok(self
            .act(args.look, move |p| {
                Box::pin(async move {
                    p.long_press(at, Duration::from_millis(ms)).await?;
                    Ok(format!("Held ({}, {}) for {ms} ms.", at.x, at.y))
                })
            })
            .await)
    }

    #[tool(
        description = "Drag one finger in a straight line, in points, for gestures; scroll is steadier for \
                          reading on. Hold first to drag things such as app icons."
    )]
    async fn swipe(
        &self,
        Parameters(args): Parameters<SwipeArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let from = Point { x: args.from_x, y: args.from_y };
        let to = Point { x: args.to_x, y: args.to_y };
        let hold = Duration::from_millis(args.hold_ms);
        let duration = Duration::from_millis(args.duration_ms);
        Ok(self
            .act(args.look, move |p| {
                Box::pin(async move {
                    p.swipe(from, to, hold, duration).await?;
                    Ok(format!("Swiped from ({}, {}) to ({}, {}).", from.x, from.y, to.x, to.y))
                })
            })
            .await)
    }

    #[tool(
        description = "Press a hardware button: home, lock, volume_up or volume_down. After lock, says \
                       whether the iPhone locked."
    )]
    async fn press_button(
        &self,
        Parameters(args): Parameters<ButtonArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let button = args.button;
        Ok(self
            .act(args.look, move |p| {
                Box::pin(async move {
                    p.press_button(button, Sender::Agent).await?;
                    if button != Button::Lock {
                        return Ok("Pressed.".to_owned());
                    }
                    // A press can be lost without an error, so say whether the phone locked.
                    Ok(if p.locks_soon().await? {
                        "Pressed. The iPhone is locked.".to_owned()
                    } else {
                        "Pressed, but the iPhone doesn't report being locked. It may have no passcode, or \
                         wait a while before asking for it. Take a screenshot to check."
                            .to_owned()
                    })
                })
            })
            .await)
    }

    #[tool(
        description = "Open a system view: app_switcher, control_center, notification_center or spotlight."
    )]
    async fn open_system_view(
        &self,
        Parameters(args): Parameters<ViewArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let view = args.view;
        Ok(self
            .act(args.look, move |p| {
                Box::pin(async move {
                    p.open(view, Sender::Agent).await?;
                    Ok("Opened.".to_owned())
                })
            })
            .await)
    }

    #[tool(
        description = "Type text into whatever has focus, as if on a hardware keyboard. Tap a text \
                          field first. Set replace to type over the field's text instead of adding to it."
    )]
    async fn type_text(
        &self,
        Parameters(args): Parameters<TextArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let TextArgs { text, replace, look } = args;
        let count = text.chars().count();
        Ok(self
            .act(look, move |p| {
                Box::pin(async move {
                    p.type_text(&text, replace).await?;
                    let typed = match (replace, count) {
                        (true, 0) => "Cleared the field.".to_owned(),
                        (true, 1) => "Replaced the field's text with 1 character.".to_owned(),
                        (true, n) => format!("Replaced the field's text with {n} characters."),
                        (false, 1) => "Typed 1 character.".to_owned(),
                        (false, n) => format!("Typed {n} characters."),
                    };
                    // Pressing Return alone has nothing to read back.
                    let check = if text.trim_end_matches('\n').is_empty() {
                        String::new()
                    } else {
                        match p.read_back(&text).await {
                            Readback::Shows(value) => {
                                format!(" The field now shows {:?}.", shorten(&value))
                            }
                            Readback::PasswordField => {
                                " A password field is on screen; it isn't read back.".to_owned()
                            }
                            Readback::Unconfirmed => {
                                " No text field shows it, so it isn't confirmed.".to_owned()
                            }
                        }
                    };
                    Ok(typed + &check)
                })
            })
            .await)
    }

    #[tool(
        description = "Press a key that doesn't type a character: return, delete, tab, escape, up, \
                          down, left or right."
    )]
    async fn press_key(
        &self,
        Parameters(args): Parameters<KeyArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let key = args.key;
        Ok(self
            .act(args.look, move |p| {
                Box::pin(async move {
                    p.press_key(key).await?;
                    Ok("Pressed.".to_owned())
                })
            })
            .await)
    }

    #[tool(
        description = "The buttons, text and other elements on screen, in reading order, each with its \
                          number and the point to tap it. Cheaper than a screenshot when you need to find \
                          something."
    )]
    async fn list_elements(&self) -> Result<CallToolResult, ErrorData> {
        let result = self.phone.run(|p| Box::pin(p.elements())).await;
        Ok(text(result.map(|screen| element_lines(&screen))))
    }

    #[tool(
        description = "Tap the element that shows some text, such as a button's label, or the element \
                          with a number from list_elements. Can scroll to find it by text."
    )]
    async fn tap_element(
        &self,
        Parameters(args): Parameters<FindArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let FindArgs { text, number, kind, scroll, look } = args;
        enum Target {
            Text(String),
            Number(u32),
        }
        let target = match (text, number) {
            (Some(text), None) => Target::Text(text),
            (None, Some(n)) if kind.is_none() && !scroll => Target::Number(n),
            (None, Some(_)) => {
                return Ok(failure(anyhow!(
                    "kind and scroll only work with text: a ref names one element already on screen"
                )));
            }
            _ => return Ok(failure(anyhow!("give either text or ref"))),
        };
        Ok(self
            .act(look, move |p| {
                Box::pin(async move {
                    let Tapped { element, others, scrolls } = match target {
                        Target::Text(text) => p.tap_element(&text, kind.as_deref(), scroll).await?,
                        Target::Number(n) => p.tap_number(n).await?,
                    };
                    let mut message = format!("Tapped {element}");
                    if scrolls > 0 {
                        message += &format!(", after {}", pages(scrolls));
                    }
                    message += ".";
                    if others > 0 {
                        message += &format!(
                            " {others} other elements also matched; it was the first in reading order."
                        );
                    }
                    Ok(message)
                })
            })
            .await)
    }

    #[tool(
        description = "Scroll a page at a time, as VoiceOver does: no swipe, so nothing coasts on. Use it to \
                          read on through a list or to page through cards."
    )]
    async fn scroll(
        &self,
        Parameters(args): Parameters<ScrollArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let ScrollArgs { direction, within, look } = args;
        let way = format!("{direction:?}").to_lowercase();
        Ok(self
            .act_seen(look, move |p| {
                Box::pin(async move {
                    Ok(match p.scroll(direction, within.as_deref()).await? {
                        // A screen that was still changing is looked at again for then.
                        Some(moved) => (
                            format!("Scrolled {way} a page."),
                            moved.settled.then_some(moved.screen),
                        ),
                        None => (format!("It can't scroll {way} any further."), None),
                    })
                })
            })
            .await)
    }

    #[tool(
        description = "Move a slider, stepper or picker up or down by steps, as VoiceOver's swipe up and \
                          down do, and say what it shows after."
    )]
    async fn adjust(
        &self,
        Parameters(args): Parameters<AdjustArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let AdjustArgs { text, direction, steps, look } = args;
        let up = direction == Change::Up;
        Ok(self
            .act(look, move |p| {
                Box::pin(async move {
                    let (value, taken) = p.adjust(&text, up, steps).await?;
                    let way = if up { "up" } else { "down" };
                    let shows = if value.is_empty() {
                        String::new()
                    } else {
                        format!(" It now shows {value:?}.")
                    };
                    Ok(if taken == steps {
                        format!("Moved {text:?} {way} {}.{shows}", step_count(taken))
                    } else {
                        format!(
                            "Moved {text:?} {way} {} of {steps} before it couldn't go further.{shows}",
                            step_count(taken)
                        )
                    })
                })
            })
            .await)
    }

    #[tool(
        description = "Go back, or close what's on top such as a sheet, as VoiceOver's two-finger scrub \
                          does. Add then: \"elements\" to see where it went. Some views ignore it, as does a \
                          page that's still opening; then tap the app's own Back or Close button."
    )]
    async fn go_back(
        &self,
        Parameters(args): Parameters<GoBackArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(self
            .act(args.look, move |p| {
                Box::pin(async move {
                    p.go_back().await?;
                    Ok("Asked the app to go back.".to_owned())
                })
            })
            .await)
    }

    #[tool(
        description = "Wait until some text appears on screen, such as after opening a page, or until \
                          it disappears, such as a loading message."
    )]
    async fn wait_for_text(
        &self,
        Parameters(args): Parameters<WaitArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(text(self.wait(args).await.map(|(reply, _)| reply)))
    }

    /// Waits as `wait_for_text` does. Returns its reply, and whether the text came or went before the time
    /// ran out.
    async fn wait(&self, args: WaitArgs) -> anyhow::Result<(String, bool)> {
        let ms = args.timeout_ms;
        let timeout = Duration::from_millis(ms);
        let until = args.until;
        let waited = self
            .phone
            .run(move |p| {
                Box::pin(async move { p.wait_for_text(&args.text, until, timeout).await })
            })
            .await?;
        Ok(match waited {
            Waited::Appeared(element) => (format!("Found {element}."), true),
            Waited::Disappeared => ("It's gone.".to_owned(), true),
            Waited::NeverSeen => (format!("It wasn't on screen at any point in {ms} ms."), true),
            Waited::TimedOut if until == Until::Appears => {
                (format!("Didn't appear within {ms} ms."), false)
            }
            Waited::TimedOut => (format!("Still there after {ms} ms."), false),
        })
    }

    #[tool(description = "The apps installed on the iPhone, with their bundle IDs.")]
    async fn list_apps(&self) -> Result<CallToolResult, ErrorData> {
        let result = self.phone.run(|p| Box::pin(p.apps())).await;
        let lines = |apps: Vec<App>| {
            apps.iter()
                .map(|a| format!("{} ({})", a.name, a.bundle_id))
                .collect::<Vec<_>>()
                .join("\n")
        };
        Ok(text(result.map(lines)))
    }

    #[tool(description = "Open an app, or bring it to the front if it's already running.")]
    async fn launch_app(
        &self,
        Parameters(args): Parameters<AppArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let AppArgs { app, look } = args;
        Ok(self
            .act(look, move |p| {
                Box::pin(async move { Ok(format!("Opened {}.", p.launch(&app).await?)) })
            })
            .await)
    }

    #[tool(description = "Quit an app, ending all of its processes.")]
    async fn kill_app(
        &self,
        Parameters(args): Parameters<AppArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let result =
            self.phone.run(move |p| Box::pin(async move { p.kill(&args.app).await })).await;
        Ok(text(result.map(|(name, was_running)| match was_running {
            true => format!("Quit {name}."),
            false => format!("{name} wasn't running."),
        })))
    }

    #[tool(description = "Open a link in the app that handles it. Web addresses open in Safari.")]
    async fn open_url(
        &self,
        Parameters(args): Parameters<UrlArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let UrlArgs { url, look } = args;
        Ok(self
            .act(look, move |p| {
                Box::pin(
                    async move { Ok(format!("Opened the link in {}.", p.open_url(&url).await?)) },
                )
            })
            .await)
    }

    #[tool(
        description = "Make the iPhone report a location of your choosing to apps, in place of its real one, \
                          until clear_location."
    )]
    async fn set_location(
        &self,
        Parameters(args): Parameters<LocationArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let LocationArgs { latitude, longitude } = args;
        let at = Coordinate { latitude, longitude };
        let result = self.phone.run(move |p| Box::pin(p.set_location(Some(at)))).await;
        Ok(text(result.map(|()| {
            format!(
                "The iPhone now reports its location as {latitude}, {longitude}, until clear_location. It \
                 keeps it even if iphonectl stops."
            )
        })))
    }

    #[tool(description = "Let the iPhone report its real location again, after set_location.")]
    async fn clear_location(&self) -> Result<CallToolResult, ErrorData> {
        let result = self.phone.run(|p| Box::pin(p.set_location(None))).await;
        Ok(text(result.map(|()| "The iPhone reports its real location again.".to_owned())))
    }

    #[tool(
        description = "Run several actions in a row in one call, stopping at the first that fails. Each \
                          step is an action tool's name holding its arguments. Add then to the last step to \
                          see the screen at the end."
    )]
    async fn batch(
        &self,
        Parameters(args): Parameters<BatchArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        Ok(self.run_steps(args.steps).await)
    }
}

#[tool_handler(
    name = "iphonectl",
    instructions = "Controls a real iPhone. Coordinates are in points from the top-left corner, the same as \
                    the pixels in a screenshot. Look before acting, with list_elements or a screenshot, and check \
                    the result afterward; adding then: \"elements\" to an action returns the settled screen with \
                    it."
)]
impl ServerHandler for Tools {}

fn text(result: anyhow::Result<String>) -> CallToolResult {
    match result {
        Ok(message) => CallToolResult::success(vec![ContentBlock::text(message)]),
        Err(e) => failure(e),
    }
}

/// "1 step", "3 steps".
fn step_count(n: u32) -> String {
    if n == 1 { "1 step".to_owned() } else { format!("{n} steps") }
}

/// Long field contents cut to a readable length.
fn shorten(value: &str) -> String {
    const MAX: usize = 200;
    match value.char_indices().nth(MAX) {
        Some((end, _)) => format!("{}…", &value[..end]),
        None => value.to_owned(),
    }
}

fn failure(e: anyhow::Error) -> CallToolResult {
    // `{:#}` includes the chain of causes on one line, which is what someone debugging needs to see.
    CallToolResult::error(vec![ContentBlock::text(format!("{e:#}"))])
}
