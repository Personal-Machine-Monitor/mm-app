//! The local API on 127.0.0.1 (docs/architecture.md §8, ADR 0006). Every UI and the CLI use only
//! this. `api/openapi.yaml` is generated from the annotations here by `openapi_is_current`.

mod fleet;
pub mod remote;
mod routes;
pub mod sign;
mod static_files;

use std::collections::HashMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use axum::extract::{Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use serde::Serialize;
use tokio::sync::Notify;
#[cfg(test)]
use utoipa::OpenApi;
use utoipa::ToSchema;

use crate::config::Role;
use crate::hub::Hub;
use crate::pairing::spake::Window;
use crate::pairing::{Identity, Peers};
use crate::transport::publisher::Publisher;

pub const TOKEN_FILE: &str = "api.token";

/// Dashboard sessions by ID.
pub type Sessions = Arc<Mutex<HashMap<String, Session>>>;

pub struct Session {
    /// Held by the desktop app's window: keeps working with the browser dashboard off.
    pub app: bool,
    pub last_used: std::time::Instant,
}

/// A dashboard session ends after this long unused (it also ends when mm-core's process does).
pub const SESSION_IDLE: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
/// The desktop app's webview sends this in its User-Agent (app/src/main.rs).
pub const APP_AGENT: &str = "MachineMonitorApp/";
/// Pages send their session as `Authorization: Session <id>`, and on WebSockets (which can't
/// carry headers from a browser) as the subprotocol `mm.session.<id>` next to `mm.v1`. Not a
/// cookie: browsers send a cookie for 127.0.0.1 to every port on it, so any local program
/// listening on another port could collect it. Page storage is kept apart per port.
pub const SESSION_SCHEME: &str = "Session ";
pub const WS_PROTOCOL: &str = "mm.v1";
const WS_SESSION: &str = "mm.session.";
/// Largest signed request body; the biggest real one (a fleet file) is a few KB.
const SIGNED_BODY_MAX: usize = 4 << 20;

pub struct Api {
    pub me: Arc<Identity>,
    pub name: String,
    pub role: Role,
    pub port: u16,
    pub agent_port: u16,
    pub config_file: PathBuf,
    pub token: String,
    pub peers: Peers,
    pub window: Arc<Window>,
    pub hub: Option<Arc<Hub>>,
    pub publisher: Option<Arc<Publisher>>,
    /// History, on hosts (ADR 0016).
    pub store: Option<Arc<crate::store::Store>>,
    /// Asks the app to restart in-process (ADR 0007), after a role change.
    pub restart: Arc<Notify>,
    /// Shared with the restart loop, so a role change (an in-process restart) doesn't log the
    /// dashboard out; a real process restart still does.
    pub sessions: Sessions,
    /// One-time login codes: when they expire, and whether they were made for the desktop app.
    pub(crate) links: Mutex<HashMap<String, (std::time::Instant, bool)>>,
    /// Browsers get the dashboard (config `dashboard`); changed live by PUT /api/v1/self/dashboard.
    pub dashboard: AtomicBool,
    /// Remote access (remote.rs): its sessions, failed logins, and the password hash if one is set.
    pub remote_sessions: remote::RemoteSessions,
    pub failures: remote::Failures,
    pub remote_password: Option<String>,
    pub remote: RemoteState,
    pub data_dir: PathBuf,
    /// This machine's events; `POST /api/v1/events` adds to them.
    pub events: Arc<crate::events::Events>,
    /// Alert rules and what's firing, on hosts.
    pub alerts: Option<Arc<std::sync::Mutex<crate::alerts::Alerts>>>,
    /// Config `os_events` and `os_event_processes`, for this run (a change restarts in-process).
    pub os_events: bool,
    pub os_event_processes: Vec<String>,
    /// Config `ignore_disks`, for this run.
    pub ignore_disks: Vec<String>,
    /// Config `syslog` and `syslog_port`, for this run.
    pub syslog: bool,
    pub syslog_port: u16,
    /// Your own scripts (`[[exec]]`) and how each is doing; read-only here.
    pub exec: crate::collectors::exec::Statuses,
    /// What's wrong with a hand edit of config.toml, while the settings before it are kept.
    pub config_problem: crate::app::ConfigProblem,
    /// MACs of signed requests already used, with their times: a copy can't be replayed.
    pub(crate) seen: Mutex<HashMap<String, i64>>,
}

/// What GET /api/v1/remote reports; fixed for this run (changes restart mm-core in-process).
pub struct RemoteState {
    pub enabled: bool,
    pub port: u16,
    /// Set while remote access is running.
    pub fingerprint: Option<String>,
}

/// Binds the local API's port (a busy port is an immediate error). The process keeps it for its
/// whole life, across in-process restarts (`app::run_blocking`).
pub fn listen(port: u16) -> Result<std::net::TcpListener> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    std::net::TcpListener::bind(addr).with_context(|| format!("can't listen on {addr}"))
}

