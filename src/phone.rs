//! The connection to the phone, shared by every request the server handles.
//!
//! Opening the tunnel takes about a second, so it's kept open between requests. It's opened when the first
//! request needs it. When a request fails, the connection is thrown away and the next request opens a new
//! one. That covers unplugging, phone restarts and anything else that kills the tunnel. Bad input is the
//! exception: it's reported as [`Invalid`] and leaves the connection alone. Nothing is retried
//! automatically: repeating a tap that may already have landed could do something twice, so the caller
//! decides.

use std::time::Duration;

use anyhow::Result;

mod actions;
mod elements;
mod viewer;

pub use actions::Direction;
pub use elements::{Front, Readback, Tapped, Until, Waited, pages};
pub use viewer::Sender;

use crate::{
    apps::{self, App},
    device::Info,
    hid::Button,
    keyboard::{self, Key},
    link::{Link, ReadFailed},
    screen::{Format, Orientation, Point, Region},
    shortcuts::{self, Action, SystemView},
    video::Watch,
};

/// No gesture should take longer than this. A longer one is almost certainly a mistake.
const MAX_GESTURE: Duration = Duration::from_secs(10);

/// Typing runs about 40 characters a second. Much more than this in one go is likely a mistake, and would
/// hold up every other request.
const MAX_TEXT: usize = 2000;

/// The most taps in one quick series. Three is a triple tap; more taps a stepper or a key repeatedly.
const MAX_TAPS: u32 = 10;

/// How long the phone takes to close an app and show the Home Screen. A swipe meanwhile goes to the app.
const HOME_SETTLE: Duration = Duration::from_millis(1000);

/// How long an app takes to zoom open. Touches during the animation are lost.
const LAUNCH_SETTLE: Duration = Duration::from_millis(800);

/// A request refused because its input was wrong: an off-screen point, an unknown app. The connection is fine,
/// so it's kept.
#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct Invalid(pub String);

pub struct Phone {
    udid: Option<String>,
    wifi: bool,
    /// The viewer that paused agent input, if one did.
    paused_by: Option<u64>,
    link: Option<Link>,
}

impl Phone {
    /// A phone that connects on first use. `udid` picks the phone when more than one is attached, and `wifi`
    /// lets it be reached over Wi-Fi when it isn't plugged in.
    pub fn new(udid: Option<String>, wifi: bool) -> Self {
        Self { udid, wifi, paused_by: None, link: None }
    }

    pub async fn info(&mut self) -> Result<String> {
        let Info { name, model, ios_version, screen, .. } = &self.link().await?.info;
        Ok(format!(
            "{name} ({model}), iOS {ios_version}. Held upright, the screen is {} x {} points.",
            screen.width, screen.height
        ))
    }

    /// A screenshot scaled so one pixel is one point, of the whole screen or just `region`.
    pub async fn screenshot(&mut self, region: Option<Region>, format: Format) -> Result<Vec<u8>> {
        let link = self.link().await?;
        let result = link.screenshot(region, format).await;
        self.settle(result)
    }

    /// Taps `count` times in quick succession: twice for a double tap.
    pub async fn tap(&mut self, at: Point, count: u32) -> Result<()> {
        self.hands_free(Sender::Agent)?;
        if !(1..=MAX_TAPS).contains(&count) {
            return Err(Invalid(format!("tap from 1 to {MAX_TAPS} times")).into());
        }
        let link = self.link().await?;
        let result = async {
            let at = link.view().await?.upright(at)?;
            link.hid().await?.tap(at, count).await
        };
        let result = result.await;
        self.settle(result)
    }

    pub async fn long_press(&mut self, at: Point, hold: Duration) -> Result<()> {
        self.hands_free(Sender::Agent)?;
        let link = self.link().await?;
        let result = async {
            check_duration(hold)?;
            let at = link.view().await?.upright(at)?;
            link.hid().await?.long_press(at, hold).await
        };
        let result = result.await;
        self.settle(result)
    }

    /// Drags from `from` to `to` over `duration`, after first holding still at `from` for `hold`. Holding
    /// first picks up things that move, such as app icons and list rows.
    pub async fn swipe(
        &mut self,
        from: Point,
        to: Point,
        hold: Duration,
        duration: Duration,
    ) -> Result<()> {
        self.hands_free(Sender::Agent)?;
        let link = self.link().await?;
        let result = async {
            check_duration(hold + duration)?;
            let view = link.view().await?;
            let (from, to) = (view.upright(from)?, view.upright(to)?);
            link.hid().await?.swipe(from, to, hold, duration).await
        };
        let result = result.await;
        self.settle(result)
    }

    /// Opens the App Switcher, Control Center, Notification Center or Spotlight.
    pub async fn open(&mut self, system_view: SystemView, sender: Sender) -> Result<()> {
        self.hands_free(sender)?;
        let link = self.link().await?;
        let result = async {
            let view = link.view().await?;
            match shortcuts::action(system_view, view.screen()) {
                Action::Drag(d) => {
                    let (from, to) = (view.upright(d.from)?, view.upright(d.to)?);
                    link.hid().await?.swipe(from, to, Duration::ZERO, d.duration).await
                }
                Action::DoublePressHome => link.hid().await?.double_press(Button::Home).await,
                Action::SpotlightFromHomeScreen => {
                    link.hid().await?.press_button(Button::Home).await?;
                    tokio::time::sleep(HOME_SETTLE).await;
                    // The Home Screen may be turned differently from the app that was showing.
                    let view = link.view().await?;
                    let d = shortcuts::spotlight_drag(view.screen());
                    let (from, to) = (view.upright(d.from)?, view.upright(d.to)?);
                    link.hid().await?.swipe(from, to, Duration::ZERO, d.duration).await
                }
            }
        };
        let result = result.await;
        self.settle(result)
    }

