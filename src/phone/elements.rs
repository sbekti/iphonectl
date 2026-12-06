//! Requests that work from the screen's elements: reading them, tapping one by its text, and waiting for
//! text to come or go.

use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

use super::{Invalid, Phone};
use crate::{
    ax::{Action, Element, Screen},
    link::{Link, View},
    screen::{Point, Size},
};

/// The longest `wait_for_text` may wait. The worker's own timeout is longer, so it never cuts a wait short.
const MAX_WAIT: Duration = Duration::from_secs(60);

/// How often `wait_for_text` looks at the screen.
const POLL: Duration = Duration::from_millis(500);

/// The most pages `tap_element` scrolls while looking for something. Enough for a long settings list.
const MAX_SCROLLS: usize = 15;

/// After scrolling, `tap_element` waits for a target it has to touch to come to rest, but no
/// longer than this. A tap on a list that's still gliding only stops it, as it would for a finger.
const REST_LIMIT: Duration = Duration::from_secs(2);

/// How long `tap_element` keeps looking for its text on the screen as it is, before scrolling or giving up.
/// The screen may still be changing from whatever came just before, such as a page sliding in.
const APPEAR_LIMIT: Duration = Duration::from_millis(1500);

/// How long `type_text` looks for a field showing what it typed before calling it unconfirmed.
const READBACK_LIMIT: Duration = Duration::from_secs(1);

/// Kinds of element that act when pressed through accessibility.
const PRESSABLE: &[&str] = &["Button", "Cell", "Link", "Icon", "Switch", "Tab", "MenuItem"];

/// How long an action gets to change the screen before it counts as having changed nothing.
const CHANGE_LIMIT: Duration = Duration::from_millis(1500);

/// The pause between looks while waiting for a change.
const CHANGE_POLL: Duration = Duration::from_millis(150);

/// Moving no more than this between two looks counts as at rest.
const STILL: f64 = 3.0;

/// After scrolling, a match this close to the top or bottom, as a share of the screen's height, may sit under
/// a navigation bar, toolbar or tab bar, so tapping it could hit the bar instead.
const BAR_ZONE: f64 = 0.15;

/// What `wait_for_text` waits for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Until {
    #[default]
    Appears,
    Disappears,
}

/// What's in front: an app, or SpringBoard showing the Home Screen, the Lock Screen or a system view.
pub enum Front {
    App(String),
    System,
}

/// What reading typed text back found.
pub enum Readback {
    /// A text field holding the typed text, and all it shows.
    Shows(String),
    /// No field shows it, but a password field is on screen, whose contents are never read.
    PasswordField,
    Unconfirmed,
}

/// How a wait for text ended.
pub enum Waited {
    Appeared(String),
    /// It was on screen during the wait, then went.
    Disappeared,
    /// Waiting for it to go, it never showed during the wait.
    NeverSeen,
    TimedOut,
}

/// An element `tap_element` tapped: its description, how many others matched, and how many pages it scrolled.
pub struct Tapped {
    pub element: String,
    pub others: usize,
    pub scrolls: usize,
}

impl Phone {
    pub async fn elements(&mut self) -> Result<Screen> {
        self.read(async |link| link.screen().await).await
    }

    /// Taps the element whose label or value is `text`, or failing that, the first that contains it. `kind`
    /// narrows it to elements of that kind, such as "Button". With `scroll`, scrolls down until the element
    /// shows or the content stops moving. The search holds the phone until it's done, since a person's input in
    /// the middle of it would throw it off.
    pub async fn tap_element(
        &mut self,
        text: &str,
        kind: Option<&str>,
        scroll: bool,
    ) -> Result<Tapped> {
        self.hands_free(super::Sender::Agent)?;
        check_text(text)?;
        self.act(async |link| find_and_tap(link, text, kind, scroll).await).await
    }

    /// Taps the element numbered `number` in a listing, if it's still on screen.
    pub async fn tap_number(&mut self, number: u32) -> Result<Tapped> {
        self.hands_free(super::Sender::Agent)?;
        self.act(async |link| {
            let screen = link.screen().await?;
            let view = link.view().await?;
            let gone = || {
                Invalid(format!(
                    "element {number} isn't on screen any more. Use list_elements to see what is."
                ))
            };
            let element =
                screen.elements.iter().find(|e| e.number == Some(number)).ok_or_else(gone)?;
            let Some(at) = element.tap_point().filter(|&p| view.screen().contains(p)) else {
                return Err(Invalid(format!(
                    "element {number} has no position on screen. Take a screenshot to find it."
                ))
                .into());
            };
            press_or_tap(link, element, at, &view, false).await?;
            Ok(Tapped { element: element.describe(), others: 0, scrolls: 0 })
        })
        .await
    }

    /// The app in front. SpringBoard is in front for the Home Screen, the Lock Screen and other system views
    /// alike. `None` if the screen couldn't be read.
    pub async fn front(&mut self) -> Option<Front> {
        let name = self.read(async |link| link.front_name().await).await.ok()?;
        Some(if name.is_empty() { Front::System } else { Front::App(name) })
    }

