//! Everything that lives as long as one tunnel to the phone: the tunnel itself and the services opened
//! through it. Each service is opened the first time it's needed and kept until the tunnel goes.

use std::{collections::HashSet, future::Future, time::Duration};

use anyhow::{Result, bail};
use idevice::{
    ReadWrite,
    core_device::{ImageFormat, ScreenCaptureServiceClient},
    springboardservices::{InterfaceOrientation, SpringBoardServicesClient},
};
use tokio::time::Instant;

use crate::{
    apps::{self, App, AppService},
    ax, ddi,
    device::{self, Device, Info},
    hid::Hid,
    live::Held,
    location::{self, Coordinate, Instruments},
    marks::Mark,
    phone::Invalid,
    refs::Refs,
    screen::{self, Format, Orientation, Point, Region, Size},
    tunnel::Tunnel,
    video::{VideoStream, Watch},
};

/// The phone's accessibility daemon, which serves `remoteAXService`.
const AX_DAEMON: &str = "/AccessibilityAudit.framework/Support/axauditd";

/// An accessibility session that's open while an app leaves the screen, or that opens before the app has
/// finished leaving, can hang the accessibility daemon. These are how long it takes the app to leave after
/// the Home press or the launch returns.
pub const HOME_QUIET: Duration = Duration::from_millis(600);
pub const LAUNCH_QUIET: Duration = Duration::from_millis(860);

pub struct Link {
    device: Device,
    pub info: Info,
    tunnel: Tunnel,
    hid: Option<Hid>,
    screenshots: Option<ScreenCaptureServiceClient<Box<dyn ReadWrite>>>,
    springboard: Option<SpringBoardServicesClient>,
    app_service: Option<AppService>,
    ax: Option<ax::Session>,
    /// No accessibility session opens before this, while an app is leaving the screen.
    ax_quiet_until: Option<Instant>,
    /// The numbers given to elements read in the current accessibility session.
    refs: Refs,
    instruments: Option<Instruments>,
    video: Option<VideoStream>,
    /// The installed apps, read once and again whenever a lookup misses, in case something was installed.
    apps: Option<Vec<App>>,
    /// What the viewer holds down. It belongs to the connection: a new one starts with nothing held.
    pub held: Held,
}

/// A read of the screen's elements failed, but the connection may be fine. Reads time out now and then while
/// the screen animates, so only the accessibility session is reset.
#[derive(Debug, thiserror::Error)]
#[error("couldn't read what's on screen: {0}. Try again.")]
pub struct ReadFailed(String);

impl Link {
    /// Connects to the phone. With `wifi`, a phone that isn't plugged in is reached over Wi-Fi, and one that
    /// is gets Wi-Fi connections turned on for later.
    pub async fn open(udid: Option<&str>, wifi: bool) -> Result<Self> {
        let device = device::find(udid, wifi).await?;
        let info = device.info().await?;
        if info.ios_major() < device::MIN_IOS {
            bail!(
                "iphonectl needs iOS {} or later, and this iPhone runs iOS {}",
                device::MIN_IOS,
                info.ios_version
            );
        }
        if wifi && !device.over_wifi {
            match device.allow_wifi().await {
                Ok(true) => tracing::info!(
                    "turned on Wi-Fi connections on the iPhone, so it works unplugged"
                ),
                Ok(false) => {}
                Err(e) => tracing::warn!("{e:#}; the iPhone will only work while plugged in"),
            }
        }
        let mut tunnel = Tunnel::open(&device).await?;
        // The disk image goes away when the phone restarts, so check every time we connect.
        ddi::ensure_mounted(&mut tunnel).await?;
        let over = if device.over_wifi { "Wi-Fi" } else { "USB" };
        tracing::info!("connected to {} (iOS {}) over {over}", info.name, info.ios_version);
        Ok(Self {
            device,
            info,
            tunnel,
            hid: None,
            screenshots: None,
            springboard: None,
            app_service: None,
            ax: None,
            ax_quiet_until: None,
            refs: Refs::default(),
            instruments: None,
            video: None,
            apps: None,
            held: Held::default(),
        })
    }

    pub async fn hid(&mut self) -> Result<&mut Hid> {
        opened(&mut self.hid, Hid::open(&mut self.tunnel, self.info.screen)).await
    }

    pub async fn app_service(&mut self) -> Result<&mut AppService> {
        opened(&mut self.app_service, self.tunnel.connect()).await
    }

