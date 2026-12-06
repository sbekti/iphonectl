//! HTTPS, for serving on a network address where browsers need a secure page to decode video, and where the
//! access token shouldn't travel in plain text.
//!
//! Without a certificate of your own, the server makes a self-signed one in memory each time it starts, and
//! writes nothing to disk, the way Traefik does. Browsers warn about it once per start. A certificate from
//! mkcert, `tailscale cert` or an ACME client avoids the warning.

use std::{net::SocketAddr, path::Path, time::Duration};

use anyhow::{Context, Result};
use axum_server::tls_rustls::RustlsConfig;
use rcgen::{CertificateParams, KeyPair};
use sha2::{Digest, Sha256};
use time::OffsetDateTime;

/// A new certificate is made at every start, so this only needs to outlast a long-running server.
const GENERATED_LIFETIME: Duration = Duration::from_secs(365 * 24 * 60 * 60);

pub struct Tls {
    pub config: RustlsConfig,
    /// The SHA-256 fingerprint of a generated certificate, to compare with what the browser shows.
    pub fingerprint: Option<String>,
}

/// Loads a certificate chain and its private key from PEM files.
pub async fn load(certificate: &Path, key: &Path) -> Result<Tls> {
    let config = RustlsConfig::from_pem_file(certificate, key).await.with_context(|| {
        format!(
            "couldn't use {} and {} as the TLS certificate and key",
            certificate.display(),
            key.display()
        )
    })?;
    Ok(Tls { config, fingerprint: None })
}

/// Makes a self-signed certificate for this run, naming the loopback addresses and the one the server listens
/// on.
pub async fn generate(listen: SocketAddr) -> Result<Tls> {
    let mut params =
        CertificateParams::new(names(listen)).context("couldn't describe the certificate")?;
    params.distinguished_name.push(rcgen::DnType::CommonName, "iphonectl");
    let now = OffsetDateTime::now_utc();
    // A day of slack for clocks that run slightly behind.
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + GENERATED_LIFETIME;
    let key = KeyPair::generate().context("couldn't generate a key for the certificate")?;
    let certificate = params.self_signed(&key).context("couldn't make the certificate")?;

    let fingerprint = colon_hex(&Sha256::digest(certificate.der()));
    let config =
        RustlsConfig::from_pem(certificate.pem().into_bytes(), key.serialize_pem().into_bytes())
            .await
            .context("couldn't set up TLS with the generated certificate")?;
    Ok(Tls { config, fingerprint: Some(fingerprint) })
}

fn names(listen: SocketAddr) -> Vec<String> {
    let mut names = vec!["localhost".to_owned(), "127.0.0.1".to_owned(), "::1".to_owned()];
    if !listen.ip().is_unspecified() && !listen.ip().is_loopback() {
        names.push(listen.ip().to_string());
    }
    names
}

/// Bytes as browsers show a certificate's fingerprint: `3F:A1:…`.
fn colon_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(":")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_the_address_browsers_will_use() {
        let named = |listen: &str| names(listen.parse().expect("an address"));
        assert!(named("10.0.0.5:8765").contains(&"10.0.0.5".to_owned()));
        assert!(!named("0.0.0.0:8765").contains(&"0.0.0.0".to_owned()));
        assert_eq!(named("127.0.0.1:8765"), ["localhost", "127.0.0.1", "::1"]);
    }

    #[tokio::test]
    async fn makes_a_certificate_rustls_accepts() {
        let tls = generate("10.0.0.5:8765".parse().expect("an address")).await.expect("generating");
        assert!(tls.fingerprint.is_some());
    }
}