    /// Finds the text field holding `typed`, to confirm typing landed where it was meant to. A password field
    /// is never read back. A field can take a moment to show the last keys typed, so it's looked for again
    /// until [`READBACK_LIMIT`].
    pub async fn read_back(&mut self, typed: &str) -> Readback {
        let typed = typed.trim_end_matches('\n');
        let deadline = tokio::time::Instant::now() + READBACK_LIMIT;
        loop {
            let Ok(screen) = self.elements().await else { return Readback::Unconfirmed };
            // Typing goes in at the cursor, usually the end, so a field that merely contains the text, like a
            // username that starts with a password's letters, doesn't count.
            let visible = || screen.elements.iter().filter(|e| e.is_interesting());
            let field = visible().find(|e| {
                matches!(e.kind, "TextField" | "SearchField" | "TextView")
                    && e.value.ends_with(typed)
            });
            match field {
                Some(e) => return Readback::Shows(e.value.clone()),
                None if visible().any(|e| e.kind == "SecureTextField") => {
                    return Readback::PasswordField;
                }
                None if tokio::time::Instant::now() >= deadline => return Readback::Unconfirmed,
                None => tokio::time::sleep(CHANGE_POLL).await,
            }
        }
    }

    /// Waits until some element on screen contains `text`, or until it's been seen and none does. Text that
    /// isn't there yet may be about to appear, like a loading message, so it isn't gone until it was seen.
    pub async fn wait_for_text(
        &mut self,
        text: &str,
        until: Until,
        timeout: Duration,
    ) -> Result<Waited> {
        check_text(text)?;
        if timeout > MAX_WAIT {
            return Err(Invalid(format!("wait at most {} seconds", MAX_WAIT.as_secs())).into());
        }
        let deadline = tokio::time::Instant::now() + timeout;
        let mut seen = false;
        loop {
            let screen = self.elements().await?;
            let found = screen
                .elements
                .iter()
                .find(|e| e.is_interesting() && e.mentions(text))
                .map(Element::describe);
            seen |= found.is_some();
            match (found, until) {
                (Some(element), Until::Appears) => return Ok(Waited::Appeared(element)),
                (None, Until::Disappears) if seen => return Ok(Waited::Disappeared),
                _ if tokio::time::Instant::now() < deadline => tokio::time::sleep(POLL).await,
                (None, Until::Disappears) => return Ok(Waited::NeverSeen),
                _ => return Ok(Waited::TimedOut),
            }
        }
    }
}

async fn find_and_tap(
    link: &mut Link,
    text: &str,
    kind: Option<&str>,
    scroll: bool,
) -> Result<Tapped> {
    let nothing = kind.map_or("nothing".to_owned(), |kind| format!("no {kind}"));
    let appear_deadline = tokio::time::Instant::now() + APPEAR_LIMIT;
    let mut scrolls = 0;
    let mut stuck = false;
    // The screen a scroll settled on, so the next round needn't read it again.
    let mut scrolled_to = None;
    loop {
        let screen = match scrolled_to.take() {
            Some(screen) => screen,
            None => link.screen().await?,
        };
        let view = link.view().await?;
        let matches = matching(&screen, text, kind);
        // Some matches may have no known position, or sit off screen. Only those that can be tapped count.
        let targets: Vec<(&Element, Point)> = matches
            .iter()
            .filter_map(|e| Some((*e, e.tap_point().filter(|&p| view.screen().contains(p))?)))
            .collect();
        let at_end = !scroll || scrolls == MAX_SCROLLS || stuck;
        let clear = |p: Point| scrolls == 0 || clear_of_bars(p, view.screen());
        let target = targets.iter().find(|(_, p)| clear(*p)).or(targets.first().filter(|_| at_end));
        if let Some(&(element, at)) = target {
            press_or_tap(link, element, at, &view, scrolls > 0).await?;
            return Ok(Tapped { element: element.describe(), others: matches.len() - 1, scrolls });
        }
        if targets.is_empty() && scrolls == 0 && tokio::time::Instant::now() < appear_deadline {
            tokio::time::sleep(CHANGE_POLL).await;
            continue;
        }
        if at_end {
            // The search only scrolls down, so what it missed may be further up.
            let after = match (scroll, scrolls) {
                (false, _) => String::new(),
                (true, 0) => {
                    " (the list can't scroll further down; if it's further up, scroll up first)"
                        .into()
                }
                (true, n) => {
                    format!(", even after {}. If it's further up, scroll up first", pages(n))
                }
            };
            return Err(Invalid(if matches.is_empty() {
                format!("{nothing} on screen says {text:?}{after}. Use list_elements to see what does.")
            } else {
                format!(
                    "the elements that say {text:?} have no position on screen{after}. Take a screenshot to find them."
                )
            })
            .into());
        }
        // A page at a time, as VoiceOver scrolls: nothing coasts on, so nothing is skipped between looks. A
        // scroll that changes nothing means the end of the list.
        let before = screen.contents();
        let scrolled = match super::actions::middle(&screen, &view) {
            Some(area) => super::actions::act(link, area, Action::ScrollDown).await?,
            None => false,
        };
        let moved =
            if scrolled { changed_from(link, &before, Screen::contents).await? } else { None };
        stuck = moved.is_none();
        scrolled_to = moved.map(|m| m.screen);
        if !stuck {
            scrolls += 1;
        }
    }
}

