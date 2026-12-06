//! Browser sessions for the viewer.
//!
//! The access token is for programs, which send it in a header. A browser signs in once, with a one-time
//! link or by pasting the token, and gets a random session ID in a cookie instead. The token itself never sits
//! in a cookie or the address bar. Sessions live in memory and belong to the token they were made with, so
//! restarting the server or replacing the token ends them all.

use std::{
    collections::HashMap,
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use sha2::{Digest, Sha256};

/// The longest a session lasts, even in a browser that stays open.
const LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);

pub const COOKIE: &str = "iphonectl_session";

#[derive(Default)]
pub struct Sessions {
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    sessions: HashMap<String, Session>,
    /// One-time link codes already used, with when each expires. They're kept until then so a code can't be
    /// used twice.
    used_codes: HashMap<String, u64>,
}

struct Session {
    ends: Instant,
    /// A hash of the token the session was made with. Replacing the token ends the session.
    token: [u8; 32],
}

impl Sessions {
    pub fn start(&self, token: &str) -> anyhow::Result<String> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes)?;
        let id: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        let mut state = self.lock();
        let now = Instant::now();
        state.sessions.retain(|_, s| s.ends > now);
        state
            .sessions
            .insert(id.clone(), Session { ends: now + LIFETIME, token: fingerprint(token) });
        Ok(id)
    }

    pub fn is_valid(&self, id: &str, token: &str) -> bool {
        let state = self.lock();
        state
            .sessions
            .get(id)
            .is_some_and(|s| s.ends > Instant::now() && s.token == fingerprint(token))
    }

    pub fn end(&self, id: &str) {
        self.lock().sessions.remove(id);
    }

    /// Marks a one-time link code as used. False if it already was.
    pub fn redeem(&self, code: &str, expires: u64) -> bool {
        let mut state = self.lock();
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        state.used_codes.retain(|_, until| *until > now);
        state.used_codes.insert(code.to_owned(), expires).is_none()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().expect("no session code panics while holding the lock")
    }
}

fn fingerprint(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// The session ID in a `Cookie` header, if there is one.
pub fn from_cookies(header: &str) -> Option<&str> {
    header.split(';').find_map(|pair| pair.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

/// A cookie scripts can't read, and that only the viewer receives. It has no expiry date, so the browser forgets
/// it when it closes. `Lax` lets a sign-in link opened from another site land signed in; the requests that act
/// on the phone check their origin as well, so other sites still can't use the session.
/// Over HTTPS the cookie is also marked `Secure`, so the browser never sends it over plain HTTP.
pub fn cookie(id: &str, secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{COOKIE}={id}; HttpOnly; SameSite=Lax; Path=/view{secure}")
}

pub fn expired_cookie(secure: bool) -> String {
    let secure = if secure { "; Secure" } else { "" };
    format!("{COOKIE}=; HttpOnly; SameSite=Lax; Path=/view; Max-Age=0{secure}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sessions_start_and_end() {
        let sessions = Sessions::default();
        let id = sessions.start("token").expect("starting a session");
        assert_eq!(id.len(), 64);
        assert!(sessions.is_valid(&id, "token"));
        assert!(!sessions.is_valid("made-up", "token"));
        sessions.end(&id);
        assert!(!sessions.is_valid(&id, "token"));
    }

    #[test]
    fn a_new_token_ends_every_session() {
        let sessions = Sessions::default();
        let id = sessions.start("old").expect("starting a session");
        assert!(!sessions.is_valid(&id, "new"));
    }

    #[test]
    fn link_codes_work_once() {
        let sessions = Sessions::default();
        assert!(sessions.redeem("code", u64::MAX));
        assert!(!sessions.redeem("code", u64::MAX));
    }

    #[test]
    fn finds_the_session_among_other_cookies() {
        assert_eq!(from_cookies("a=1; iphonectl_session=abc; b=2"), Some("abc"));
        assert_eq!(from_cookies("iphonectl_sessions=abc"), None);
        assert_eq!(from_cookies("a=1"), None);
    }
}