    /// The accessibility session, opening a new one if there's none or it closed.
    async fn ax(&mut self) -> Result<&mut ax::Session> {
        if self.ax.as_ref().is_none_or(|session| !session.is_alive()) {
            if let Some(quiet_until) = self.ax_quiet_until.take() {
                tokio::time::sleep_until(quiet_until).await;
            }
            // Element IDs belong to the session that read them.
            self.refs = Refs::default();
            let session = match ax::Session::open(&mut self.tunnel).await {
                Err(e) if e.is::<ax::Unresponsive>() => {
                    tracing::warn!(
                        "the iPhone's accessibility daemon stopped answering; restarting it"
                    );
                    // iOS starts the daemon again when the next connection asks for it.
                    self.app_service()
                        .await?
                        .end(|executable| executable.ends_with(AX_DAEMON))
                        .await?;
                    ax::Session::open(&mut self.tunnel).await?
                }
                session => session?,
            };
            self.ax = Some(session);
        }
        Ok(self.ax.as_mut().expect("opened just above"))
    }

    /// Closes the accessibility session before an app leaves the screen. See [`HOME_QUIET`].
    pub fn close_ax(&mut self) {
        self.ax = None;
    }

    /// Keeps a new accessibility session from opening for `quiet`, while an app finishes leaving.
    pub fn quiet_ax(&mut self, quiet: Duration) {
        self.ax_quiet_until = Some(Instant::now() + quiet);
    }

    /// A failed read in a session that's still open usually means the screen was busy. A fresh session is
    /// all it needs; the tunnel may be fine.
    fn read_failed(&mut self, e: anyhow::Error) -> anyhow::Error {
        self.ax = None;
        ReadFailed(format!("{e:#}")).into()
    }

    /// The elements on screen, in reading order, numbered.
    pub async fn screen(&mut self) -> Result<ax::Screen> {
        let mut screen = match self.ax().await?.screen().await {
            Ok(screen) => screen,
            Err(e) => return Err(self.read_failed(e)),
        };
        self.refs.number(&mut screen);
        if screen.has_unplaced() {
            // Without the process list, no web page can be told apart, so none of their positions are kept.
            let web_pages = match self.web_page_processes().await {
                Ok(pids) => pids,
                Err(e) => {
                    tracing::debug!("couldn't list processes to find web pages: {e:#}");
                    HashSet::new()
                }
            };
            screen.forget_positions(&web_pages);
        }
        Ok(screen)
    }

    async fn web_page_processes(&mut self) -> Result<HashSet<i64>> {
        let processes = self.app_service().await?.processes().await?;
        Ok(processes
            .into_iter()
            .filter(|p| p.executable.contains("com.apple.WebKit.WebContent"))
            .map(|p| p.pid as i64)
            .collect())
    }

    /// Starts watching the screen, starting the phone's video stream if no one else is watching.
    pub async fn watch(&mut self) -> Result<Watch> {
        if self.video.as_ref().is_some_and(|video| !video.is_alive()) {
            self.video = None;
        }
        if self.video.is_none() {
            self.video = Some(VideoStream::start(&mut self.tunnel).await?);
            tracing::info!("started the screen stream");
        }
        let (frames, keyframes) = self.video.as_ref().expect("started just above").watch();
        let Size { width, height } = self.info.screen;
        let scale = self.info.scale;
        let pixels = |points: f64| (points * scale).round() as u32;
        Ok(Watch {
            frames,
            keyframes,
            width: pixels(width),
            height: pixels(height),
            scale,
            name: self.info.name.clone(),
            ios_version: self.info.ios_version.clone(),
        })
    }

    /// Stops the video stream once no one is watching. While it runs, the phone never locks itself.
    pub async fn stop_video_if_unwatched(&mut self) {
        if self.video.as_ref().is_some_and(|video| video.viewers() == 0)
            && let Some(video) = self.video.take()
        {
            video.stop().await;
            tracing::info!("stopped the screen stream, since no one is watching");
        }
    }

    pub async fn needs_passcode(&self) -> Result<bool> {
        self.device.needs_passcode().await
    }

    /// The name of the app in front, or an empty one when SpringBoard is.
    pub async fn front_name(&mut self) -> Result<String> {
        match self.ax().await?.front_name().await {
            Ok(name) => Ok(name),
            Err(e) => Err(self.read_failed(e)),
        }
    }

    /// Does to an element what VoiceOver would. Returns false if the phone refused.
    pub async fn perform(&mut self, element: ax::ElementId, action: ax::Action) -> Result<bool> {
        self.ax().await?.perform(element, action).await
    }

