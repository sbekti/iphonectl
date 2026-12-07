//! Touches, keys and hardware buttons, sent as HID events through CoreDevice.
//!
//! Callers pass points on the screen held upright (see [`crate::screen::Orientation::to_upright`]). The
//! touchscreen takes coordinates scaled to 0..=65535 on each axis, so every point is converted here.

use std::time::Duration;

use anyhow::{Context, Result};
use idevice::{
    ReadWrite,
    core_device::{
        ButtonState, IndigoHidClient, TOUCHSCREEN_STATE_CONTACT, TOUCHSCREEN_STATE_RELEASE,
        TouchscreenContact, UniversalHidServiceClient,
    },
};
use tokio::time::Instant;

use crate::{
    keyboard::{KEY_A, Key, LEFT_GUI, LEFT_SHIFT, Stroke},
    screen::{Point, Size},
    tunnel::Tunnel,
};

/// The largest value on either touchscreen axis.
const HID_MAX: f64 = 65535.0;

/// How long a finger stays down for a tap. Shorter taps are sometimes ignored by the system.
const TAP_HOLD: Duration = Duration::from_millis(50);

/// The pause between the taps of a double or triple tap, well inside the system's double-tap time.
const TAP_GAP: Duration = Duration::from_millis(80);

/// The interval between samples while a finger moves, about one display frame at 60 Hz.
const MOVE_INTERVAL: Duration = Duration::from_millis(16);

/// One finger in a live touch: its ID while it stays down, where it is on the screen held upright, and whether
/// it's still touching. A finger lifts by being sent once more with `touching` off.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Contact {
    pub id: u8,
    pub at: Point,
    pub touching: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Button {
    Home,
    Lock,
    VolumeUp,
    VolumeDown,
}

impl Button {
    /// The usage on the HID Consumer page (0x0C), from the USB HID Usage Tables.
    fn consumer_usage(self) -> u64 {
        match self {
            Self::Home => 0x40,       // Menu
            Self::Lock => 0x30,       // Power
            Self::VolumeUp => 0xE9,   // Volume Increment
            Self::VolumeDown => 0xEA, // Volume Decrement
        }
    }
}

const CONSUMER_PAGE: u64 = 0x0C;

/// How long a button stays pressed. Long enough to register, short enough not to count as a long press.
const BUTTON_HOLD: Duration = Duration::from_millis(100);

/// A double press must fit in the system's double-click time, so each press is short.
const DOUBLE_PRESS_HOLD: Duration = Duration::from_millis(60);
const DOUBLE_PRESS_GAP: Duration = Duration::from_millis(120);

/// The pause between keystrokes. Without one, text fields in some apps drop characters.
const KEY_GAP: Duration = Duration::from_millis(15);

/// The button and keyboard service doesn't confirm its handshake, and silently drops events that come within
/// about 20 ms of connecting. Touches go to another service and aren't affected.
const BUTTONS_SETTLE: Duration = Duration::from_millis(200);

pub struct Hid {
    screen: Size,
    touch: UniversalHidServiceClient<Box<dyn ReadWrite>>,
    buttons: IndigoHidClient<Box<dyn ReadWrite>>,
    /// When the button service can take its first event; cleared once that time has been waited for.
    buttons_ready: Option<Instant>,
}

impl Hid {
    pub async fn open(tunnel: &mut Tunnel, screen: Size) -> Result<Self> {
        let touch = tunnel.connect().await?;
        let buttons = tunnel.connect().await?;
        Ok(Self { screen, touch, buttons, buttons_ready: Some(Instant::now() + BUTTONS_SETTLE) })
    }

    async fn buttons(&mut self) -> &mut IndigoHidClient<Box<dyn ReadWrite>> {
        if let Some(ready) = self.buttons_ready.take() {
            tokio::time::sleep_until(ready).await;
        }
        &mut self.buttons
    }

    /// Taps `count` times in quick succession.
    pub async fn tap(&mut self, at: Point, count: u32) -> Result<()> {
        for i in 0..count {
            if i > 0 {
                tokio::time::sleep(TAP_GAP).await;
            }
            self.press(at, TAP_HOLD).await?;
        }
        Ok(())
    }

    pub async fn long_press(&mut self, at: Point, hold: Duration) -> Result<()> {
        self.press(at, hold).await
    }

    async fn press(&mut self, at: Point, hold: Duration) -> Result<()> {
        let (x, y) = to_hid(at, self.screen);
        self.contact(TOUCHSCREEN_STATE_CONTACT, x, y).await?;
        tokio::time::sleep(hold).await;
        self.contact(TOUCHSCREEN_STATE_RELEASE, x, y).await
    }

    /// Drags from `from` to `to` over `duration`, first holding still at `from` for `hold`.
    pub async fn swipe(
        &mut self,
        from: Point,
        to: Point,
        hold: Duration,
        duration: Duration,
    ) -> Result<()> {
        let start = to_hid(from, self.screen);
        let end = to_hid(to, self.screen);
        if !hold.is_zero() {
            self.contact(TOUCHSCREEN_STATE_CONTACT, start.0, start.1).await?;
            tokio::time::sleep(hold).await;
        }
        self.drag(start, end, duration).await?;
        self.contact(TOUCHSCREEN_STATE_RELEASE, end.0, end.1).await
    }

    /// Moves a finger that's touching the screen from `start` to `end` over `duration`, without lifting it.
    async fn drag(&mut self, start: (u16, u16), end: (u16, u16), duration: Duration) -> Result<()> {
        let steps = (duration.as_secs_f64() / MOVE_INTERVAL.as_secs_f64()).round().max(1.0) as u32;
        let began = Instant::now();
        for step in 0..=steps {
            let t = f64::from(step) / f64::from(steps);
            // Each sample waits for its moment on the clock, so the time spent sending doesn't stretch
            // the gesture. A slower finger scrolls less, so the timing matters.
            tokio::time::sleep_until(began + duration.mul_f64(t)).await;
            let (x, y) = lerp(start, end, t);
            self.contact(TOUCHSCREEN_STATE_CONTACT, x, y).await?;
        }
        Ok(())
    }

