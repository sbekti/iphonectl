//! Requests carried out through accessibility actions, as VoiceOver does them, rather than touches: scrolling
//! a page at a time, adjusting a slider or stepper, and going back. They need no positions or timing.

use anyhow::{Context, Result};
use serde::Deserialize;

use super::{
    Invalid, Phone, Sender,
    elements::{Moved, changed_from, check_text, matching},
};
use crate::{
    ax::{Action, Element, ElementId, Screen},
    link::{Link, View},
};

/// The most steps one `adjust` takes.
const MAX_STEPS: u32 = 50;

/// Kinds of element that `adjust` moves. A label that names one is often listed first.
const ADJUSTABLE: &[&str] = &["Slider", "PickerWheel", "Stepper", "DatePicker", "Picker"];

/// Which way to scroll: `down` shows what's below, as reading on would.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    Up,
    Down,
    Left,
    Right,
}

impl Direction {
    fn action(self) -> Action {
        match self {
            Self::Up => Action::ScrollUp,
            Self::Down => Action::ScrollDown,
            Self::Left => Action::ScrollLeft,
            Self::Right => Action::ScrollRight,
        }
    }
}

impl Phone {
    /// Scrolls a page that way, in the area holding the element that shows `within`, or else the element in
    /// the middle of the screen. Returns the screen after it moved, or `None` if it can't scroll further that
    /// way.
    pub async fn scroll(
        &mut self,
        direction: Direction,
        within: Option<&str>,
    ) -> Result<Option<Moved>> {
        self.hands_free(Sender::Agent)?;
        if let Some(text) = within {
            check_text(text)?;
        }
        let link = self.link().await?;
        let result = async {
            let before = link.screen().await?;
            let target = match within {
                Some(text) => named(&before, text, &[])?,
                None => middle(&before, &link.view().await?)
                    .ok_or_else(|| Invalid("nothing on screen can be scrolled".into()))?,
            };
            if !act(link, target, direction.action()).await? {
                let place =
                    within.map_or("the middle of the screen".to_owned(), |t| format!("{t:?}"));
                return Err(Invalid(format!("nothing at {place} scrolls that way")).into());
            }
            // The phone says a scroll worked even when there was nothing further to show, so whether the
            // content moved is seen, not taken from its answer. What's listed counts, not where: a clock or
            // a playing video changes on its own.
            changed_from(link, &before.contents(), Screen::contents).await
        };
        let result = result.await;
        self.settle(result)
    }

    /// Moves the slider, stepper or picker that shows `text` by `steps`, up or down. Returns its value after,
    /// and how many steps it moved before it couldn't go further.
    pub async fn adjust(&mut self, text: &str, up: bool, steps: u32) -> Result<(String, u32)> {
        self.hands_free(Sender::Agent)?;
        check_text(text)?;
        if !(1..=MAX_STEPS).contains(&steps) {
            return Err(Invalid(format!("adjust by 1 to {MAX_STEPS} steps")).into());
        }
        let link = self.link().await?;
        let result = async {
            let screen = link.screen().await?;
            let target = named(&screen, text, ADJUSTABLE)?;
            let action = if up { Action::Increment } else { Action::Decrement };
            let mut value = value_of(&screen, target);
            let mut taken = 0;
            // The phone says every step worked, even at the end of the range, so each one is checked by
            // looking at the value.
            while taken < steps && act(link, target, action).await? {
                let Some(moved) = changed_from(link, &value, |s| value_of(s, target)).await? else {
                    break;
                };
                value = value_of(&moved.screen, target);
                taken += 1;
            }
            Ok((value.unwrap_or_default(), taken))
        };
        let result = result.await;
        self.settle(result)
    }

    /// Asks the app to go back, or to close what's on top, as VoiceOver's two-finger scrub does. The phone
    /// answers the same whether or not there was anything to go back from, and a page can change on its own
    /// meanwhile, so whether it went back is for the caller to look at.
    pub async fn go_back(&mut self) -> Result<()> {
        self.hands_free(Sender::Agent)?;
        let link = self.link().await?;
        let result = async {
            let screen = link.screen().await?;
            let target = middle(&screen, &link.view().await?)
                .ok_or_else(|| Invalid("nothing on screen can go back".into()))?;
            act(link, target, Action::Escape).await?;
            Ok(())
        };
        let result = result.await;
        self.settle(result)
    }
}

pub(super) async fn act(link: &mut Link, element: ElementId, action: Action) -> Result<bool> {
    link.perform(element, action).await.context(
        "the phone didn't confirm the action, so it may or may not have happened. Look at the screen before \
         trying again",
    )
}

/// The first element that shows `text`, preferring one of the `preferred` kinds.
fn named(screen: &Screen, text: &str, preferred: &[&str]) -> Result<ElementId> {
    let matches = matching(screen, text, None);
    let with_id = |e: &&&Element| e.id.is_some();
    matches
        .iter()
        .filter(with_id)
        .find(|e| preferred.contains(&e.kind))
        .or_else(|| matches.iter().find(with_id))
        .and_then(|e| e.id)
        .ok_or_else(|| {
            Invalid(format!("nothing on screen says {text:?}. Use list_elements to see what does."))
                .into()
        })
}

fn value_of(screen: &Screen, element: ElementId) -> Option<String> {
    screen.elements.iter().find(|e| e.id == Some(element)).map(|e| e.value.clone())
}

/// The listed element nearest the middle of the screen, which is usually inside whatever scrolls.
pub(super) fn middle(screen: &Screen, view: &View) -> Option<ElementId> {
    let size = view.screen();
    let distance = |e: &&Element| {
        let p = e.tap_point()?;
        size.contains(p)
            .then(|| (p.x - size.width / 2.0).powi(2) + (p.y - size.height / 2.0).powi(2))
    };
    screen
        .elements
        .iter()
        .filter(|e| e.is_interesting() && e.id.is_some() && e.depth > 0)
        .filter_map(|e| Some((e, distance(&e)?)))
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .and_then(|(e, _)| e.id)
}