/// Hands a listener (or a `try_clone` of one) to tokio. Non-blocking must be set on this very
/// socket: on Windows a clone doesn't share the original's setting, and a blocking accept would
/// stall the whole runtime until someone connected (stops hung, hosts dropped, the API silent).
fn to_tokio(listener: std::net::TcpListener) -> Result<tokio::net::TcpListener> {
    listener.set_nonblocking(true)?;
    Ok(tokio::net::TcpListener::from_std(listener)?)
}

impl Api {
    /// Serves on `listener` (a clone of the one from `listen`) until the future is dropped;
    /// connections that arrive meanwhile wait in the port's queue for the next one.
    pub fn serve(
        self: Arc<Self>,
        listener: std::net::TcpListener,
    ) -> Result<impl Future<Output = ()>> {
        let listener = to_tokio(listener)?;
        let app = router(self.clone());
        Ok(async move {
            if let Err(e) = axum::serve(listener, app).await {
                tracing::error!("local API stopped: {e}");
            }
        })
    }
}

fn router(api: Arc<Api>) -> Router {
    Router::new()
        .route("/api/v1/session", post(routes::session))
        .route("/api/v1/session/link", post(routes::session_link))
        .route("/api/v1/self", get(routes::get_self))
        .route("/api/v1/self/role", put(routes::put_role))
        .route("/api/v1/self/dashboard", put(routes::put_dashboard))
        .route("/api/v1/self/name", put(routes::put_name))
        .route(
            "/api/v1/self/os-events",
            get(routes::get_os_events).put(routes::put_os_events),
        )
        .route("/api/v1/self/exec", get(routes::get_exec))
        .route("/api/v1/self/config", get(routes::get_config))
        .route(
            "/api/v1/self/disks",
            get(routes::get_disks).put(routes::put_disks),
        )
        .route(
            "/api/v1/self/syslog",
            get(routes::get_syslog).put(routes::put_syslog),
        )
        .route(
            "/api/v1/remote",
            get(routes::get_remote).put(routes::put_remote),
        )
        .route("/api/v1/machines", get(routes::machines))
        .route("/api/v1/machines/{id}", get(routes::machine))
        .route(
            "/api/v1/machines/{id}/history",
            get(routes::machine_history),
        )
        .route(
            "/api/v1/history",
            get(routes::get_history).put(routes::put_history),
        )
        .route("/api/v1/history/{id}", delete(routes::delete_history))
        .route(
            "/api/v1/events",
            get(routes::get_events)
                .post(routes::post_events)
                .delete(routes::delete_events),
        )
        .route("/api/v1/events/delete", post(routes::delete_picked))
        .route(
            "/api/v1/alerts",
            get(routes::get_alerts).put(routes::put_alerts),
        )
        .route("/api/v1/stream", get(routes::stream))
        .route("/api/v1/pairing", get(routes::pairing))
        .route("/api/v1/pairing/code", post(routes::pairing_code))
        .route("/api/v1/pairing/join", post(routes::pairing_join))
        .route("/api/v1/pairing/{id}", delete(routes::revoke))
        .route("/api/v1/fleet", get(fleet::export).put(fleet::apply))
        .route("/api/v1/fleet/status", post(fleet::status))
        .fallback(static_files::serve)
        .layer(middleware::from_fn_with_state(api.clone(), guard))
        .with_state(api)
}

