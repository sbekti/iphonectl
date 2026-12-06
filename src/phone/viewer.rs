//! Requests from the viewer, and keeping a person's input apart from the agents'.
//!
//! A viewer's live fingers, keys and buttons last as long as the person holds them (see [`crate::live`]).
//! While they do, or while the person has paused the agents, agent input is refused rather than mixed in.

use anyhow::Result;

use super::{Invalid, Phone};
use crate::{
    hid::Button,
    keyboard,
    live::{self, Finger},
};

/// Who a request comes from: an agent through MCP, or a person in the viewer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sender {
    Agent,
    Viewer,
}

impl Phone {
    /// Puts exactly `fingers` on the screen for a viewer, as they move. See [`live`].
    pub async fn touch(&mut self, viewer: u64, fingers: Vec<Finger>) -> Result<()> {
        let link = self.link().await?;
        let result = live::touch(link, viewer, &fingers).await;
        self.settle(result)
    }

    /// Presses or lets go of a physical key for a viewer, named as in `KeyboardEvent.code`.
    pub async fn key(&mut self, viewer: u64, code: &str, down: bool) -> Result<()> {
        let usage = keyboard::usage_for_code(code)
            .ok_or_else(|| Invalid(format!("the phone has no {code} key")))?;
        let link = self.link().await?;
        let result = live::key(link, viewer, usage, down).await;
        self.settle(result)
    }

    /// Presses or lets go of a hardware button for a viewer.
    pub async fn button(&mut self, viewer: u64, button: Button, down: bool) -> Result<()> {
        let link = self.link().await?;
        let result = live::button(link, viewer, button, down).await;
        self.settle(result)
    }

    /// Lets go of every finger, key and button a viewer holds. Returns whether it held anything.
    pub async fn let_go(&mut self, viewer: u64) -> Result<bool> {
        let Some(link) = self.link.as_mut() else { return Ok(false) };
        let result = live::let_go(link, viewer).await;
        self.settle(result)
    }

    /// Stops agent input until the viewer that paused it resumes it or leaves. The viewer's own input still
    /// works.
    /// Any viewer may pause or resume; the pause is tied to the last viewer that paused, so it lifts when that
    /// viewer leaves.
    pub fn pause(&mut self, viewer: u64, paused: bool) {
        self.paused_by = paused.then_some(viewer);
    }

    /// Lifts the pause if this viewer was the last to pause.
    pub fn viewer_left(&mut self, viewer: u64) {
        if self.paused_by == Some(viewer) {
            self.paused_by = None;
        }
    }

    pub fn paused(&self) -> bool {
        self.paused_by.is_some()
    }

    /// Input that isn't live would mix with what a viewer is holding down, so it waits until they let go.
    /// Agents also wait while a person has paused them.
    pub(super) fn hands_free(&self, sender: Sender) -> Result<()> {
        if sender == Sender::Agent && self.paused() {
            return Err(Invalid(
                "a person paused agent input in the viewer. Wait for them to resume it, then look at the screen again."
                    .into(),
            )
            .into());
        }
        if self.link.as_ref().is_some_and(|link| link.held.holder().is_some()) {
            return Err(Invalid(
                "someone is holding the screen, a key or a button in the viewer. Try again once they let go."
                    .into(),
            )
            .into());
        }
        Ok(())
    }
}
