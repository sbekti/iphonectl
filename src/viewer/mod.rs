//! The viewer: a page for watching the phone's screen live and controlling it with the mouse and keyboard.
//!
//! - [`sessions`]: signing a browser in once, with a one-time link or the access token
//! - [`socket`]: the WebSocket that carries frames out and input back
//!
//! Every viewer response carries headers that keep it out of frames, caches and other sites' reach, and the
//! page loads nothing but its own script and styles.

mod keyframes;
mod sessions;
mod socket;

use std::{sync::Arc, time::SystemTime};

use axum::{
    Form, Router,
    extract::{Query, Request, State},
    http::{
        HeaderMap, HeaderValue, StatusCode, Uri,
        header::{
            CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, COOKIE, HOST, LOCATION, ORIGIN,
            REFERRER_POLICY, SET_COOKIE, X_CONTENT_TYPE_OPTIONS, X_FRAME_OPTIONS,
        },
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde::Deserialize;

use crate::{
    token::{self, Token},
    worker::Worker,
};
use sessions::Sessions;

const CONTENT_POLICY: &str = "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' blob:; \
connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

#[derive(Clone)]
struct Viewer {
    secure: bool,
    phone: Worker,
    token: Arc<Token>,
    sessions: Arc<Sessions>,
}

/// `secure` says the server uses HTTPS, so the session cookie can be limited to it.
pub fn routes(phone: Worker, token: Arc<Token>, secure: bool) -> Router {
    let viewer = Viewer { phone, token, sessions: Arc::default(), secure };
    Router::new()
        .route("/view", get(page))
        .route("/view/sign-in", post(sign_in))
        .route("/view/sign-out", post(sign_out))
        .route("/view/app.js", get(|| async { script(include_str!("app.js")) }))
        .route("/view/screen.js", get(|| async { script(include_str!("screen.js")) }))
        .route("/view/video.js", get(|| async { script(include_str!("video.js")) }))
        .route("/view/input.js", get(|| async { script(include_str!("input.js")) }))
        .route("/view/touch.js", get(|| async { script(include_str!("touch.js")) }))
        .route("/view/inspector.js", get(|| async { script(include_str!("inspector.js")) }))
        .route("/view/app.css", get(|| async { asset("text/css", include_str!("app.css")) }))
        .route("/view/ws", get(socket::upgrade))
        .route("/view/session", get(session))
        .layer(middleware::from_fn(secure_headers))
        .with_state(viewer)
}

#[derive(Deserialize)]
struct TokenForm {
    token: String,
}

#[derive(Deserialize)]
struct Link {
    code: Option<String>,
}

/// The viewer for a signed-in browser, or the sign-in page. A one-time link (`?code=`, from `iphonectl view`)
/// signs in, then a redirect drops the code from the address bar.
async fn page(
    State(viewer): State<Viewer>,
    Query(link): Query<Link>,
    headers: HeaderMap,
) -> Response {
    if let Some(code) = link.code {
        let token = viewer.token.current();
        let expires = token::check_link_code(&token, &code, SystemTime::now());
        return match expires {
            Some(expires) if viewer.sessions.redeem(&code, expires) => {
                start_session(&viewer, &token)
            }
            _ => back_to_sign_in("expired-link"),
        };
    }
    if signed_in(&viewer, &headers) {
        html(include_str!("index.html"))
    } else {
        html(include_str!("sign-in.html"))
    }
}

async fn sign_in(
    State(viewer): State<Viewer>,
    uri: Uri,
    headers: HeaderMap,
    Form(form): Form<TokenForm>,
) -> Response {
    if !same_origin(&uri, &headers) {
        return refused_from_elsewhere();
    }
    if !viewer.token.accepts(form.token.trim()) {
        return back_to_sign_in("wrong-token");
    }
    start_session(&viewer, &viewer.token.current())
}

async fn sign_out(State(viewer): State<Viewer>, uri: Uri, headers: HeaderMap) -> Response {
    if !same_origin(&uri, &headers) {
        return refused_from_elsewhere();
    }
    if let Some(id) = session_id(&headers) {
        viewer.sessions.end(id);
    }
    redirect(Some(sessions::expired_cookie(viewer.secure)))
}

/// Whether this browser is signed in. The page asks when its socket is refused, to tell an ended session, which
/// needs the sign-in page, from a server that's restarting, which only needs a retry.
async fn session(State(viewer): State<Viewer>, headers: HeaderMap) -> StatusCode {
    if signed_in(&viewer, &headers) { StatusCode::NO_CONTENT } else { StatusCode::UNAUTHORIZED }
}

pub(super) fn refused_from_elsewhere() -> Response {
    let message = "This request didn't come from the viewer's own page, so it was refused. If a proxy sits in \
                   front of the server, make it pass the original Host header.";
    (StatusCode::FORBIDDEN, message).into_response()
}

fn start_session(viewer: &Viewer, token: &str) -> Response {
    match viewer.sessions.start(token) {
        Ok(id) => redirect(Some(sessions::cookie(&id, viewer.secure))),
        Err(e) => (StatusCode::INTERNAL_SERVER_ERROR, format!("couldn't start a session: {e}"))
            .into_response(),
    }
}

fn redirect(cookie: Option<String>) -> Response {
    let mut response = (StatusCode::SEE_OTHER, [(LOCATION, "/view")]).into_response();
    if let Some(cookie) = cookie.and_then(|c| HeaderValue::from_str(&c).ok()) {
        response.headers_mut().insert(SET_COOKIE, cookie);
    }
    response
}

/// Back to the sign-in page, which shows the message with this ID.
fn back_to_sign_in(problem: &str) -> Response {
    (StatusCode::SEE_OTHER, [(LOCATION, format!("/view#{problem}"))]).into_response()
}

fn signed_in(viewer: &Viewer, headers: &HeaderMap) -> bool {
    session_id(headers).is_some_and(|id| viewer.sessions.is_valid(id, &viewer.token.current()))
}

fn session_id(headers: &HeaderMap) -> Option<&str> {
    headers.get(COOKIE).and_then(|v| v.to_str().ok()).and_then(sessions::from_cookies)
}

/// Whether a request came from a page this server served. Browsers always send `Origin` on form posts and
/// WebSockets, so a request from another site, or one without it, is refused. An `https` origin is a page
/// served through a proxy that adds TLS. HTTP/2 requests carry the host in the URI instead of a `Host` header.
fn same_origin(uri: &Uri, headers: &HeaderMap) -> bool {
    let origin = headers.get(ORIGIN).and_then(|v| v.to_str().ok());
    let host = headers
        .get(HOST)
        .and_then(|v| v.to_str().ok())
        .or_else(|| uri.authority().map(|a| a.as_str()));
    match (origin, host) {
        (Some(origin), Some(host)) => {
            let origin = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://"));
            origin == Some(host)
        }
        _ => false,
    }
}

fn html(body: &'static str) -> Response {
    asset("text/html; charset=utf-8", body)
}

fn script(body: &'static str) -> Response {
    asset("text/javascript", body)
}

fn asset(kind: &'static str, body: &'static str) -> Response {
    ([(CONTENT_TYPE, kind)], body).into_response()
}

async fn secure_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    for (name, value) in [
        (CONTENT_SECURITY_POLICY, CONTENT_POLICY),
        (X_FRAME_OPTIONS, "DENY"),
        (X_CONTENT_TYPE_OPTIONS, "nosniff"),
        // Not `no-referrer`: with it, browsers send `Origin: null` on form posts, which the origin check refuses.
        (REFERRER_POLICY, "same-origin"),
        (CACHE_CONTROL, "no-store"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_requests_from_its_own_pages() {
        let headers = |origin: Option<&str>| {
            let mut h = HeaderMap::new();
            h.insert(HOST, HeaderValue::from_static("127.0.0.1:8765"));
            if let Some(o) = origin {
                h.insert(ORIGIN, HeaderValue::from_str(o).expect("a valid header"));
            }
            h
        };
        let path = Uri::from_static("/view/sign-in");
        assert!(same_origin(&path, &headers(Some("http://127.0.0.1:8765"))));
        assert!(same_origin(&path, &headers(Some("https://127.0.0.1:8765"))));
        assert!(!same_origin(&path, &headers(Some("null"))));
        assert!(!same_origin(&path, &headers(Some("http://evil.example"))));
        assert!(!same_origin(&path, &headers(Some("http://127.0.0.1:8765.evil.example"))));
        assert!(!same_origin(&path, &headers(None)));
    }

    #[test]
    fn finds_the_host_of_an_http2_request_in_its_uri() {
        let uri = Uri::from_static("https://10.0.0.5:8765/view/sign-in");
        let mut headers = HeaderMap::new();
        headers.insert(ORIGIN, HeaderValue::from_static("https://10.0.0.5:8765"));
        assert!(same_origin(&uri, &headers));
        headers.insert(ORIGIN, HeaderValue::from_static("https://evil.example"));
        assert!(!same_origin(&uri, &headers));
    }
}
