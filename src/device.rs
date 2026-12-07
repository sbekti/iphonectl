//! Finding the iPhone through usbmuxd and talking to its lockdown service.
//!
//! Everything here happens outside the CoreDevice tunnel: listing phones, pairing, reading basic facts, and
//! checking Developer Mode. The tunnel itself is opened in [`crate::tunnel`].

use anyhow::{Context, Result, bail};
use idevice::{
    IdeviceError, IdeviceService,
    amfi::AmfiClient,
    lockdown::LockdownClient,
    provider::{IdeviceProvider, UsbmuxdProvider},
    springboardservices::SpringBoardServicesClient,
    usbmuxd::{Connection, UsbmuxdAddr, UsbmuxdConnection, UsbmuxdDevice},
};

use crate::screen::Size;

/// The oldest iOS release this tool supports. Earlier releases lack the HID and accessibility services we use.
pub const MIN_IOS: u32 = 27;

/// Label usbmuxd and lockdown attach to our connections, visible in the phone's logs.
const LABEL: &str = "iphonectl";

/// Where lockdown keeps the switch that lets the phone be reached over Wi-Fi.
const WIRELESS_LOCKDOWN: Option<&str> = Some("com.apple.mobile.wireless_lockdown");

/// A phone usbmuxd can reach, over USB or Wi-Fi.
#[derive(Debug)]
pub struct Device {
    pub udid: String,
    pub over_wifi: bool,
    provider: UsbmuxdProvider,
}

/// Facts about a phone that lockdown shares once a session is open.
#[derive(Debug)]
pub struct Info {
    pub name: String,
    pub model: String,
    pub ios_version: String,
    /// The screen in points, held upright.
    pub screen: Size,
    /// Pixels per point.
    pub scale: f64,
}

impl Info {
    pub fn ios_major(&self) -> u32 {
        self.ios_version.split('.').next().and_then(|v| v.parse().ok()).unwrap_or(0)
    }
}

/// Lists the phones usbmuxd can reach. A phone that's both plugged in and on Wi-Fi is listed twice.
pub async fn list() -> Result<Vec<UsbmuxdDevice>> {
    let devices =
        usbmuxd().await?.get_devices().await.context("couldn't list devices from usbmuxd")?;
    Ok(devices
        .into_iter()
        .filter(|d| !matches!(d.connection_type, Connection::Unknown(_)))
        .collect())
}

/// Finds the phone to use: the one with `udid`, or the only phone there is when `udid` is `None`. Only USB
/// counts unless `wifi`, and a phone reachable both ways is used over USB, which is faster.
pub async fn find(udid: Option<&str>, wifi: bool) -> Result<Device> {
    let devices = list().await?;
    let mut phones: Vec<&UsbmuxdDevice> = Vec::new();
    for d in devices.iter().filter(|d| wifi || d.connection_type == Connection::Usb) {
        match phones.iter_mut().find(|p| p.udid.eq_ignore_ascii_case(&d.udid)) {
            Some(phone) if d.connection_type == Connection::Usb => *phone = d,
            Some(_) => {}
            None => phones.push(d),
        }
    }
    let (reach, fix) = if wifi {
        (
            "attached over USB or reachable over Wi-Fi",
            "Unlock it, since a locked iPhone leaves Wi-Fi after about 30 seconds, or plug it in.",
        )
    } else {
        ("attached over USB", "Plug it in with a data cable and unlock it.")
    };
    let device = match (udid, phones.as_slice()) {
        (Some(udid), _) => phones
            .iter()
            .find(|d| d.udid.eq_ignore_ascii_case(udid))
            .with_context(|| format!("no iPhone with UDID {udid} is {reach}. {fix}"))?,
        (None, [only]) => only,
        (None, []) => bail!("no iPhone is {reach}. {fix}"),
        (None, _) => {
            bail!("more than one iPhone is {reach}. Pick one with --udid (see `iphonectl list`).")
        }
    };
    Ok(Device {
        udid: device.udid.clone(),
        over_wifi: device.connection_type != Connection::Usb,
        provider: device.to_provider(UsbmuxdAddr::default(), LABEL),
    })
}

async fn usbmuxd() -> Result<UsbmuxdConnection> {
    UsbmuxdAddr::default()
        .connect(0)
        .await
        .context("couldn't reach usbmuxd. Is this a Mac, or is usbmuxd running?")
}

impl Device {
    pub fn provider(&self) -> &dyn IdeviceProvider {
        &self.provider
    }

    /// Asks the phone to trust this computer and stores the pairing record with usbmuxd, replacing any old
    /// one. An old record may still exist after the phone has stopped trusting this computer, so we always
    /// pair rather than check for one.
    ///
    /// The phone shows a "Trust This Computer?" prompt, and this waits until someone answers it.
    pub async fn pair(&self) -> Result<()> {
        let mut mux = usbmuxd().await?;
        let buid = mux.get_buid().await.context("couldn't read this computer's ID from usbmuxd")?;
        // Lockdown wants a host ID in uppercase UUID form; it only has to be unique to this pairing.
        let host_id = uuid::Uuid::new_v4().to_string().to_uppercase();

        let mut lockdown =
            LockdownClient::connect(&self.provider).await.context("couldn't reach lockdown")?;
        let record = match lockdown.pair(&host_id, &buid, Some(LABEL)).await {
            Ok(record) => record,
            Err(IdeviceError::UserDeniedPairing) => {
                bail!("the iPhone declined to trust this computer")
            }
            Err(IdeviceError::PasswordProtected) => bail!("unlock the iPhone, then run this again"),
            Err(e) => return Err(e).context("pairing failed"),
        };
        let bytes = record.serialize().context("couldn't encode the pairing record")?;
        usbmuxd()
            .await?
            .save_pair_record(&self.udid, bytes)
            .await
            .context("usbmuxd didn't save the pairing record")
    }

