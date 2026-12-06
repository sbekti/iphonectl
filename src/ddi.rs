//! The Developer Disk Image (DDI): Apple's signed bundle of developer services, which iOS loads on request.
//!
//! The HID service we use for touches lives in this image, so it has to be mounted before we can control the
//! phone, and again after every reboot. Apple ships it inside Xcode. We download the same files from a
//! community mirror, but only from a fixed commit, and check every file against a SHA-256 hash recorded here.
//! The phone also checks Apple's signature during the mount, after the image is personalized with Apple's
//! signing server.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use idevice::cryptexd::{self, Cryptex1Assets};
use sha2::{Digest, Sha256};

use crate::tunnel::Tunnel;

/// The DeveloperDiskImage repository at a fixed commit (Xcode 27 build 27B52), so the files can't change
/// under us.
const SOURCE: &str = "https://raw.githubusercontent.com/doronz88/DeveloperDiskImage/\
dcec53989fa57695c2b3d3e11c2585f4735b2fef/PersonalizedImages/Xcode_iOS_DDI_Cryptex";

/// The image is about 17 MB in all. This is generous for that, and still ends a stalled download.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(300);

/// Every file in the image, with its SHA-256 hash.
const FILES: [(&str, &str); 5] = [
    ("BuildManifest.plist", "537391eb2f37e604fc693f422c1568af97220067853e663391ba3e8258569d6e"),
    ("Image.dmg", "500d4139f7963650e6c796d950267ed38909e7d183ad26bba073257529bfe173"),
    ("Image.dmg.cryptex_info", "0180ee20ce5daa7978fe38f24c742361726789ea6af82c3c1d2afc480734a531"),
    ("Image.dmg.root_hash", "5f3281961396be5fe008e11641ffc25c7db24c11d3789ff0c4ff0fa6d47b94ca"),
    ("Image.dmg.trustcache", "2719aa3f1c99245432512116fb8a56d55ec224c706e545772d4c17c1233ac475"),
];

/// Whether the phone already has a developer image mounted (ours, Xcode's, or anyone else's).
pub async fn is_mounted(tunnel: &mut Tunnel) -> Result<bool> {
    let (adapter, handshake) = tunnel.parts();
    let installed = cryptexd::installed_ddi(adapter, handshake)
        .await
        .context("couldn't ask cryptexd what's mounted")?;
    Ok(installed.is_some())
}

pub async fn ensure_mounted(tunnel: &mut Tunnel) -> Result<()> {
    if is_mounted(tunnel).await? {
        return Ok(());
    }
    tracing::info!("mounting the developer disk image");
    mount(tunnel).await
}

/// Downloads the image if needed, then has the phone mount it.
pub async fn mount(tunnel: &mut Tunnel) -> Result<()> {
    let dir = download().await?;
    let assets =
        Cryptex1Assets::load(&dir).await.context("couldn't read the developer disk image files")?;
    let (adapter, handshake) = tunnel.parts();
    cryptexd::install_ddi(adapter, handshake, &assets)
        .await
        .context("mounting the developer disk image failed. Is Developer Mode on, and is the iPhone unlocked?")?;
    Ok(())
}

/// Makes sure every file is in the cache with the right hash, and returns the cache folder.
async fn download() -> Result<PathBuf> {
    let dir = dirs::cache_dir()
        .context("couldn't find a cache folder for this user")?
        .join("iphonectl/ddi");
    tokio::fs::create_dir_all(&dir)
        .await
        .with_context(|| format!("couldn't create {}", dir.display()))?;

    for (name, hash) in FILES {
        let path = dir.join(name);
        if file_matches(&path, hash).await {
            continue;
        }
        tracing::info!("downloading {name}");
        let url = format!("{SOURCE}/{name}");
        let response = tokio::time::timeout(DOWNLOAD_TIMEOUT, idevice::http::get(&url))
            .await
            .with_context(|| {
                format!("downloading {url} took too long. Check the network and try again.")
            })?
            .with_context(|| format!("couldn't download {url}"))?;
        if response.status != 200 {
            bail!("downloading {url} failed with HTTP {}", response.status);
        }
        if sha256_hex(&response.body) != hash {
            bail!(
                "{name} didn't match its expected hash, so it wasn't saved. The download may be corrupt."
            );
        }
        // Write to a temporary name first, so an interrupted download never leaves a half file behind.
        let partial = dir.join(format!("{name}.partial"));
        tokio::fs::write(&partial, &response.body)
            .await
            .with_context(|| format!("couldn't save {name}"))?;
        tokio::fs::rename(&partial, &path)
            .await
            .with_context(|| format!("couldn't save {name}"))?;
    }
    Ok(dir)
}

async fn file_matches(path: &Path, hash: &str) -> bool {
    match tokio::fs::read(path).await {
        Ok(bytes) => sha256_hex(&bytes) == hash,
        Err(_) => false,
    }
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_as_lowercase_hex() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