/// Runs before every handler: Host and Origin checks for everyone, then the token or a session.
async fn guard(State(api): State<Arc<Api>>, req: Request, next: Next) -> Response {
    let allowed = [
        format!("127.0.0.1:{}", api.port),
        format!("localhost:{}", api.port),
    ];
    let headers = req.headers();
    // DNS rebinding: a page on evil.example resolving to 127.0.0.1 still sends Host: evil.example
    if !header_in(headers, header::HOST, &allowed, false) {
        return ApiError::new(StatusCode::FORBIDDEN, "wrong Host header").into_response();
    }
    // browsers always send Origin on WebSocket upgrades and cross-site requests
    let origins = allowed.map(|a| format!("http://{a}"));
    if !header_in(headers, header::ORIGIN, &origins, true) {
        return ApiError::new(StatusCode::FORBIDDEN, "cross-origin request refused")
            .into_response();
    }
    // a signed request (the CLI, the desktop app): checked, and its reply signed (ADR 0017)
    let signed = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .filter(|v| v.starts_with(sign::SCHEME))
        .map(String::from);
    if let Some(value) = signed {
        return api.signed(&value, req, next).await;
    }
    // the dashboard's own files are public; everything under /api needs a session or the token,
    // except sending an event: any program on this machine may (ADR 0009). A web page can't: it
    // needs Content-Type application/json, so a preflight, which the Origin check above refuses.
    let path = req.uri().path();
    let sending = path == "/api/v1/events" && req.method() == axum::http::Method::POST;
    if !path.starts_with("/api/") || path == "/api/v1/session" || sending || api.authorized(headers)
    {
        next.run(req).await
    } else {
        ApiError::new(StatusCode::UNAUTHORIZED, "log in again").into_response()
    }
}

/// A signed request is good once, and only near its own time: a copy of one (say, taken by a
/// program that held the port) can't be sent again.
fn first_use(
    seen: &mut HashMap<String, i64>,
    mac: &str,
    ts_ms: i64,
    now: i64,
) -> Result<(), &'static str> {
    if (now - ts_ms).abs() > sign::WINDOW_MS {
        return Err("request too old (is this computer's clock right?)");
    }
    seen.retain(|_, ts| (now - *ts).abs() <= sign::WINDOW_MS);
    match seen.insert(mac.to_string(), ts_ms) {
        Some(_) => Err("request already used"),
        None => Ok(()),
    }
}

/// A page's session ID, from its header or (WebSockets) its subprotocol.
pub fn session_id(headers: &HeaderMap) -> Option<&str> {
    let from_header = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix(SESSION_SCHEME));
    from_header.or_else(|| {
        headers
            .get_all(header::SEC_WEBSOCKET_PROTOCOL)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .find_map(|p| p.trim().strip_prefix(WS_SESSION))
    })
}

fn header_in(
    headers: &HeaderMap,
    name: header::HeaderName,
    allowed: &[String],
    absent_ok: bool,
) -> bool {
    match headers.get(name).and_then(|v| v.to_str().ok()) {
        Some(v) => allowed.iter().any(|a| a == v),
        None => absent_ok,
    }
}

impl Api {
    /// The plain token (for scripts; unlike a signed request it goes to whatever holds the
    /// port), or a dashboard session still in use.
    fn authorized(&self, headers: &HeaderMap) -> bool {
        let bearer = headers
            .get(header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.strip_prefix("Bearer "));
        if bearer.is_some_and(|t| same(t, &self.token)) {
            return true;
        }
        let Some(id) = session_id(headers) else {
            return false;
        };
        let mut sessions = self.sessions.lock().unwrap();
        let now = std::time::Instant::now();
        sessions.retain(|_, s| now - s.last_used < SESSION_IDLE);
        match sessions.get_mut(id) {
            Some(s) if s.app || self.dashboard_on() => {
                s.last_used = now;
                true
            }
            _ => false,
        }
    }

