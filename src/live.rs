//! Input from the viewer that lasts as long as the person holds it: fingers on the screen, keys and buttons.
//!
//! The page sends each change as it happens, so the phone follows the pointer instead of replaying a gesture
//! after it ends. One viewer at a time can hold anything down; until it lets go, other viewers and the MCP
//! tools are turned away, so two people's input never mixes into one gesture.

use anyhow::Result;
use serde::Deserialize;

use crate::{
    hid::{Button, Contact},
    link::{HOME_QUIET, Link, View},
    phone::Invalid,
    screen::Point,
};

/// The phone's touchscreen tracks at most this many fingers.
const MAX_FINGERS: usize = 5;

/// A finger on the screen, at a point as the screen is turned. The page keeps each finger's `id` for as long
/// as it stays down.
#[derive(Debug, Clone, Copy, Deserialize)]
pub struct Finger {
    pub id: u8,
    pub x: f64,
    pub y: f64,
}

/// What one viewer holds down on the phone.
#[derive(Default)]
pub struct Held {
    viewer: u64,
    /// How the screen was turned when the first finger went down. Reading it again on every move would slow
    /// the finger down.
    view: Option<View>,
    fingers: Vec<Contact>,
    keys: Vec<u64>,
    buttons: Vec<Button>,
}

impl Held {
    fn anything(&self) -> bool {
        !self.fingers.is_empty() || !self.keys.is_empty() || !self.buttons.is_empty()
    }

    /// The viewer holding anything down, if one is.
    pub fn holder(&self) -> Option<u64> {
        self.anything().then_some(self.viewer)
    }

    fn claim(&mut self, viewer: u64) -> Result<()> {
        if self.anything() && self.viewer != viewer {
            return Err(Invalid(
                "someone is using the phone in another viewer. Try again once they let go.".into(),
            )
            .into());
        }
        self.viewer = viewer;
        Ok(())
    }
}

/// Puts exactly `fingers` on the screen: new ones touch down, missing ones lift, the rest move.
pub async fn touch(link: &mut Link, viewer: u64, fingers: &[Finger]) -> Result<()> {
    check(fingers)?;
    link.held.claim(viewer)?;
    let view = match link.held.view {
        Some(view) => view,
        None => link.view().await?,
    };
    let next = fingers
        .iter()
        .map(|f| {
            Ok(Contact { id: f.id, at: view.upright(Point { x: f.x, y: f.y })?, touching: true })
        })
        .collect::<Result<Vec<_>>>()?;
    let report = report(&link.held.fingers, &next);
    // Lifting fingers the server already let go of, after the screen turned, has nothing to tell the phone.
    let result = if report.is_empty() { Ok(()) } else { link.hid().await?.fingers(&report).await };
    link.held.view = (!next.is_empty()).then_some(view);
    link.held.fingers = next;
    result
}

/// Presses or lets go of a key, by its usage on the HID Keyboard page. A key already in that state is left
/// alone, so a browser's repeated key presses don't reach the phone.
pub async fn key(link: &mut Link, viewer: u64, usage: u64, down: bool) -> Result<()> {
    link.held.claim(viewer)?;
    if link.held.keys.contains(&usage) == down {
        return Ok(());
    }
    let result = link.hid().await?.key(usage, down).await;
    if down {
        link.held.keys.push(usage);
    } else {
        link.held.keys.retain(|&k| k != usage);
    }
    result
}

pub async fn button(link: &mut Link, viewer: u64, button: Button, down: bool) -> Result<()> {
    link.held.claim(viewer)?;
    if link.held.buttons.contains(&button) == down {
        return Ok(());
    }
    if button == Button::Home && down {
        link.close_ax();
    }
    let result = link.hid().await?.button(button, down).await;
    if button == Button::Home && !down {
        link.quiet_ax(HOME_QUIET);
    }
    if down {
        link.held.buttons.push(button);
    } else {
        link.held.buttons.retain(|&b| b != button);
    }
    result
}

/// Lets go of everything `viewer` holds, and says whether it held anything. Everything is forgotten even if
/// the phone didn't take the release, since a failure means the connection is about to be replaced anyway.
pub async fn let_go(link: &mut Link, viewer: u64) -> Result<bool> {
    if link.held.holder() != Some(viewer) {
        return Ok(false);
    }
    let held = std::mem::take(&mut link.held);
    let hid = link.hid().await?;
    let mut result = Ok(());
    if !held.fingers.is_empty() {
        result = result.and(hid.fingers(&report(&held.fingers, &[])).await);
    }
    for key in held.keys {
        result = result.and(hid.key(key, false).await);
    }
    for button in held.buttons {
        result = result.and(hid.button(button, false).await);
    }
    result.map(|()| true)
}

fn check(fingers: &[Finger]) -> Result<()> {
    if fingers.len() > MAX_FINGERS {
        return Err(Invalid(format!("the phone tracks at most {MAX_FINGERS} fingers")).into());
    }
    for (i, f) in fingers.iter().enumerate() {
        if usize::from(f.id) >= MAX_FINGERS || fingers[..i].iter().any(|other| other.id == f.id) {
            return Err(
                Invalid(format!("finger IDs must be different and below {MAX_FINGERS}")).into()
            );
        }
    }
    Ok(())
}

/// The report that takes the screen from `before` to `after`: every finger in `after`, and each finger that
/// was down and no longer is, lifting where it last was.
fn report(before: &[Contact], after: &[Contact]) -> Vec<Contact> {
    let lifted = before
        .iter()
        .filter(|b| !after.iter().any(|a| a.id == b.id))
        .map(|b| Contact { touching: false, ..*b });
    after.iter().copied().chain(lifted).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn contact(id: u8, x: f64) -> Contact {
        Contact { id, at: Point { x, y: 0.0 }, touching: true }
    }

    #[test]
    fn lifts_fingers_where_they_last_were() {
        let before = [contact(0, 10.0), contact(1, 20.0)];
        let after = [contact(0, 15.0)];
        let sent = report(&before, &after);
        assert_eq!(sent, [contact(0, 15.0), Contact { touching: false, ..contact(1, 20.0) }]);
        assert!(report(&after, &[]).iter().all(|c| !c.touching));
    }

    #[test]
    fn refuses_fingers_the_phone_cant_track() {
        let finger = |id| Finger { id, x: 0.0, y: 0.0 };
        assert!(check(&[finger(0), finger(4)]).is_ok());
        assert!(check(&[finger(0), finger(0)]).is_err());
        assert!(check(&[finger(5)]).is_err());
        assert!(check(&(0..6).map(|_| finger(0)).collect::<Vec<_>>()).is_err());
    }

    #[test]
    fn only_one_viewer_holds_at_a_time() {
        let mut held = Held::default();
        held.claim(1).expect("nothing is held");
        held.keys.push(0x04);
        assert!(held.claim(2).is_err());
        assert!(held.claim(1).is_ok());
        held.keys.clear();
        assert!(held.claim(2).is_ok());
    }
}
