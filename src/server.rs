use std::{
    convert::Infallible,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use axum::{
    Form, Json, Router,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, Method, StatusCode, Uri, header},
    middleware::{self, Next},
    response::{
        IntoResponse, Redirect, Response,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, patch, post, put},
};
use futures_util::Stream;
use rusqlite::Connection;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::{self, error::RecvError};

use crate::{
    db::{self, Detail, Filter, NewIssue, Patch},
    orca,
};

pub struct AppState {
    pub token: String,
    /// Extra hostname allowed in the Host header, e.g. the EC2 domain behind TLS.
    pub public_host: Option<String>,
    // ponytail: one connection behind a mutex; add a pool only if lock contention is ever measured.
    pub db: Mutex<Connection>,
    /// Fan-out to every open `/api/events` stream.
    pub events: broadcast::Sender<Signal>,
    /// Set once the daemon is stopping, for event streams that subscribe after the Shutdown signal.
    pub stopping: AtomicBool,
    pub orca: Mutex<OrcaLive>,
}

/// The Orca bridge as the daemon last heard from it. Kept in memory: the bridge re-reports every poll.
#[derive(Default)]
pub struct OrcaLive {
    seen: Option<Instant>,
    /// Why the bridge couldn't read Orca, if it couldn't.
    error: Option<String>,
    agents: Vec<orca::Agent>,
    /// The last thing Orca refused, e.g. a worktree it couldn't create.
    failure: Option<(Instant, String)>,
    /// Starts and activations waiting for the bridge's next round.
    queue: Vec<(Instant, orca::Action)>,
    /// Bumped whenever a sync or report changes Orca's side of the database. A look at Orca that
    /// began before the bump is stale: applying it could undo a newer start or status change.
    generation: u64,
}

const BRIDGE_GONE: Duration = Duration::from_secs(30);
const QUEUE_TTL: Duration = Duration::from_secs(60);
const FAILURE_TTL: Duration = Duration::from_secs(300);

