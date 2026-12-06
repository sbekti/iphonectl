//! The HTTP server: MCP at `/mcp` behind the access token, and the viewer at `/view` with its own sign-in.
//!
//! Any MCP request without the token gets 401, so other people and other programs on the network can't drive
//! the phone.

use std::{net::SocketAddr, sync::Arc};

use anyhow::{Context, Result};
use axum::{
    Router,
    extract::{Request, State},
    http::{
        StatusCode,
        header::{AUTHORIZATION, WWW_AUTHENTICATE},
    },
    middleware::{self, Next},
    response::{IntoResponse, Response},
};
use rmcp::transport::streamable_http_server::{
    StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
};

use crate::{
    mcp::Tools,
    phone::Phone,
    tls::Tls,
    token::{self, Token},
    viewer,
    worker::Worker,
};

pub async fn serve(phone: Phone, listen: SocketAddr, tls: Option<Tls>) -> Result<()> {
    let token = Arc::new(Token::open(token::path()?)?);
    let phone = Worker::spawn(phone)?;

    let mut config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true);
    if !listen.ip().is_loopback() {
        // The Host check guards loopback servers against DNS rebinding. On a network address every request
        // already needs the token, and clients reach us under names we can't predict.
        config = config.disable_allowed_hosts();
    }
    let tools = Tools::new(phone.clone());
    let mcp = StreamableHttpService::new(
        move || Ok(tools.clone()),
        Arc::new(LocalSessionManager::default()),
        config,
    );
    let app = Router::new()
        .nest_service("/mcp", mcp)
        .layer(middleware::from_fn_with_state(token.clone(), require_token))
        // The viewer signs browsers in with its own sessions, so it sits outside the token check.
        .merge(viewer::routes(phone, token, tls.is_some()));

    let listener = std::net::TcpListener::bind(listen)
        .and_then(|l| l.set_nonblocking(true).map(|()| l))
        .with_context(|| format!("couldn't listen on {listen}"))?;
    let scheme = if tls.is_some() { "https" } else { "http" };
    tracing::info!(
        "serving MCP at {scheme}://{listen}/mcp and the viewer at {scheme}://{listen}/view"
    );
    let Some(tls) = tls else {
        tracing::info!("run `iphonectl view` for a link to watch the iPhone");
        let listener = tokio::net::TcpListener::from_std(listener)
            .with_context(|| format!("couldn't listen on {listen}"))?;
        return axum::serve(listener, app).await.context("the HTTP server stopped");
    };
    match &tls.fingerprint {
        Some(fingerprint) => {
            tracing::info!(
                "using a self-signed certificate made for this run, SHA-256 {fingerprint}"
            );
            tracing::info!(
                "browsers will warn about it; for a lasting one, pass --tls-cert and --tls-key"
            );
        }
        None => tracing::info!("using the certificate from --tls-cert"),
    }
    tracing::info!("run `iphonectl view --tls` for a link to watch the iPhone");
    axum_server::from_tcp_rustls(listener, tls.config)
        .with_context(|| format!("couldn't listen on {listen}"))?
        .serve(app.into_make_service())
        .await
        .context("the HTTPS server stopped")
}

async fn require_token(
    State(token): State<Arc<Token>>,
    request: Request,
    next: Next,
) -> Result<Response, Response> {
    let given = request.headers().get(AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(bearer);
    match given {
        Some(given) if token.accepts(given) => Ok(next.run(request).await),
        _ => Err(([(WWW_AUTHENTICATE, "Bearer")], StatusCode::UNAUTHORIZED).into_response()),
    }
}

/// The token from an `Authorization: Bearer <token>` header. The scheme name is case-insensitive in HTTP;
/// the token itself isn't.
fn bearer(header: &str) -> Option<&str> {
    let (scheme, token) = header.split_once(' ')?;
    scheme.eq_ignore_ascii_case("bearer").then(|| token.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_bearer_headers() {
        assert_eq!(bearer("Bearer abc"), Some("abc"));
        assert_eq!(bearer("bearer abc"), Some("abc"));
        assert_eq!(bearer("Basic abc"), None);
        assert_eq!(bearer("Bearer"), None);
    }
}