    /// Runs a signed request if it was made with the token, recently, and not seen before;
    /// signs the reply so the client knows it came from mm-core.
    async fn signed(&self, value: &str, req: Request, next: Next) -> Response {
        let refuse = |msg: &str| ApiError::new(StatusCode::UNAUTHORIZED, msg).into_response();
        let Some(s) = sign::parse(value) else {
            return refuse("malformed signature");
        };
        let (parts, body) = req.into_parts();
        let Ok(body) = axum::body::to_bytes(body, SIGNED_BODY_MAX).await else {
            return ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "request too large")
                .into_response();
        };
        let path = parts.uri.path_and_query().map_or("/", |p| p.as_str());
        if !sign::verify(&self.token, &s, parts.method.as_str(), path, &body) {
            return refuse("wrong API token");
        }
        let now = crate::collect::now_ms();
        if let Err(why) = first_use(&mut self.seen.lock().unwrap(), s.mac, s.ts_ms, now) {
            return refuse(why);
        }
        let mac = s.mac.to_string();
        let mut parts = parts;
        parts.extensions.insert(sign::SignedRequest);
        let res = next
            .run(Request::from_parts(parts, axum::body::Body::from(body)))
            .await;
        let (mut parts, body) = res.into_parts();
        // replies are JSON a few MB at most; a WebSocket upgrade's is empty
        let body = axum::body::to_bytes(body, usize::MAX)
            .await
            .unwrap_or_default();
        let proof = sign::proof(&self.token, &mac, parts.status.as_u16(), &body);
        if let Ok(v) = proof.parse() {
            parts.headers.insert(sign::PROOF, v);
        }
        Response::from_parts(parts, axum::body::Body::from(body))
    }

    pub fn dashboard_on(&self) -> bool {
        self.dashboard.load(Ordering::Relaxed)
    }
}

/// ponytail: a User-Agent check only decides who is *offered* the pages (they hold no data);
/// what protects the data is that sessions come from the token, and app sessions are marked.
pub fn from_app(headers: &HeaderMap) -> bool {
    headers
        .get(header::USER_AGENT)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ua| ua.contains(APP_AGENT))
}

pub const LINK_TTL: std::time::Duration = std::time::Duration::from_secs(60);

impl Api {
    fn new_link(&self, app: bool) -> String {
        let code = random_hex(16);
        let mut links = self.links.lock().unwrap();
        let now = std::time::Instant::now();
        links.retain(|_, (until, _)| *until > now);
        links.insert(code.clone(), (now + LINK_TTL, app));
        code
    }

    /// Once per unexpired code: whether it was made for the desktop app.
    fn use_link(&self, code: &str) -> Option<bool> {
        self.links
            .lock()
            .unwrap()
            .remove(code)
            .filter(|(until, _)| *until > std::time::Instant::now())
            .map(|(_, app)| app)
    }
}

/// Constant-time comparison, so the token can't be guessed byte by byte from timings.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0, |acc, (x, y)| acc | (x ^ y))
            == 0
}

pub fn random_hex(bytes: usize) -> String {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut b = vec![0u8; bytes];
    SystemRandom::new().fill(&mut b).expect("system RNG");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// The token the CLI and desktop UI present; created on first run, readable by the service
/// account only (on Linux and Windows the CLI therefore needs sudo/Administrator until phase 3).
pub fn load_or_create_token(data_dir: &Path) -> Result<String> {
    let path = data_dir.join(TOKEN_FILE);
    if let Ok(t) = std::fs::read_to_string(&path) {
        let t = t.trim().to_string();
        if t.len() >= 32 {
            share_with_group(&path)?;
            return Ok(t);
        }
    }
    let token = random_hex(32);
    crate::pairing::write_private(&path, token.as_bytes())?;
    share_with_group(&path)?;
    Ok(token)
}

/// Linux: members of the service's group (the people who installed it) can read the token, so
/// their commands and the app need no sudo (ADR 0013). Reapplied at every start, which also
/// fixes tokens written owner-only by earlier versions.
#[cfg(target_os = "linux")]
fn share_with_group(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o640))?;
    // and nobody outside the group gets into the data folder at all: history and events are
    // what the API guards with the token, so the files mustn't be readable around it
    if let Some(dir) = path.parent() {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o750))?;
    }
    Ok(())
}

