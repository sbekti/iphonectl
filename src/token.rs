//! The access token: the one secret that lets MCP clients in, and that signs browsers in to the viewer.
//!
//! It lives in a file only the user can read. A new token is written to a temporary file and renamed into
//! place, so a reader never sees half of one. The server checks the file's modification time on each request,
//! so a new token takes effect without a restart.

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, ensure};
use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;

/// How long a one-time viewer link works.
pub const LINK_LIFETIME: Duration = Duration::from_secs(120);

pub fn path() -> Result<PathBuf> {
    Ok(dirs::config_dir()
        .context("couldn't find a config folder for this user")?
        .join("iphonectl/token"))
}

/// Reads the token, creating one the first time.
pub fn load_or_create(path: &Path) -> Result<String> {
    match std::fs::read_to_string(path) {
        Ok(token) => checked(path, token.trim()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => replace(path),
        Err(e) => Err(e).with_context(|| format!("couldn't read {}", path.display())),
    }
}

fn read(path: &Path) -> Result<String> {
    let token = std::fs::read_to_string(path)
        .with_context(|| format!("couldn't read {}", path.display()))?;
    checked(path, token.trim())
}

/// Writes a new random token, replacing any old one, and returns it.
pub fn replace(path: &Path) -> Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).context("couldn't generate a token")?;
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();

    let dir = path.parent().context("the token's path has no folder")?;
    std::fs::create_dir_all(dir).with_context(|| format!("couldn't create {}", dir.display()))?;
    let temporary = dir.join(format!(".token.{}", std::process::id()));
    let write = || -> std::io::Result<()> {
        let mut file = private_file(&temporary)?;
        writeln!(file, "{token}")?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    };
    if let Err(e) = write() {
        let _ = std::fs::remove_file(&temporary);
        return Err(e).with_context(|| format!("couldn't write {}", path.display()));
    }
    Ok(token)
}

fn private_file(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path)
}

fn checked(path: &Path, token: &str) -> Result<String> {
    // An empty token would let in any request that sends an empty one.
    ensure!(
        !token.is_empty(),
        "{} is empty. Run `iphonectl token --new` to make a new token.",
        path.display()
    );
    Ok(token.to_owned())
}

/// The server's view of the token, read again whenever the file changes.
pub struct Token {
    path: PathBuf,
    cached: Mutex<(Option<SystemTime>, String)>,
}

impl Token {
    pub fn open(path: PathBuf) -> Result<Self> {
        let token = load_or_create(&path)?;
        let modified = modified(&path);
        Ok(Self { path, cached: Mutex::new((modified, token)) })
    }

    pub fn current(&self) -> String {
        let mut cached = self.cached.lock().expect("no token code panics while holding the lock");
        let modified = modified(&self.path);
        if modified != cached.0 {
            // Noted whatever happens next, so a problem with the file is reported once, not on every request.
            cached.0 = modified;
            // Only read here, never create: a missing or broken file is a reason to keep the last good token,
            // not to lock every client out with a new one.
            match read(&self.path) {
                Ok(token) if token != cached.1 => {
                    tracing::info!("the access token changed; using the new one");
                    cached.1 = token;
                }
                Ok(_) => {}
                Err(e) => tracing::warn!("{e:#}; still using the previous token"),
            }
        }
        cached.1.clone()
    }

    pub fn accepts(&self, given: &str) -> bool {
        same(given.as_bytes(), self.current().as_bytes())
    }
}

fn modified(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Compares in time that doesn't depend on where the inputs differ, so a token can't be guessed byte by byte
/// from response times.
pub fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |diff, (x, y)| diff | (x ^ y)) == 0
}

/// A code for a one-time viewer link: when it expires, and a signature over that made with the token. Anyone
/// who can read the token can make one, without asking the server.
pub fn link_code(token: &str, now: SystemTime) -> String {
    let expires = seconds(now + LINK_LIFETIME);
    format!("{expires}.{}", hex(&signature(token, expires)))
}

/// When a link code expires, if it was signed with this token and hasn't expired yet.
pub fn check_link_code(token: &str, code: &str, now: SystemTime) -> Option<u64> {
    let (expires, signed) = code.split_once('.')?;
    let expires: u64 = expires.parse().ok()?;
    let signed = unhex(signed)?;
    // Only the exact form `link_code` writes. Otherwise the same code could be written another way, with a
    // leading zero or uppercase hex, and get past the check that a code is used only once.
    if code != format!("{expires}.{}", hex(&signed)) {
        return None;
    }
    let mut mac = keyed(token);
    mac.update(&message(expires));
    mac.verify_slice(&signed).ok()?;
    (expires > seconds(now)).then_some(expires)
}

fn signature(token: &str, expires: u64) -> Vec<u8> {
    let mut mac = keyed(token);
    mac.update(&message(expires));
    mac.finalize().into_bytes().to_vec()
}

fn keyed(token: &str) -> Hmac<Sha256> {
    Hmac::new_from_slice(token.as_bytes()).expect("HMAC takes keys of any length")
}

/// What a link code signs. The prefix keeps a signature made for links from passing for anything else.
fn message(expires: u64) -> Vec<u8> {
    format!("iphonectl viewer link {expires}").into_bytes()
}

fn seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(text.get(i..i + 2)?, 16).ok()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temporary_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("iphonectl-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn creates_a_token_once_and_replaces_it_on_request() {
        let dir = temporary_dir("token");
        let path = dir.join("token");
        let first = load_or_create(&path).expect("creating the token");
        assert_eq!(first.len(), 64);
        assert_eq!(load_or_create(&path).expect("reading it back"), first);
        let second = replace(&path).expect("replacing it");
        assert_ne!(second, first);
        assert_eq!(load_or_create(&path).expect("reading the new one"), second);
        std::fs::remove_dir_all(dir).expect("cleaning up");
    }

    #[test]
    fn refuses_an_empty_token_file() {
        let dir = temporary_dir("empty");
        std::fs::create_dir_all(&dir).expect("creating the folder");
        let path = dir.join("token");
        std::fs::write(&path, "\n").expect("writing the file");
        assert!(load_or_create(&path).is_err());
        std::fs::remove_dir_all(dir).expect("cleaning up");
    }

    #[test]
    fn link_codes_work_until_they_expire_and_only_with_their_token() {
        let now = UNIX_EPOCH + Duration::from_secs(1_000_000);
        let code = link_code("secret", now);
        assert_eq!(
            check_link_code("secret", &code, now),
            Some(1_000_000 + LINK_LIFETIME.as_secs())
        );
        assert_eq!(check_link_code("other", &code, now), None);
        assert_eq!(check_link_code("secret", &code, now + LINK_LIFETIME), None);
        let tampered = code.replacen("1000120", "9999999", 1);
        assert_eq!(check_link_code("secret", &tampered, now), None);
        assert_eq!(check_link_code("secret", &format!("0{code}"), now), None, "a leading zero");
        assert_eq!(check_link_code("secret", &code.to_uppercase(), now), None, "uppercase hex");
        assert_eq!(check_link_code("secret", "nonsense", now), None);
    }

    #[test]
    fn compares_tokens() {
        assert!(same(b"secret", b"secret"));
        assert!(!same(b"secret", b"secreT"));
        assert!(!same(b"secret", b"secret2"));
    }
}
