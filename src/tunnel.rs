//! The CoreDevice tunnel: a user-space TCP/IP link to the phone, running inside one lockdown connection.
//!
//! iOS 17 moved developer services behind this tunnel. Once it's up, the phone's Remote Service Discovery (RSD)
//! endpoint lists every service by name and port, and [`Tunnel::connect`] opens any of them. The TCP stack runs
//! in this process, so no root access or network interface is needed.

use std::time::Duration;

use anyhow::{Context, Result, bail};
use idevice::{
    IdeviceError, IdeviceService, RsdService, core_device_proxy::CoreDeviceProxy,
    rsd::RsdHandshake, tcp::handle::AdapterHandle,
};

use crate::device::Device;

/// Opening the tunnel takes about a second over USB. Much longer means the phone isn't answering.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);

pub struct Tunnel {
    adapter: AdapterHandle,
    handshake: RsdHandshake,
}

impl Tunnel {
    pub async fn open(device: &Device) -> Result<Self> {
        tokio::time::timeout(OPEN_TIMEOUT, Self::open_inner(device))
            .await
            .context("the iPhone took too long to open the tunnel")?
    }

    async fn open_inner(device: &Device) -> Result<Self> {
        let proxy = match CoreDeviceProxy::connect(device.provider()).await {
            Ok(proxy) => proxy,
            Err(IdeviceError::PasswordProtected | IdeviceError::DeviceLocked) => {
                bail!("the iPhone is locked. Unlock it, then try again.")
            }
            Err(e) => return Err(e).context("couldn't start the CoreDevice proxy"),
        };
        let rsd_port = proxy.tunnel_info().server_rsd_port;
        let mut adapter =
            proxy.create_software_tunnel().context("couldn't create the tunnel")?.to_async_handle();
        let stream = adapter
            .connect(rsd_port)
            .await
            .context("couldn't reach service discovery in the tunnel")?;
        let handshake =
            RsdHandshake::new(stream).await.context("the service discovery handshake failed")?;
        Ok(Self { adapter, handshake })
    }

    pub async fn connect<S: RsdService>(&mut self) -> Result<S> {
        S::connect_rsd(&mut self.adapter, &mut self.handshake)
            .await
            .with_context(|| format!("couldn't open {}", S::rsd_service_name()))
    }

    /// Lets idevice helpers that drive several connections themselves (like the disk image install) use the
    /// tunnel directly.
    pub fn parts(&mut self) -> (&mut AdapterHandle, &mut RsdHandshake) {
        (&mut self.adapter, &mut self.handshake)
    }
}