/// macOS: the service runs as the user already. Windows: `install` grants the installing user.
#[cfg(not(target_os = "linux"))]
fn share_with_group(_: &Path) -> Result<()> {
    Ok(())
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ApiError {
    pub error: String,
    #[serde(skip)]
    status: StatusCode,
}

impl ApiError {
    pub fn new(status: StatusCode, msg: impl Into<String>) -> Self {
        Self {
            error: msg.into(),
            status,
        }
    }

    pub fn not_found(msg: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, msg)
    }

    pub fn bad_request(e: impl std::fmt::Display) -> Self {
        Self::new(StatusCode::BAD_REQUEST, e.to_string())
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self)).into_response()
    }
}

/// Only the test below uses this: it writes and checks `api/openapi.yaml`.
#[cfg(test)]
#[derive(OpenApi)]
#[openapi(
    info(
        title = "machine-monitor local API",
        // the API's version (the /api/v1 in its paths), not the build's: a version bump leaves
        // this file alone
        version = "1",
        description = "Served by mm-core on 127.0.0.1. Authenticate with a signed request (`Authorization: MM-HMAC …`, see core/src/api/sign.rs), `Authorization: Bearer <api.token>`, or `Authorization: Session <id>` from POST /api/v1/session."
    ),
    paths(
        routes::session,
        routes::session_link,
        routes::get_self,
        routes::put_role,
        routes::put_dashboard,
        routes::put_name,
        routes::get_os_events,
        routes::put_os_events,
        routes::get_syslog,
        routes::get_exec,
        routes::get_config,
        routes::get_disks,
        routes::put_disks,
        routes::put_syslog,
        routes::get_remote,
        routes::put_remote,
        routes::machines,
        routes::machine,
        routes::machine_history,
        routes::get_history,
        routes::put_history,
        routes::delete_history,
        routes::get_events,
        routes::post_events,
        routes::delete_events,
        routes::delete_picked,
        routes::get_alerts,
        routes::put_alerts,
        routes::stream,
        routes::pairing,
        routes::pairing_code,
        routes::pairing_join,
        routes::revoke,
        fleet::export,
        fleet::status,
        fleet::apply
    )
)]
pub struct ApiDoc;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    /// Keeps `api/openapi.yaml` in step with the code. Regenerate with
    /// `MM_UPDATE_OPENAPI=1 cargo test openapi`.
    /// What Windows does to a clone, done by hand: it must still never block the runtime.
    #[test]
    fn a_blocking_clone_never_blocks_the_runtime() {
        let original = listen(0).unwrap();
        let clone = original.try_clone().unwrap();
        clone.set_nonblocking(false).unwrap();
        let (done, waited) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async {
                let l = to_tokio(clone).unwrap();
                let idle =
                    tokio::time::timeout(std::time::Duration::from_millis(100), l.accept()).await;
                assert!(
                    idle.is_err(),
                    "nobody connected, so accept should still be waiting"
                );
            });
            done.send(()).unwrap();
        });
        waited
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("accept blocked the runtime's only thread");
    }

    #[test]
    fn openapi_is_current() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../api/openapi.yaml");
        let yaml = ApiDoc::openapi().to_yaml().unwrap();
        if std::env::var_os("MM_UPDATE_OPENAPI").is_some() {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, &yaml).unwrap();
        }
        let committed = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(
            committed == yaml,
            "api/openapi.yaml is out of date: run MM_UPDATE_OPENAPI=1 cargo test openapi"
        );
    }

    #[test]
    fn a_signed_request_works_once_and_only_while_fresh() {
        let mut seen = HashMap::new();
        let now = 1_000_000;
        assert!(first_use(&mut seen, "a", now, now).is_ok());
        assert!(
            first_use(&mut seen, "a", now, now + 10).is_err(),
            "replayed"
        );
        assert!(
            first_use(&mut seen, "b", now - sign::WINDOW_MS - 1, now).is_err(),
            "stale"
        );
        assert!(
            first_use(&mut seen, "c", now + sign::WINDOW_MS + 1, now).is_err(),
            "future"
        );
        // remembered only as long as it could be accepted
        assert!(
            first_use(
                &mut seen,
                "d",
                now + 3 * sign::WINDOW_MS,
                now + 3 * sign::WINDOW_MS
            )
            .is_ok()
        );
        assert!(!seen.contains_key("a"));
    }

    #[test]
    fn token_comparison() {
        assert!(same("abc", "abc"));
        assert!(!same("abc", "abd") && !same("abc", "ab"));
    }
}