    /// Reports every finger on the screen at once, as a touchscreen does.
    pub async fn fingers(&mut self, contacts: &[Contact]) -> Result<()> {
        let contacts: Vec<_> = contacts
            .iter()
            .map(|c| {
                let (x, y) = to_hid(c.at, self.screen);
                TouchscreenContact { identity: c.id, touching: c.touching, x, y }
            })
            .collect();
        self.touch
            .send_multitouch(&contacts, None)
            .await
            .context("the phone didn't accept the touch")
    }

    pub async fn key(&mut self, usage: u64, down: bool) -> Result<()> {
        self.send_key(usage, if down { ButtonState::Down } else { ButtonState::Up }).await
    }

    pub async fn button(&mut self, button: Button, down: bool) -> Result<()> {
        let state = if down { ButtonState::Down } else { ButtonState::Up };
        self.buttons()
            .await
            .send_button(CONSUMER_PAGE, button.consumer_usage(), state)
            .await
            .context("the phone didn't accept the button press")
    }

    pub async fn press_button(&mut self, button: Button) -> Result<()> {
        self.hold_button(button, BUTTON_HOLD).await
    }

    /// Presses a button twice in quick succession, as a double click.
    pub async fn double_press(&mut self, button: Button) -> Result<()> {
        self.hold_button(button, DOUBLE_PRESS_HOLD).await?;
        tokio::time::sleep(DOUBLE_PRESS_GAP).await;
        self.hold_button(button, DOUBLE_PRESS_HOLD).await
    }

    async fn hold_button(&mut self, button: Button, hold: Duration) -> Result<()> {
        self.button(button, true).await?;
        tokio::time::sleep(hold).await;
        self.button(button, false).await
    }

    pub async fn type_text(&mut self, strokes: &[Stroke]) -> Result<()> {
        for &stroke in strokes {
            self.stroke(stroke).await?;
            tokio::time::sleep(KEY_GAP).await;
        }
        Ok(())
    }

    pub async fn press_key(&mut self, key: Key) -> Result<()> {
        self.stroke(Stroke { usage: key.usage(), shift: false }).await
    }

    /// Selects everything in the focused field with Command-A, and gives the selection a moment to take
    /// effect before the next key.
    pub async fn select_all(&mut self) -> Result<()> {
        self.press_with(Some(LEFT_GUI), KEY_A).await?;
        tokio::time::sleep(KEY_GAP).await;
        Ok(())
    }

    async fn send_key(&mut self, usage: u64, state: ButtonState) -> Result<()> {
        self.buttons()
            .await
            .send_keyboard(usage, state)
            .await
            .context("the phone didn't accept the key press")
    }

    async fn stroke(&mut self, stroke: Stroke) -> Result<()> {
        self.press_with(stroke.shift.then_some(LEFT_SHIFT), stroke.usage).await
    }

    /// Presses `key` with `modifier` held around it. The modifier is let go even if the key failed, so it isn't
    /// left held down; if both failed, the key's error is the one reported.
    async fn press_with(&mut self, modifier: Option<u64>, key: u64) -> Result<()> {
        if let Some(modifier) = modifier {
            self.send_key(modifier, ButtonState::Down).await?;
        }
        let pressed = async {
            self.send_key(key, ButtonState::Down).await?;
            self.send_key(key, ButtonState::Up).await
        }
        .await;
        match modifier {
            Some(modifier) => pressed.and(self.send_key(modifier, ButtonState::Up).await),
            None => pressed,
        }
    }

    async fn contact(&mut self, state: u8, x: u16, y: u16) -> Result<()> {
        self.touch
            .send_touchscreen(state, x, y, None)
            .await
            .context("the phone didn't accept the touch")
    }
}

/// Converts a point on screen to touchscreen coordinates. Points off screen are pulled to the nearest edge;
/// callers are expected to have checked them already.
fn to_hid(p: Point, screen: Size) -> (u16, u16) {
    let scale = |v: f64, max: f64| (v / max * HID_MAX).round().clamp(0.0, HID_MAX) as u16;
    (scale(p.x, screen.width), scale(p.y, screen.height))
}

fn lerp(a: (u16, u16), b: (u16, u16), t: f64) -> (u16, u16) {
    let mix = |a: u16, b: u16| (f64::from(a) + (f64::from(b) - f64::from(a)) * t).round() as u16;
    (mix(a.0, b.0), mix(a.1, b.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: Size = Size { width: 400.0, height: 800.0 };

    #[test]
    fn maps_corners_and_center() {
        assert_eq!(to_hid(Point { x: 0.0, y: 0.0 }, SCREEN), (0, 0));
        assert_eq!(to_hid(Point { x: 200.0, y: 400.0 }, SCREEN), (32768, 32768));
        assert_eq!(to_hid(Point { x: 400.0, y: 800.0 }, SCREEN), (65535, 65535));
    }

    #[test]
    fn pulls_off_screen_points_to_the_edge() {
        assert_eq!(to_hid(Point { x: -10.0, y: 900.0 }, SCREEN), (0, 65535));
    }

    #[test]
    fn interpolates_between_points() {
        assert_eq!(lerp((0, 100), (100, 0), 0.0), (0, 100));
        assert_eq!(lerp((0, 100), (100, 0), 0.5), (50, 50));
        assert_eq!(lerp((0, 100), (100, 0), 1.0), (100, 0));
    }
}