    /// A screenshot in points, with `marked`'s numbered elements outlined on it if given.
    pub async fn screenshot(
        &mut self,
        region: Option<Region>,
        format: Format,
        marked: Option<&ax::Screen>,
    ) -> Result<Vec<u8>> {
        let reused = self.screenshots.is_some();
        let png = match self.png().await {
            // Now and then the phone closes the screenshot connection on its own. A fresh one is all that
            // needs, and the rest of the connection, such as the elements' numbers, stays as it is.
            Err(e) if reused => {
                tracing::debug!("taking the screenshot again on a fresh connection after: {e:#}");
                self.screenshots = None;
                self.png().await?
            }
            png => png?,
        };
        let marks = marked.map(marks).unwrap_or_default();
        screen::to_points(&png, self.info.scale, region, format, &marks)
    }

    async fn png(&mut self) -> Result<Vec<u8>> {
        let client = opened(&mut self.screenshots, self.tunnel.connect()).await?;
        // The phone only takes "png" here: idevice's name for JPEG is one iOS 27 refuses.
        Ok(client.take_screenshot(None, ImageFormat::Png).await?)
    }

    /// Makes the phone report `at` as its location, or with `None`, its real location again.
    pub async fn set_location(&mut self, at: Option<Coordinate>) -> Result<()> {
        let instruments = opened(&mut self.instruments, self.tunnel.connect()).await?;
        location::simulate(instruments, at).await
    }

    pub async fn orientation(&mut self) -> Result<Orientation> {
        let springboard = opened(&mut self.springboard, self.device.springboard()).await?;
        let reported = springboard.get_interface_orientation().await;
        if reported.is_err() {
            // SpringBoard's connection is separate from the tunnel; a fresh one is all a failure needs.
            self.springboard = None;
        }
        Ok(match reported? {
            InterfaceOrientation::PortraitUpsideDown => Orientation::PortraitUpsideDown,
            InterfaceOrientation::LandscapeRight => Orientation::LandscapeRight,
            InterfaceOrientation::LandscapeLeft => Orientation::LandscapeLeft,
            // SpringBoard only says "unknown" while it starts up, which is upright.
            InterfaceOrientation::Portrait | InterfaceOrientation::Unknown => Orientation::Portrait,
        })
    }

    pub async fn view(&mut self) -> Result<View> {
        Ok(View { orientation: self.orientation().await?, upright: self.info.screen })
    }

    /// The installed apps, read again if `fresh` or if they haven't been read yet.
    pub async fn apps(&mut self, fresh: bool) -> Result<&[App]> {
        if fresh || self.apps.is_none() {
            self.apps = Some(apps::installed(self.device.provider()).await?);
        }
        Ok(self.apps.as_deref().expect("read just above"))
    }

    /// The app with this bundle ID or name, reading the list again before giving up.
    pub async fn app(&mut self, name_or_id: &str) -> Result<App> {
        if apps::find(self.apps(false).await?, name_or_id).is_empty() {
            // It may have been installed since the list was read.
            self.apps(true).await?;
        }
        match apps::find(self.apps(false).await?, name_or_id).as_slice() {
            [app] => Ok((*app).clone()),
            [] => Err(Invalid(format!(
                "no app called {name_or_id:?} is installed. Use list_apps to see the names."
            ))
            .into()),
            several => {
                let ids: Vec<&str> = several.iter().map(|a| a.bundle_id.as_str()).collect();
                Err(Invalid(format!(
                    "{} apps are called {name_or_id:?}. Use a bundle ID instead: {}",
                    several.len(),
                    ids.join(", ")
                ))
                .into())
            }
        }
    }
}

/// The screen at one moment: which way it's turned, and its size held upright.
#[derive(Clone, Copy)]
pub struct View {
    orientation: Orientation,
    upright: Size,
}

impl View {
    /// The screen as the person sees it.
    pub fn screen(&self) -> Size {
        self.orientation.screen(self.upright)
    }

    /// Checks that a point the person sees is on screen, and finds where it is on the screen held upright.
    pub fn upright(&self, p: Point) -> Result<Point> {
        let screen = self.orientation.screen(self.upright);
        if !screen.contains(p) {
            return Err(Invalid(format!(
                "({}, {}) is off the screen, which is {} x {} points as it's turned now",
                p.x, p.y, screen.width, screen.height
            ))
            .into());
        }
        Ok(self.orientation.to_upright(p, self.upright))
    }
}

/// The numbered elements a screenshot outlines: those `list_elements` lists on lines of their own.
fn marks(screen: &ax::Screen) -> Vec<Mark> {
    screen
        .elements
        .iter()
        .filter(|e| e.depth > 0 && e.kind != "Key")
        .filter_map(|e| Some(Mark { number: e.number?, frame: e.frame? }))
        .collect()
}

async fn opened<T>(slot: &mut Option<T>, open: impl Future<Output = Result<T>>) -> Result<&mut T> {
    if slot.is_none() {
        *slot = Some(open.await?);
    }
    Ok(slot.as_mut().expect("opened just above"))
}