impl OrcaLive {
    fn connected(&self) -> Result<(), String> {
        match (self.seen, &self.error) {
            (Some(t), None) if t.elapsed() < BRIDGE_GONE => Ok(()),
            (Some(t), Some(e)) if t.elapsed() < BRIDGE_GONE => Err(format!("Orca isn't available: {e}")),
            _ => Err("no Orca bridge is connected; run `spots serve` where Orca runs, or `spots bridge` there".into()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum Signal {
    /// Something was written; boards refetch.
    Changed,
    /// The daemon is stopping; streams end so graceful shutdown can finish.
    Shutdown,
}

impl AppState {
    /// Ends every event stream, including ones opening right now, so graceful shutdown can finish.
    pub fn shut_down(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        let _ = self.events.send(Signal::Shutdown);
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.db.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Never taken while holding `db()` in reverse order: always `orca()` first, or one at a time.
    fn orca(&self) -> MutexGuard<'_, OrcaLive> {
        self.orca.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

type Shared = Arc<AppState>;

const COOKIE: &str = "spots_token";

pub fn router(state: Shared) -> Router {
    let api = Router::new()
        .route("/session", get(|| async { StatusCode::NO_CONTENT }))
        .route("/projects", get(list_projects).post(create_project))
        .route("/projects/{key}", patch(update_project))
        .route("/issues", get(list_issues).post(create_issue))
        .route(
            "/issues/{id}",
            get(show_issue).patch(update_issue).delete(delete_issue),
        )
        .route(
            "/issues/{id}/blocked-by/{other}",
            put(block).delete(unblock),
        )
        .route("/next", get(peek_next).post(claim_next))
        .route("/labels", get(list_labels))
        .route("/views", get(list_views))
        .route("/views/{name}", put(save_view).delete(delete_view))
        .route("/events", get(events))
        .route("/orca", get(orca_state))
        .route("/orca/sync", post(orca_sync))
        .route("/orca/report", post(orca_report))
        .route("/issues/{id}/start", post(start_issue))
        .route("/worktrees/{key}", get(worktree_issue))
        .route("/worktrees/{key}/activate", post(activate_worktree))
        .route_layer(middleware::from_fn_with_state(
            state.clone(),
            notify_on_write,
        ))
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

// ---------------------------------------------------------------- API
// Handlers take the lock and never await while holding it, so each call is atomic.

impl IntoResponse for db::Error {
    fn into_response(self) -> Response {
        let status = match self {
            db::Error::NotFound(_) => StatusCode::NOT_FOUND,
            db::Error::Invalid(_) => StatusCode::BAD_REQUEST,
            db::Error::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
            db::Error::Db(_) => StatusCode::INTERNAL_SERVER_ERROR,
        };
        (status, Json(json!({ "error": self.to_string() }))).into_response()
    }
}

// ponytail: one coarse "changed" signal and boards refetch everything; send per-issue events if lists get big.
/// A write that changed data tells open boards (and the Orca bridge) to refetch. Writes that changed
/// nothing stay quiet, which keeps the bridge's polls from waking itself.
async fn notify_on_write(State(s): State<Shared>, req: Request, next: Next) -> Response {
    let write = !matches!(*req.method(), Method::GET | Method::HEAD);
    let before = s.db().total_changes();
    let res = next.run(req).await;
    if write && res.status().is_success() && s.db().total_changes() != before {
        let _ = s.events.send(Signal::Changed); // no listeners is fine
    }
    res
}

/// Server-sent events: `changed` after every write, until the daemon stops.
async fn events(State(s): State<Shared>) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = s.events.subscribe();
    // Checked after subscribing, so a shutdown can't slip in between and leave this stream open.
    let rx = (!s.stopping.load(Ordering::SeqCst)).then_some(rx);
    let stream = futures_util::stream::unfold(rx, |rx| async move {
        let mut rx = rx?;
        match rx.recv().await {
            // A lagging listener missed some signals; one refetch covers them all.
            Ok(Signal::Changed) | Err(RecvError::Lagged(_)) => {
                Some((Ok(Event::default().data("changed")), Some(rx)))
            }
            Ok(Signal::Shutdown) | Err(RecvError::Closed) => None,
        }
    });
    Sse::new(stream).keep_alive(KeepAlive::default())
}

type ApiResult<T> = Result<Json<T>, db::Error>;
type Created<T> = Result<(StatusCode, Json<T>), db::Error>;

async fn list_projects(State(s): State<Shared>) -> ApiResult<Value> {
    Ok(Json(json!({ "projects": db::projects(&s.db())? })))
}

#[derive(Deserialize)]
struct NewProject {
    name: String,
    key: String,
}

async fn create_project(
    State(s): State<Shared>,
    Json(p): Json<NewProject>,
) -> Created<db::Project> {
    Ok((
        StatusCode::CREATED,
        Json(db::create_project(&s.db(), &p.name, &p.key)?),
    ))
}

#[derive(Deserialize)]
struct ProjectPatch {
    name: Option<String>,
    key: Option<String>,
}

async fn update_project(
    State(s): State<Shared>,
    Path(key): Path<String>,
    Json(p): Json<ProjectPatch>,
) -> ApiResult<db::Project> {
    Ok(Json(db::update_project(
        &s.db(),
        &key,
        p.key.as_deref(),
        p.name.as_deref(),
    )?))
}

#[derive(Deserialize)]
struct ListOrder {
    /// `board`: manual order (by position) instead of status, priority, position.
    order: Option<String>,
}

async fn list_issues(
    State(s): State<Shared>,
    Query(f): Query<Filter>,
    Query(o): Query<ListOrder>,
) -> ApiResult<Value> {
    let db = s.db();
    let f = db::with_view(&db, f)?;
    let issues = match o.order.as_deref() {
        Some("board") => db::board_issues(&db, &f)?,
        _ => db::list_issues(&db, &f)?,
    };
    Ok(Json(json!({ "issues": issues })))
}

async fn create_issue(State(s): State<Shared>, Json(n): Json<NewIssue>) -> Created<Detail> {
    Ok((StatusCode::CREATED, Json(db::create_issue(&s.db(), n)?)))
}

async fn show_issue(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult<Detail> {
    Ok(Json(db::show_issue(&s.db(), &id)?))
}

async fn update_issue(
    State(s): State<Shared>,
    Path(id): Path<String>,
    Json(p): Json<Patch>,
) -> ApiResult<Detail> {
    Ok(Json(db::update_issue(&s.db(), &id, p)?))
}

async fn delete_issue(State(s): State<Shared>, Path(id): Path<String>) -> ApiResult<Value> {
    db::delete_issue(&s.db(), &id)?;
    Ok(Json(json!({ "deleted": id.to_ascii_uppercase() })))
}

async fn block(
    State(s): State<Shared>,
    Path((id, by)): Path<(String, String)>,
) -> ApiResult<Detail> {
    Ok(Json(db::block(&s.db(), &id, &by)?))
}

async fn unblock(
    State(s): State<Shared>,
    Path((id, by)): Path<(String, String)>,
) -> ApiResult<Detail> {
    Ok(Json(db::unblock(&s.db(), &id, &by)?))
}

async fn peek_next(State(s): State<Shared>, Query(f): Query<Filter>) -> ApiResult<Value> {
    let db = s.db();
    let f = db::with_view(&db, f)?;
    Ok(Json(json!({ "issue": db::next(&db, &f, None)? })))
}

#[derive(Deserialize)]
struct Claim {
    actor: String,
}

/// Picks and starts the next issue in one step, so two agents never get the same one.
async fn claim_next(
    State(s): State<Shared>,
    Query(f): Query<Filter>,
    Json(c): Json<Claim>,
) -> ApiResult<Value> {
    let actor = c.actor.trim();
    if actor.is_empty() || actor == "none" {
        return Err(db::Error::Invalid("claiming needs an actor name".into()));
    }
    let db = s.db();
    let f = db::with_view(&db, f)?;
    Ok(Json(json!({ "issue": db::next(&db, &f, Some(actor))? })))
}

async fn list_labels(State(s): State<Shared>) -> ApiResult<Value> {
    Ok(Json(json!({ "labels": db::labels(&s.db())? })))
}

async fn list_views(State(s): State<Shared>) -> ApiResult<Value> {
    Ok(Json(json!({ "views": db::views(&s.db())? })))
}

async fn save_view(
    State(s): State<Shared>,
    Path(name): Path<String>,
    Json(f): Json<Filter>,
) -> ApiResult<db::View> {
    Ok(Json(db::save_view(&s.db(), &name, f)?))
}

async fn delete_view(State(s): State<Shared>, Path(name): Path<String>) -> ApiResult<Value> {
    db::delete_view(&s.db(), &name)?;
    Ok(Json(json!({ "deleted": name })))
}

// ---------------------------------------------------------------- Orca

/// For the board and CLI: is Orca reachable, which agents can it launch, what went wrong last.
async fn orca_state(State(s): State<Shared>) -> Json<Value> {
    let live = s.orca();
    let failure = live
        .failure
        .as_ref()
        .filter(|(t, _)| t.elapsed() < FAILURE_TTL)
        .map(|f| &f.1);
    Json(json!({
        "connected": live.connected().is_ok(),
        "problem": live.connected().err(),
        "agents": live.agents,
        "failure": failure,
        "generation": live.generation,
    }))
}

/// The bridge's poll: apply what it saw, answer with what Orca needs.
async fn orca_sync(State(s): State<Shared>, Json(seen): Json<orca::Seen>) -> ApiResult<Value> {
    let mut live = s.orca();
    live.seen = Some(Instant::now());
    live.error.clone_from(&seen.error);
    if let Some(agents) = &seen.agents {
        live.agents.clone_from(agents);
    }
    if seen.error.is_some() {
        return Ok(Json(json!({ "actions": [] })));
    }
    if seen.generation != live.generation {
        return Ok(Json(json!({ "stale": true })));
    }
    let mut actions = {
        let db = s.db();
        let before = db.total_changes();
        let actions = orca::sync(&db, &seen)?;
        if db.total_changes() != before {
            live.generation += 1;
        }
        actions
    };
    live.queue.retain(|(t, _)| t.elapsed() < QUEUE_TTL);
    actions.extend(live.queue.drain(..).map(|(_, a)| a));
    Ok(Json(json!({ "actions": actions })))
}

async fn orca_report(
    State(s): State<Shared>,
    Json(done): Json<orca::Done>,
) -> Result<StatusCode, db::Error> {
    let mut live = s.orca();
    {
        let db = s.db();
        let before = db.total_changes();
        orca::report(&db, &done)?;
        if db.total_changes() != before {
            live.generation += 1;
        }
    }
    if let Some(e) = done.errors.last() {
        let new = live.failure.as_ref().is_none_or(|(_, f)| f != e);
        live.failure = Some((Instant::now(), e.clone()));
        // Boards show a new failure at once. A repeat (a push Orca keeps refusing) stays quiet,
        // or the bridge would wake itself in a loop.
        if new {
            let _ = s.events.send(Signal::Changed);
        }
    }
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize, Default)]
struct StartRequest {
    agent: Option<String>,
}

/// Queues worktrees for the bridge to create; the board and `spots start` watch the issue for them.
async fn start_issue(
    State(s): State<Shared>,
    Path(id): Path<String>,
    body: Option<Json<StartRequest>>,
) -> Result<(StatusCode, Json<Value>), db::Error> {
    let default_agent = {
        let live = s.orca();
        live.connected().map_err(db::Error::Unavailable)?;
        live.agents.iter().find(|a| a.default).map(|a| a.id.clone())
    };
    let agent = body
        .and_then(|b| b.0.agent)
        .filter(|a| !a.trim().is_empty())
        .or(default_agent);
    let actions = orca::start(&s.db(), &id, agent)?;
    let id = id.trim().to_ascii_uppercase();
    {
        let mut live = s.orca();
        live.queue
            .retain(|(_, a)| !matches!(a, orca::Action::Start { issue, .. } if *issue == id));
        live.queue
            .extend(actions.into_iter().map(|a| (Instant::now(), a)));
        if live
            .failure
            .as_ref()
            .is_some_and(|(_, f)| f.starts_with(&format!("{id}:")))
        {
            live.failure = None;
        }
    }
    let _ = s.events.send(Signal::Changed); // wake the bridge now rather than at its next poll
    Ok((StatusCode::ACCEPTED, Json(json!({ "queued": id }))))
}

/// For `spots current`: the issue an Orca worktree is working on.
async fn worktree_issue(State(s): State<Shared>, Path(key): Path<String>) -> ApiResult<Detail> {
    Ok(Json(orca::issue_for(&s.db(), &key)?))
}

async fn activate_worktree(
    State(s): State<Shared>,
    Path(key): Path<String>,
) -> Result<(StatusCode, Json<Value>), db::Error> {
    orca::issue_for(&s.db(), &key)?;
    {
        let mut live = s.orca();
        live.connected().map_err(db::Error::Unavailable)?;
        live.queue.push((
            Instant::now(),
            orca::Action::Activate {
                worktree: key.clone(),
            },
        ));
    }
    let _ = s.events.send(Signal::Changed);
    Ok((StatusCode::ACCEPTED, Json(json!({ "queued": key }))))
}

// ---------------------------------------------------------------- auth and board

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
async fn auth_link(
    State(s): State<Shared>,
    headers: HeaderMap,
    Query(p): Query<TokenParam>,
) -> Response {
    sign_in(&s, &headers, &p.token)
}

/// The board's sign-in form posts here.
async fn auth_form(
    State(s): State<Shared>,
    headers: HeaderMap,
    Form(p): Form<TokenParam>,
) -> Response {
    sign_in(&s, &headers, &p.token)
}

fn sign_in(s: &AppState, headers: &HeaderMap, token: &str) -> Response {
    if !same(token, &s.token) {
        return Redirect::to("/?auth=failed").into_response();
    }
    // Behind a TLS proxy (Caddy sets this header) the cookie is never sent over plain http.
    // A forged header could only make the cookie stricter, so it needn't be trusted.
    let https = headers
        .get("x-forwarded-proto")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"https"));
    let cookie = session_cookie(token, https);
    ([(header::SET_COOKIE, cookie)], Redirect::to("/")).into_response()
}

/// `Secure` only over https: Safari drops Secure cookies on http://localhost.
fn session_cookie(token: &str, https: bool) -> String {
    let secure = if https { "; Secure" } else { "" };
    format!("{COOKIE}={token}; HttpOnly; SameSite=Strict; Path=/; Max-Age=31536000{secure}")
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

/// Issue descriptions are written by agents, so the board treats them as untrusted:
/// DOMPurify cleans the markdown, and this policy stops anything that slips through
/// from loading scripts or calling out.
const CSP: &str = "default-src 'self'; img-src 'self' data: https:; \
                   frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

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
            [
                (header::CONTENT_TYPE, "text/html; charset=utf-8"),
                (header::CONTENT_SECURITY_POLICY, CSP),
            ],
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
    }

    #[test]
    fn the_session_cookie_is_secure_behind_tls() {
        assert!(session_cookie("t", true).ends_with("; Secure"));
        assert!(!session_cookie("t", false).contains("Secure"));
        assert!(session_cookie("t", false).contains("HttpOnly; SameSite=Strict"));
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
