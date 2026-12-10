use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use axum::{
    Form, Router,
    extract::{Query, Request, State},
    http::{HeaderMap, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{IntoResponse, Redirect, Response},
    routing::get,
};
use rusqlite::Connection;
use serde::Deserialize;

pub struct AppState {
    pub token: String,
    /// Extra hostname allowed in the Host header, e.g. the EC2 domain behind TLS.
    pub public_host: Option<String>,
    // ponytail: one connection behind a mutex; add a pool only if lock contention is ever measured.
    pub db: Mutex<Connection>,
}

impl AppState {
    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

type Shared = Arc<AppState>;

const COOKIE: &str = "spots_token";

pub fn router(state: Shared) -> Router {
    let api = Router::new()
        .route("/session", get(|| async { StatusCode::NO_CONTENT }))
        .route_layer(middleware::from_fn_with_state(state.clone(), require_auth))
        .fallback(|| async { StatusCode::NOT_FOUND });

    Router::new()
        .nest("/api", api)
        .route("/auth", get(auth_link).post(auth_form))
        .route("/healthz", get(healthz))
        .fallback(board)
        .layer(middleware::from_fn_with_state(state.clone(), check_host))
        .with_state(state)
}

/// Blocks DNS rebinding: a page on evil.com resolving to 127.0.0.1 still sends `Host: evil.com`.
async fn check_host(State(s): State<Shared>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    if host_allowed(host, s.public_host.as_deref()) {
        next.run(req).await
    } else {
        (StatusCode::MISDIRECTED_REQUEST, "unknown host").into_response()
    }
}

fn host_allowed(host: &str, public_host: Option<&str>) -> bool {
    let name = match host.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or(""),
        None => host.split(':').next().unwrap_or(""),
    }
    .to_ascii_lowercase();
    matches!(name.as_str(), "localhost" | "127.0.0.1" | "::1")
        || public_host.is_some_and(|p| name.eq_ignore_ascii_case(p))
}

async fn require_auth(State(s): State<Shared>, req: Request, next: Next) -> Response {
    if presented_token(req.headers()).is_some_and(|t| same(t, &s.token)) {
        next.run(req).await
    } else {
        StatusCode::UNAUTHORIZED.into_response()
    }
}

/// Bearer header for the CLI and agents; cookie for the board.
fn presented_token(headers: &HeaderMap) -> Option<&str> {
    let bearer = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    bearer.or_else(|| {
        headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
    })
}

/// Constant-time comparison, so response timing doesn't leak the token.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

#[derive(Deserialize)]
struct TokenParam {
    token: String,
}

/// `spots open` lands here with the token in the query string.
async fn auth_link(State(s): State<Shared>, Query(p): Query<TokenParam>) -> Response {
    sign_in(&s, &p.token)
}

/// The board's sign-in form posts here.
async fn auth_form(State(s): State<Shared>, Form(p): Form<TokenParam>) -> Response {
    sign_in(&s, &p.token)
}

fn sign_in(s: &AppState, token: &str) -> Response {
    if !same(token, &s.token) {
        return Redirect::to("/?auth=failed").into_response();
    }
    // No `Secure`: Safari drops Secure cookies on http://localhost. Remote setups must sit behind TLS.
    let cookie = format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000");
    ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response()
}

async fn healthz(State(s): State<Shared>) -> Response {
    match s.db().query_row("select 1", [], |_| Ok(())) {
        Ok(()) => "ok".into_response(),
        Err(e) => (StatusCode::SERVICE_UNAVAILABLE, e.to_string()).into_response(),
    }
}

/// Built by `npm --prefix web run build`. Debug builds read it from disk; release builds embed it.
#[derive(rust_embed::RustEmbed)]
#[folder = "web/dist/"]
#[allow_missing = true]
struct Board;

/// Static board files, with index.html for any other page path (client-side routes).
async fn board(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    if let Some(file) = Board::get(path) {
        let mime = file.metadata.mimetype().to_owned();
        return ([(header::CONTENT_TYPE, mime)], file.data).into_response();
    }
    if path.contains('.') {
        return StatusCode::NOT_FOUND.into_response();
    }
    match Board::get("index.html") {
        Some(file) => (
            [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
            file.data,
        )
            .into_response(),
        None => (
            StatusCode::NOT_FOUND,
            "board not built: run `just build-web`",
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_check() {
        for ok in ["localhost:7777", "127.0.0.1", "[::1]:7777", "LOCALHOST"] {
            assert!(host_allowed(ok, None), "{ok} should pass");
        }
        assert!(!host_allowed("evil.com", None));
        assert!(!host_allowed("localhost.evil.com", None));
        assert!(!host_allowed("", None));
        assert!(host_allowed(
            "spots.example.com:443",
            Some("spots.example.com")
        ));
        assert!(!host_allowed(
            "other.example.com",
            Some("spots.example.com")
        ));
    }

    #[test]
    fn token_from_bearer_or_cookie() {
        let mut h = HeaderMap::new();
        assert_eq!(presented_token(&h), None);
        h.insert(header::COOKIE, "a=1; spots_token=abc; b=2".parse().unwrap());
        assert_eq!(presented_token(&h), Some("abc"));
        h.insert(header::AUTHORIZATION, "Bearer xyz".parse().unwrap());
        assert_eq!(presented_token(&h), Some("xyz"));

        let mut lookalike = HeaderMap::new();
        lookalike.insert(header::COOKIE, "spots_token_old=abc".parse().unwrap());
        assert_eq!(presented_token(&lookalike), None);
    }

    #[test]
    fn same_is_exact() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd"));
        assert!(!same("abc", "abcd"));
    }
}