    pub async fn press_button(&mut self, button: Button, sender: Sender) -> Result<()> {
        self.hands_free(sender)?;
        let link = self.link().await?;
        let result = async { link.hid().await?.press_button(button).await }.await;
        self.settle(result)
    }

    /// Types `text` as if on a hardware keyboard, into whatever has focus. With `replace`, first selects
    /// everything in the field, so the text takes its place, and empty text clears it.
    pub async fn type_text(&mut self, text: &str, replace: bool) -> Result<()> {
        self.hands_free(Sender::Agent)?;
        if text.chars().count() > MAX_TEXT {
            return Err(Invalid(format!("type at most {MAX_TEXT} characters at a time")).into());
        }
        let strokes = keyboard::strokes(text).map_err(|c| {
            Invalid(format!("{c:?} can't be typed. Only the characters on a US keyboard can."))
        })?;
        let link = self.link().await?;
        let result = async {
            let hid = link.hid().await?;
            if replace {
                hid.select_all().await?;
                if strokes.is_empty() {
                    hid.press_key(Key::Delete).await?;
                }
            }
            hid.type_text(&strokes).await
        };
        let result = result.await;
        self.settle(result)
    }

    pub async fn press_key(&mut self, key: Key) -> Result<()> {
        self.hands_free(Sender::Agent)?;
        let link = self.link().await?;
        let result = async { link.hid().await?.press_key(key).await }.await;
        self.settle(result)
    }

    /// Starts watching the screen as video.
    pub async fn watch(&mut self) -> Result<Watch> {
        let link = self.link().await?;
        let result = link.watch().await;
        self.settle(result)
    }

    pub async fn stop_video_if_unwatched(&mut self) {
        if let Some(link) = self.link.as_mut() {
            link.stop_video_if_unwatched().await;
        }
    }

    /// Which way the screen is turned. A failure here doesn't drop the connection.
    pub async fn orientation(&mut self) -> Result<Orientation> {
        self.link().await?.orientation().await
    }

    /// Every app a person can open.
    pub async fn apps(&mut self) -> Result<Vec<App>> {
        let link = self.link().await?;
        let result = link.apps(true).await.map(<[App]>::to_vec);
        self.settle(result)
    }

    /// Brings an app to the front, starting it if needed. Returns its name.
    pub async fn launch(&mut self, name_or_id: &str) -> Result<String> {
        self.hands_free(Sender::Agent)?;
        let link = self.link().await?;
        let result = async {
            let app = link.app(name_or_id).await?;
            link.app_service().await?.launch(&app.bundle_id, None).await?;
            tokio::time::sleep(LAUNCH_SETTLE).await;
            Ok(app.name)
        };
        let result = result.await;
        self.settle(result)
    }

    /// Ends every process of an app. Returns its name and whether it was running.
    pub async fn kill(&mut self, name_or_id: &str) -> Result<(String, bool)> {
        self.hands_free(Sender::Agent)?;
        let link = self.link().await?;
        let result = async {
            let app = link.app(name_or_id).await?;
            let killed = link.app_service().await?.kill(&app).await?;
            Ok((app.name, killed > 0))
        };
        let result = result.await;
        self.settle(result)
    }

    /// Opens a link in the app that handles it. Returns that app's name.
    pub async fn open_url(&mut self, url: &str) -> Result<String> {
        self.hands_free(Sender::Agent)?;
        let link = self.link().await?;
        let result = async {
            let mut app = apps::for_url(link.apps(false).await?, url).cloned();
            if app.is_none() {
                app = apps::for_url(link.apps(true).await?, url).cloned();
            }
            let Some(app) = app else {
                return Err(Invalid(format!("no app on the iPhone opens {url}")).into());
            };
            link.app_service().await?.launch(&app.bundle_id, Some(url)).await?;
            tokio::time::sleep(LAUNCH_SETTLE).await;
            Ok(app.name)
        };
        let result = result.await;
        self.settle(result)
    }

    /// Drops the connection. The next request opens a new one.
    pub fn disconnect(&mut self) {
        self.link = None;
    }

    async fn link(&mut self) -> Result<&mut Link> {
        if self.link.is_none() {
            let link = Link::open(self.udid.as_deref(), self.wifi).await?;
            self.link = Some(link);
        }
        Ok(self.link.as_mut().expect("opened just above"))
    }

    /// Passes a result through, dropping the connection if the request failed for any reason that may mean
    /// the connection is broken. Bad input doesn't, and neither does a failed read of the screen's elements.
    fn settle<T>(&mut self, result: Result<T>) -> Result<T> {
        if let Err(e) = &result
            && !e.is::<Invalid>()
            && !e.is::<ReadFailed>()
            && self.link.take().is_some()
        {
            tracing::warn!("dropping the connection after: {e:#}");
        }
        result
    }
}

fn check_duration(d: Duration) -> Result<()> {
    if d > MAX_GESTURE {
        return Err(Invalid(format!(
            "a gesture can last at most {} seconds",
            MAX_GESTURE.as_secs()
        ))
        .into());
    }
    Ok(())
}