    /// Whether this computer holds a pairing record the phone still accepts. A record can outlive the phone's
    /// trust, for example after Settings > General > Transfer or Reset > Reset Location & Privacy.
    /// Other failures, such as usbmuxd being unreachable, are errors rather than "no", so they don't start a
    /// needless pairing.
    pub async fn trusts_this_computer(&self) -> Result<bool> {
        let Ok(pairing) = self.provider.get_pairing_file().await else { return Ok(false) };
        let mut lockdown =
            LockdownClient::connect(&self.provider).await.context("couldn't reach lockdown")?;
        Ok(lockdown.start_session(&pairing).await.is_ok())
    }

    /// Opens a lockdown session, which needs the pairing record.
    async fn lockdown(&self) -> Result<LockdownClient> {
        let pairing = self
            .provider
            .get_pairing_file()
            .await
            .context("this computer isn't paired with the iPhone. Run `iphonectl setup`.")?;
        let mut lockdown =
            LockdownClient::connect(&self.provider).await.context("couldn't reach lockdown")?;
        lockdown.start_session(&pairing).await.context(
            "the iPhone doesn't trust this computer anymore. Run `iphonectl setup` to pair again.",
        )?;
        Ok(lockdown)
    }

    /// Whether the phone needs its passcode to unlock, which it does while it's locked. A phone without a
    /// passcode, or one set to ask for it only after a while, doesn't right after locking.
    pub async fn needs_passcode(&self) -> Result<bool> {
        let value = self
            .lockdown()
            .await?
            .get_value(Some("PasswordProtected"), None)
            .await
            .context("couldn't ask the iPhone whether it's locked")?;
        value.as_boolean().context("the iPhone's lock state wasn't a yes or no")
    }

    pub async fn info(&self) -> Result<Info> {
        // Lockdown keeps the screen's pixel size and scale in this domain.
        const DISPLAY: Option<&str> = Some("com.apple.mobile.iTunes");

        let mut lockdown = self.lockdown().await?;
        let mut value = async |key: &str, domain: Option<&str>| {
            lockdown
                .get_value(Some(key), domain)
                .await
                .with_context(|| format!("couldn't read {key} from the iPhone"))
        };
        let string = |v: plist::Value| v.as_string().unwrap_or_default().to_owned();
        let pixels = |v: plist::Value| v.as_unsigned_integer().and_then(|n| u32::try_from(n).ok());

        let name = string(value("DeviceName", None).await?);
        let model = string(value("ProductType", None).await?);
        let ios_version = string(value("ProductVersion", None).await?);
        let width = pixels(value("ScreenWidth", DISPLAY).await?);
        let height = pixels(value("ScreenHeight", DISPLAY).await?);
        let scale = value("ScreenScaleFactor", DISPLAY).await?;
        let scale = scale.as_real().or_else(|| scale.as_unsigned_integer().map(|n| n as f64));
        let (Some(width), Some(height), Some(scale)) = (width, height, scale) else {
            bail!("the iPhone didn't report its screen size");
        };
        Ok(Info {
            name,
            model,
            ios_version,
            screen: Size::from_pixels(width, height, scale),
            scale,
        })
    }

    /// Lets usbmuxd reach the phone over Wi-Fi from now on, as Finder's "Show this iPhone when on Wi-Fi" does.
    /// Only works over USB. Returns whether it was off before.
    pub async fn allow_wifi(&self) -> Result<bool> {
        const KEY: &str = "EnableWifiConnections";
        let mut lockdown = self.lockdown().await?;
        let current = lockdown.get_value(Some(KEY), WIRELESS_LOCKDOWN).await.ok();
        if current.and_then(|v| v.as_boolean()) == Some(true) {
            return Ok(false);
        }
        lockdown
            .set_value(KEY, true.into(), WIRELESS_LOCKDOWN)
            .await
            .context("couldn't turn on Wi-Fi connections on the iPhone")?;
        Ok(true)
    }

    /// SpringBoard's lockdown service, which knows which way the interface is turned.
    pub async fn springboard(&self) -> Result<SpringBoardServicesClient> {
        SpringBoardServicesClient::connect(&self.provider)
            .await
            .context("couldn't reach SpringBoard")
    }

    pub async fn developer_mode_enabled(&self) -> Result<bool> {
        let mut amfi =
            AmfiClient::connect(&self.provider).await.context("couldn't reach the AMFI service")?;
        amfi.get_developer_mode_status().await.context("couldn't read the Developer Mode status")
    }

    /// Makes the Developer Mode switch appear in Settings. It stays hidden until a computer asks for it.
    pub async fn reveal_developer_mode(&self) -> Result<()> {
        let mut amfi =
            AmfiClient::connect(&self.provider).await.context("couldn't reach the AMFI service")?;
        amfi.reveal_developer_mode_option_in_ui()
            .await
            .context("couldn't reveal the Developer Mode switch")
    }
}