/// Presses `element` through accessibility if it's a control, or else taps it at `at`, once it has come to
/// rest if it may be `moving`.
async fn press_or_tap(
    link: &mut Link,
    element: &Element,
    at: Point,
    view: &View,
    moving: bool,
) -> Result<()> {
    // Pressing through accessibility needs no position or timing, so a list that's still gliding, or a bar
    // over the element, doesn't matter. Only controls are pressed: a label inside a row accepts a press and
    // does nothing, while a touch on it reaches the row.
    let press = element.id.filter(|_| PRESSABLE.contains(&element.kind));
    let pressed = match press {
        // A press the phone didn't answer may still have happened, so it isn't followed by a touch.
        Some(id) => link.perform(id, Action::Press).await.context(
            "the phone didn't confirm the press, so it may or may not have happened. Look at the screen \
             before trying again",
        )?,
        None => false,
    };
    if !pressed {
        let at = if moving { at_rest(link, element, at).await? } else { at };
        link.hid().await?.tap(view.upright(at)?, 1).await?;
    }
    Ok(())
}

/// Watches the screen after an action until `view` of it differs from `before`, then until two reads agree, so
/// the change has settled. Returns the latest screen, or `None` if nothing changed within [`CHANGE_LIMIT`].
/// A read straight after an action can still return the tree from before it, so a single unchanged read
/// proves nothing.
pub(super) async fn changed_from<T: PartialEq>(
    link: &mut Link,
    before: &T,
    view: impl Fn(&Screen) -> T,
) -> Result<Option<Moved>> {
    let deadline = tokio::time::Instant::now() + CHANGE_LIMIT;
    // However slow reads are, two of them are taken before deciding: the first may be stale.
    let mut reads = 0;
    let mut screen = loop {
        let screen = link.screen().await?;
        reads += 1;
        if view(&screen) != *before {
            break screen;
        }
        if reads >= 2 && tokio::time::Instant::now() >= deadline {
            return Ok(None);
        }
        tokio::time::sleep(CHANGE_POLL).await;
    };
    let deadline = tokio::time::Instant::now() + REST_LIMIT;
    let mut settled = false;
    while !settled && tokio::time::Instant::now() < deadline {
        let next = link.screen().await?;
        settled = next.listed() == screen.listed();
        screen = next;
    }
    Ok(Some(Moved { screen, settled }))
}

/// The screen after it changed, and whether it had stopped changing.
pub struct Moved {
    pub screen: Screen,
    pub settled: bool,
}

/// Where `element` is once it stops moving: looks again until it moved no more than [`STILL`] points since
/// the last look, or [`REST_LIMIT`] runs out.
async fn at_rest(link: &mut Link, element: &Element, mut at: Point) -> Result<Point> {
    let deadline = tokio::time::Instant::now() + REST_LIMIT;
    while tokio::time::Instant::now() < deadline {
        let screen = link.screen().await?;
        let now = screen.elements.iter().find(|e| e.id == element.id).and_then(Element::tap_point);
        let Some(now) = now else {
            return Err(Invalid(format!(
                "{} moved off the screen before it could be tapped. Try again.",
                element.describe()
            ))
            .into());
        };
        let still = (now.x - at.x).abs() <= STILL && (now.y - at.y).abs() <= STILL;
        at = now;
        if still {
            break;
        }
    }
    Ok(at)
}

/// "1 page", "3 pages".
pub fn pages(n: usize) -> String {
    if n == 1 { "1 page".to_owned() } else { format!("{n} pages") }
}

fn clear_of_bars(p: Point, screen: Size) -> bool {
    (screen.height * BAR_ZONE..=screen.height * (1.0 - BAR_ZONE)).contains(&p.y)
}

/// Elements whose label or value is `text`, or if there are none, those that contain it. Only elements of
/// `kind` count, if it's given.
pub(super) fn matching<'a>(screen: &'a Screen, text: &str, kind: Option<&str>) -> Vec<&'a Element> {
    let candidates = screen
        .elements
        .iter()
        .filter(|e| e.is_interesting() && kind.is_none_or(|k| e.kind.eq_ignore_ascii_case(k)));
    let exact: Vec<_> = candidates.clone().filter(|e| e.is_called(text)).collect();
    if exact.is_empty() { candidates.filter(|e| e.mentions(text)).collect() } else { exact }
}

/// Empty text would match nearly every element.
pub(super) fn check_text(text: &str) -> Result<()> {
    if text.trim().is_empty() {
        return Err(Invalid("give some text to look for".into()).into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Size = Size { width: 400.0, height: 800.0 };

    #[test]
    fn matches_near_the_bars_wait_for_another_scroll() {
        assert!(!clear_of_bars(Point { x: 200.0, y: 780.0 }, SCREEN));
        assert!(!clear_of_bars(Point { x: 200.0, y: 40.0 }, SCREEN));
        assert!(clear_of_bars(Point { x: 200.0, y: 400.0 }, SCREEN));
    }
}
