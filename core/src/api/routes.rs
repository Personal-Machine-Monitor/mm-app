use std::collections::HashSet;
use std::sync::Arc;

use axum::Json;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{Api, ApiError, Session, random_hex};
use crate::config::{Config, Role};
use crate::events::{Event, Origin, Severity};
use crate::hub::{Hub, MachineDetail, MachineSummary, Update};
use crate::pairing::{NodeId, Peer, PeerRole};
use crate::store::events::{EventQuery, StoredEvent};
use crate::store::{History, HistoryQuery, KEEP_DAYS_MAX, Store, StoredMachine};
use crate::transport::pair::pair_with_host;
use crate::transport::publisher::{Discovered, Publisher};

type ApiResult<T> = Result<T, ApiError>;

/// Where the fleet view comes from: this machine's hub, or a host it reports to (ADR 0015).
enum Fleet<'a> {
    Local(&'a Arc<Hub>),
    Relay(&'a Arc<Publisher>),
}

fn fleet(api: &Api) -> ApiResult<Fleet<'_>> {
    if let Some(hub) = &api.hub {
        return Ok(Fleet::Local(hub));
    }
    match &api.publisher {
        Some(p) if !api.peers.of_role(PeerRole::Host).is_empty() => Ok(Fleet::Relay(p)),
        _ => Err(ApiError::not_found(
            "this node isn't a host and isn't paired with one (mm-core pair)",
        )),
    }
}

impl Api {
    /// "can't reach web1": shown instead of stale numbers when no host answers.
    fn unreachable(&self, e: anyhow::Error) -> ApiError {
        let names: Vec<String> = self
            .peers
            .of_role(PeerRole::Host)
            .into_iter()
            .map(|p| p.name)
            .collect();
        tracing::debug!("relayed fleet view failed: {e:#}");
        ApiError::new(
            StatusCode::SERVICE_UNAVAILABLE,
            format!("can't reach {}", names.join(" or ")),
        )
    }
}

/// Relays one request and passes the host's answer through unchanged.
async fn relay(api: &Api, p: &Publisher, method: &'static str, path: String) -> Response {
    match p.view(method, path).await {
        Ok((status, body)) => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            [(header::CONTENT_TYPE, "application/json")],
            body,
        )
            .into_response(),
        Err(e) => api.unreachable(e).into_response(),
    }
}

fn node_id(s: &str) -> ApiResult<NodeId> {
    s.parse().map_err(ApiError::bad_request)
}

#[derive(Deserialize, ToSchema)]
pub struct SessionRequest {
    /// Remote access (HTTPS, port 47472) only: the password from `mm-core set-password`.
    #[serde(default)]
    pub(super) password: Option<String>,
    /// A one-time login link code from `POST /api/v1/session/link` (what `mm-core open` uses).
    #[serde(default)]
    link: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct NewSession {
    /// Send as `Authorization: Session <id>`, and on the WebSocket as the subprotocol
    /// `mm.session.<id>` next to `mm.v1`. Not a cookie, which every port on 127.0.0.1 would get.
    pub session: String,
}

/// Trades a one-time login link (from `mm-core open` or the desktop app, both of which check
/// they're talking to mm-core first) for a session. Pasting the token into a page is gone: the
/// page could be served by any program that took the port while mm-core was down.
#[utoipa::path(post, path = "/api/v1/session", request_body = SessionRequest,
    responses((status = 200, body = NewSession), (status = 401, body = ApiError)))]
pub async fn session(State(api): State<Arc<Api>>, Json(req): Json<SessionRequest>) -> Response {
    let Some(app) = req.link.as_deref().and_then(|l| api.use_link(l)) else {
        return ApiError::new(StatusCode::UNAUTHORIZED, "the login link has expired")
            .into_response();
    };
    if !app && !api.dashboard_on() {
        return dashboard_off().into_response();
    }
    let id = random_hex(32);
    let last_used = std::time::Instant::now();
    api.sessions
        .lock()
        .unwrap()
        .insert(id.clone(), Session { app, last_used });
    Json(NewSession { session: id }).into_response()
}

#[derive(Serialize, ToSchema)]
pub struct LoginLink {
    /// Open `http://127.0.0.1:<port>/#login=<code>` within 60 s; works once.
    code: String,
    expires_in_s: u64,
}

#[derive(Deserialize, ToSchema, Default)]
pub struct LinkRequest {
    /// For the desktop app's window, which works while the browser dashboard is off.
    #[serde(default)]
    app: bool,
}

/// A one-time code that logs a browser in, so nobody has to paste the token (`mm-core open`).
#[utoipa::path(post, path = "/api/v1/session/link", request_body = Option<LinkRequest>,
    responses((status = 200, body = LoginLink), (status = 409, body = ApiError)))]
pub async fn session_link(
    State(api): State<Arc<Api>>,
    body: Option<Json<LinkRequest>>,
) -> ApiResult<Json<LoginLink>> {
    let app = body.unwrap_or_default().0.app;
    if !app && !api.dashboard_on() {
        return Err(dashboard_off());
    }
    Ok(Json(LoginLink {
        code: api.new_link(app),
        expires_in_s: super::LINK_TTL.as_secs(),
    }))
}

fn dashboard_off() -> ApiError {
    ApiError::new(
        StatusCode::CONFLICT,
        "the browser dashboard is off on this machine (mm-core dashboard on)",
    )
}

#[derive(Serialize, ToSchema)]
pub struct SelfInfo {
    /// Full node ID (64 hex digits).
    id: String,
    /// For people: `3F2A-9C1E`.
    short_id: String,
    name: String,
    role: Role,
    version: String,
    /// Where this node accepts agents, when it's a host.
    agent_port: u16,
    /// Browsers get the dashboard (the desktop app always does).
    dashboard: bool,
    /// This node can show the fleet: it's a host, or reports to one that relays it (ADR 0015).
    fleet: bool,
    /// `linux`, `macos` or `windows`: which commands to show.
    os: String,
    /// config.toml was edited by hand and has a mistake, so mm-core still runs with the
    /// settings it had before: what's wrong. Absent when the file is fine.
    #[serde(skip_serializing_if = "Option::is_none")]
    config_problem: Option<String>,
}

#[utoipa::path(get, path = "/api/v1/self", responses((status = 200, body = SelfInfo)))]
pub async fn get_self(State(api): State<Arc<Api>>) -> Json<SelfInfo> {
    Json(SelfInfo {
        id: api.me.id.to_string(),
        short_id: api.me.id.short(),
        name: api.name.clone(),
        role: api.role,
        version: env!("MM_VERSION").into(),
        agent_port: api.agent_port,
        dashboard: api.dashboard_on(),
        fleet: fleet(&api).is_ok(),
        os: std::env::consts::OS.into(),
        config_problem: api.config_problem.lock().unwrap().clone(),
    })
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct RoleBody {
    role: Role,
}

/// Saves the new role and restarts mm-core in-process (connections drop briefly).
#[utoipa::path(put, path = "/api/v1/self/role", request_body = RoleBody, responses((status = 202, body = RoleBody)))]
pub async fn put_role(
    State(api): State<Arc<Api>>,
    Json(body): Json<RoleBody>,
) -> ApiResult<(StatusCode, Json<RoleBody>)> {
    Config::save_role(&api.config_file, body.role)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    api.restart.notify_one();
    Ok((StatusCode::ACCEPTED, Json(body)))
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct NameBody {
    /// 1–64 characters, no control characters.
    name: String,
}

/// Renames this machine (what other machines and the dashboard show), then restarts mm-core
/// in-process. Hosts show the new name the next time this machine connects.
#[utoipa::path(put, path = "/api/v1/self/name", request_body = NameBody,
    responses((status = 202, body = NameBody), (status = 400, body = ApiError)))]
pub async fn put_name(
    State(api): State<Arc<Api>>,
    Json(body): Json<NameBody>,
) -> ApiResult<(StatusCode, Json<NameBody>)> {
    let name = body.name.trim().to_string();
    if name.is_empty() || name.chars().count() > 64 || name.chars().any(char::is_control) {
        return Err(ApiError::bad_request(
            "a name is 1–64 characters, with no control characters",
        ));
    }
    Config::save_name(&api.config_file, &name)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    api.restart.notify_one();
    Ok((StatusCode::ACCEPTED, Json(NameBody { name })))
}

#[derive(Serialize, ToSchema)]
pub struct RemoteInfo {
    enabled: bool,
    password_set: bool,
    port: u16,
    /// Addresses to open from another computer: `https://<address>:<port>/`.
    addresses: Vec<String>,
    /// SHA-256 of the HTTPS certificate, to check against what the browser shows.
    fingerprint: Option<String>,
}

/// Remote access: the dashboard over HTTPS from other computers, behind a password.
#[utoipa::path(get, path = "/api/v1/remote", responses((status = 200, body = RemoteInfo)))]
pub async fn get_remote(State(api): State<Arc<Api>>) -> Json<RemoteInfo> {
    // addresses, not `<host>.local`: those need a name service some systems lack (Ubuntu Server)
    let mut addresses: Vec<String> = super::remote::lan_addresses()
        .iter()
        .map(|ip| ip.to_string())
        .collect();
    if addresses.is_empty() {
        addresses.push(crate::collectors::machine_info().hostname);
    }
    Json(RemoteInfo {
        enabled: api.remote.enabled,
        password_set: api.remote_password.is_some(),
        port: api.remote.port,
        addresses,
        fingerprint: api.remote.fingerprint.clone(),
    })
}

#[derive(Deserialize, ToSchema)]
pub struct RemoteBody {
    enabled: bool,
    /// A new password (at least 10 characters). Required to turn it on the first time.
    #[serde(default)]
    password: Option<String>,
}

/// Sets the remote password and/or turns remote access on or off, then restarts mm-core
/// in-process. Either change logs out every remote session.
#[utoipa::path(put, path = "/api/v1/remote", request_body = RemoteBody,
    responses((status = 202), (status = 400, body = ApiError)))]
pub async fn put_remote(
    State(api): State<Arc<Api>>,
    Json(body): Json<RemoteBody>,
) -> ApiResult<StatusCode> {
    let internal =
        |e: anyhow::Error| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"));
    if let Some(pw) = &body.password {
        if pw.chars().count() < super::remote::MIN_PASSWORD || pw.len() > 1024 {
            return Err(ApiError::bad_request(format!(
                "a password is at least {} characters",
                super::remote::MIN_PASSWORD
            )));
        }
        let pw = pw.clone();
        let hash = tokio::task::spawn_blocking(move || super::remote::hash_password(&pw))
            .await
            .map_err(|e| internal(e.into()))?
            .map_err(internal)?;
        crate::pairing::write_private(
            &api.data_dir.join(super::remote::PASSWORD_FILE),
            hash.as_bytes(),
        )
        .map_err(internal)?;
    } else if body.enabled && api.remote_password.is_none() {
        return Err(ApiError::bad_request(
            "set a password first (mm-core set-password)",
        ));
    }
    Config::save_setting(&api.config_file, "remote", body.enabled).map_err(internal)?;
    api.remote_sessions.lock().unwrap().clear();
    api.restart.notify_one();
    Ok(StatusCode::ACCEPTED)
}

#[derive(Serialize, Deserialize, ToSchema)]
pub struct DashboardBody {
    enabled: bool,
}

/// Turns the browser dashboard on or off, now and in the config. Off also ends browser sessions;
/// the desktop app keeps working.
#[utoipa::path(put, path = "/api/v1/self/dashboard", request_body = DashboardBody, responses((status = 200, body = DashboardBody)))]
pub async fn put_dashboard(
    State(api): State<Arc<Api>>,
    Json(body): Json<DashboardBody>,
) -> ApiResult<Json<DashboardBody>> {
    Config::save_setting(&api.config_file, "dashboard", body.enabled)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    api.dashboard
        .store(body.enabled, std::sync::atomic::Ordering::Relaxed);
    if !body.enabled {
        api.sessions.lock().unwrap().retain(|_, s| s.app);
    }
    Ok(Json(body))
}

/// Every paired machine (and this one) with online state and headline values. On an agent,
/// relayed from its host (503 when none answers).
#[utoipa::path(get, path = "/api/v1/machines", responses((status = 200, body = Vec<MachineSummary>),
    (status = 404, body = ApiError), (status = 503, body = ApiError)))]
pub async fn machines(State(api): State<Arc<Api>>) -> ApiResult<Response> {
    Ok(match fleet(&api)? {
        Fleet::Local(hub) => Json(hub.machines()).into_response(),
        Fleet::Relay(p) => relay(&api, p, "GET", "/api/v1/machines".into()).await,
    })
}

/// Machine info, metric descriptors and latest values. Counters arrive as `/s` rates.
#[utoipa::path(get, path = "/api/v1/machines/{id}", params(("id" = String, Path, description = "Full node ID")),
    responses((status = 200, body = MachineDetail), (status = 404, body = ApiError), (status = 503, body = ApiError)))]
pub async fn machine(State(api): State<Arc<Api>>, Path(id): Path<String>) -> ApiResult<Response> {
    let id = node_id(&id)?;
    Ok(match fleet(&api)? {
        Fleet::Local(hub) => hub
            .machine(&id)
            .map(Json)
            .ok_or_else(|| ApiError::not_found("no such machine"))?
            .into_response(),
        Fleet::Relay(p) => relay(&api, p, "GET", format!("/api/v1/machines/{id}")).await,
    })
}

#[derive(Deserialize, IntoParams)]
pub struct StreamQuery {
    /// Comma-separated node IDs; omit for the whole fleet.
    machines: Option<String>,
}

/// WebSocket of live values: one JSON `Update` per message. While open, the watched machines
/// collect every second (live mode); they return to idle 10 s after the last viewer leaves.
/// One metric's history for a machine: raw values for ranges up to 6 hours, minute summaries up
/// to 3 days, hour summaries beyond (ADR 0016). On an agent, relayed from its host (ADR 0015).
#[utoipa::path(get, path = "/api/v1/machines/{id}/history",
    params(("id" = String, Path, description = "Full node ID"), HistoryQuery),
    responses((status = 200, body = History), (status = 400, body = ApiError),
        (status = 404, body = ApiError), (status = 503, body = ApiError)))]
pub async fn machine_history(
    State(api): State<Arc<Api>>,
    Path(id): Path<String>,
    Query(q): Query<HistoryQuery>,
) -> ApiResult<Response> {
    let id = node_id(&id)?;
    q.check().map_err(ApiError::bad_request)?;
    Ok(match fleet(&api)? {
        Fleet::Local(_) => {
            let store = api
                .store
                .clone()
                .ok_or_else(|| ApiError::not_found("no history here"))?;
            // reading files: off the async thread
            let history = tokio::task::spawn_blocking(move || store.read(&id, &q))
                .await
                .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
            Json(history).into_response()
        }
        Fleet::Relay(p) => {
            let path = format!("/api/v1/machines/{id}/history?{}", q.to_query());
            relay(&api, p, "GET", path).await
        }
    })
}

fn store(api: &Api) -> ApiResult<Arc<Store>> {
    api.store
        .clone()
        .ok_or_else(|| ApiError::not_found("this machine isn't a host, so it keeps no history"))
}

fn internal(e: impl std::fmt::Display) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
}

#[derive(Serialize, ToSchema)]
pub struct HistorySettings {
    /// How many days of history this host keeps (config `history_days`).
    keep_days: u32,
    /// Every machine with history here, retired ones included.
    machines: Vec<StoredMachine>,
}

#[derive(Deserialize, ToSchema)]
pub struct KeepBody {
    keep_days: u32,
}

/// How long this host keeps history, and how much each machine's takes on disk. Hosts only.
#[utoipa::path(get, path = "/api/v1/history", responses((status = 200, body = HistorySettings), (status = 404, body = ApiError)))]
pub async fn get_history(State(api): State<Arc<Api>>) -> ApiResult<Json<HistorySettings>> {
    let store = store(&api)?;
    let reading = store.clone();
    let machines = tokio::task::spawn_blocking(move || reading.usage())
        .await
        .map_err(internal)?;
    Ok(Json(HistorySettings {
        keep_days: store.keep_days(),
        machines,
    }))
}

/// Sets how many days of history to keep, now and in the config. Older history goes at once.
#[utoipa::path(put, path = "/api/v1/history", request_body = KeepBody,
    responses((status = 200, body = HistorySettings), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
pub async fn put_history(
    State(api): State<Arc<Api>>,
    Json(body): Json<KeepBody>,
) -> ApiResult<Json<HistorySettings>> {
    let store = store(&api)?;
    if !(1..=KEEP_DAYS_MAX).contains(&body.keep_days) {
        return Err(ApiError::bad_request(format!(
            "keep history for 1 to {KEEP_DAYS_MAX} days"
        )));
    }
    Config::save_setting(&api.config_file, "history_days", i64::from(body.keep_days))
        .map_err(internal)?;
    store.set_keep_days(body.keep_days);
    get_history(State(api)).await
}

/// Deletes all of a machine's history on this host. One still reporting starts again from now.
#[utoipa::path(delete, path = "/api/v1/history/{id}", params(("id" = String, Path)),
    responses((status = 204), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
pub async fn delete_history(
    State(api): State<Arc<Api>>,
    Path(id): Path<String>,
) -> ApiResult<StatusCode> {
    let id = node_id(&id)?;
    store(&api)?.delete(id).await.map_err(internal)?;
    tracing::info!(machine = %id.short(), "history deleted");
    Ok(StatusCode::NO_CONTENT)
}

/// The newest events that match, from the whole fleet or one machine (newest first). On an agent,
/// relayed from its host (ADR 0015).
#[utoipa::path(get, path = "/api/v1/events", params(EventQuery),
    responses((status = 200, body = Vec<StoredEvent>), (status = 400, body = ApiError),
        (status = 404, body = ApiError), (status = 503, body = ApiError)))]
pub async fn get_events(
    State(api): State<Arc<Api>>,
    Query(q): Query<EventQuery>,
) -> ApiResult<Response> {
    q.machine_id().map_err(ApiError::bad_request)?;
    Ok(match fleet(&api)? {
        Fleet::Local(_) => {
            let store = store(&api)?;
            let found = tokio::task::spawn_blocking(move || store.events(&q))
                .await
                .map_err(internal)?
                .map_err(ApiError::bad_request)?;
            Json(found).into_response()
        }
        Fleet::Relay(p) => {
            let query = serde_urlencoded::to_string(&q).map_err(internal)?;
            relay(&api, p, "GET", format!("/api/v1/events?{query}")).await
        }
    })
}

#[derive(Serialize, ToSchema)]
pub struct Deleted {
    /// How many events were deleted.
    deleted: u64,
}

/// Deletes every stored event that matches the same filters as `GET /api/v1/events` (all pages;
/// `limit` is ignored). Hosts only: events live on the host, and an agent never asks a host to
/// change anything.
#[utoipa::path(delete, path = "/api/v1/events", params(EventQuery),
    responses((status = 200, body = Deleted), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
pub async fn delete_events(
    State(api): State<Arc<Api>>,
    Query(q): Query<EventQuery>,
) -> ApiResult<Json<Deleted>> {
    q.machine_id().map_err(ApiError::bad_request)?;
    let store = store(&api)?;
    let what = serde_urlencoded::to_string(&q).unwrap_or_default();
    let deleted = tokio::task::spawn_blocking(move || store.delete_events(&q))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    tracing::info!(deleted, filters = %what, "events deleted");
    Ok(Json(Deleted { deleted }))
}

/// Events picked one by one, as `GET /api/v1/events` gave them.
#[derive(Deserialize, ToSchema)]
pub struct PickedEvents {
    /// At most 1000 at a time.
    events: Vec<StoredEvent>,
}

/// Deletes these events, one stored copy for each one given (selected on the Events screen).
/// Hosts only, like `DELETE /api/v1/events`.
#[utoipa::path(post, path = "/api/v1/events/delete", request_body = PickedEvents,
    responses((status = 200, body = Deleted), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
pub async fn delete_picked(
    State(api): State<Arc<Api>>,
    Json(body): Json<PickedEvents>,
) -> ApiResult<Json<Deleted>> {
    if body.events.len() > 1000 {
        return Err(ApiError::bad_request("at most 1000 events at a time"));
    }
    let store = store(&api)?;
    let deleted = tokio::task::spawn_blocking(move || store.delete_picked(&body.events))
        .await
        .map_err(internal)?
        .map_err(internal)?;
    tracing::info!(deleted, "picked events deleted");
    Ok(Json(Deleted { deleted }))
}

#[derive(Serialize, ToSchema)]
pub struct AlertsInfo {
    /// This host's rules, in order (`Firing.rule` is a place in this list).
    rules: Vec<crate::alerts::Rule>,
    /// What's going on now, worst first.
    firing: Vec<crate::alerts::Firing>,
    /// Values shown red, now or in the last hour, with how often (no rule needed).
    red: Vec<crate::alerts::Red>,
}

#[derive(Deserialize, ToSchema)]
pub struct AlertRules {
    rules: Vec<crate::alerts::Rule>,
}

fn alerts_of(api: &Api) -> ApiResult<&Arc<std::sync::Mutex<crate::alerts::Alerts>>> {
    api.alerts
        .as_ref()
        .ok_or_else(|| ApiError::not_found("this machine isn't a host, so it has no alert rules"))
}

fn alerts_info(api: &Api) -> ApiResult<AlertsInfo> {
    let alerts = alerts_of(api)?.lock().unwrap();
    let hub = api.hub.as_ref().expect("hosts have a hub");
    Ok(AlertsInfo {
        rules: alerts.rules().to_vec(),
        firing: alerts.firing(|id| hub.name_of(id)),
        red: alerts.reds(|id| hub.name_of(id)),
    })
}

/// Alert rules and the alerts going on now. On an agent, relayed from its host (ADR 0015).
#[utoipa::path(get, path = "/api/v1/alerts",
    responses((status = 200, body = AlertsInfo), (status = 404, body = ApiError), (status = 503, body = ApiError)))]
pub async fn get_alerts(State(api): State<Arc<Api>>) -> ApiResult<Response> {
    Ok(match fleet(&api)? {
        Fleet::Local(_) => Json(alerts_info(&api)?).into_response(),
        Fleet::Relay(p) => relay(&api, p, "GET", "/api/v1/alerts".into()).await,
    })
}

/// Replaces this host's alert rules, now and in the config. What was firing starts over. Hosts
/// only: an agent never changes its host.
#[utoipa::path(put, path = "/api/v1/alerts", request_body = AlertRules,
    responses((status = 200, body = AlertsInfo), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
pub async fn put_alerts(
    State(api): State<Arc<Api>>,
    Json(body): Json<AlertRules>,
) -> ApiResult<Json<AlertsInfo>> {
    let alerts = alerts_of(&api)?;
    if body.rules.len() > crate::alerts::MAX_RULES {
        return Err(ApiError::bad_request(format!(
            "at most {} rules",
            crate::alerts::MAX_RULES
        )));
    }
    let mut rules = body.rules;
    for r in &mut rules {
        r.metric = r.metric.trim().to_string();
        r.check().map_err(ApiError::bad_request)?;
    }
    Config::save_alerts(&api.config_file, &rules).map_err(internal)?;
    tracing::info!(rules = rules.len(), "alert rules saved");
    alerts.lock().unwrap().set_rules(rules);
    Ok(Json(alerts_info(&api)?))
}

/// This machine's disks, and the ones it doesn't report (config `ignore_disks`).
#[derive(Serialize, ToSchema)]
pub struct Disks {
    /// The disks it would report, ignored ones included.
    disks: Vec<crate::collectors::Volume>,
    /// Mount points not reported; one may not be plugged in just now.
    ignored: Vec<String>,
}

#[derive(Deserialize, ToSchema)]
pub struct IgnoreDisks {
    ignored: Vec<String>,
}

#[utoipa::path(get, path = "/api/v1/self/disks", responses((status = 200, body = Disks)))]
pub async fn get_disks(State(api): State<Arc<Api>>) -> ApiResult<Json<Disks>> {
    let disks = tokio::task::spawn_blocking(crate::collectors::volumes)
        .await
        .map_err(internal)?;
    Ok(Json(Disks {
        disks,
        ignored: api.ignore_disks.clone(),
    }))
}

/// Saves which disks this machine doesn't report, then restarts mm-core in-process to use it.
/// Hosts drop an ignored disk's values, and alerts about it end.
#[utoipa::path(put, path = "/api/v1/self/disks", request_body = IgnoreDisks,
    responses((status = 202, body = Disks), (status = 400, body = ApiError)))]
pub async fn put_disks(
    State(api): State<Arc<Api>>,
    Json(body): Json<IgnoreDisks>,
) -> ApiResult<(StatusCode, Json<Disks>)> {
    let mut ignored: Vec<String> = vec![];
    for m in &body.ignored {
        if m.is_empty() || m.chars().count() > 1024 || m.chars().any(char::is_control) {
            return Err(ApiError::bad_request(
                "a mount point is 1–1024 characters, with no control characters",
            ));
        }
        if !ignored.contains(m) {
            ignored.push(m.clone());
        }
    }
    if ignored.len() > 100 {
        return Err(ApiError::bad_request("at most 100 disks"));
    }
    let list: toml_edit::Array = ignored.iter().map(String::as_str).collect();
    Config::save_setting(&api.config_file, "ignore_disks", list).map_err(internal)?;
    tracing::info!(disks = ignored.len(), "ignored disks saved");
    api.restart.notify_one();
    let disks = tokio::task::spawn_blocking(crate::collectors::volumes)
        .await
        .map_err(internal)?;
    Ok((StatusCode::ACCEPTED, Json(Disks { disks, ignored })))
}

/// Which events this machine reads from its own OS log (config `os_events`, `os_event_processes`).
#[derive(Serialize, Deserialize, ToSchema)]
pub struct OsEvents {
    /// Read OS log errors at all.
    enabled: bool,
    /// macOS only: the processes whose errors and faults are read (none are without a list).
    processes: Vec<String>,
}

/// This machine's OS log settings.
#[utoipa::path(get, path = "/api/v1/self/os-events", responses((status = 200, body = OsEvents)))]
pub async fn get_os_events(State(api): State<Arc<Api>>) -> Json<OsEvents> {
    Json(OsEvents {
        enabled: api.os_events,
        processes: api.os_event_processes.clone(),
    })
}

/// Saves this machine's OS log settings, then restarts mm-core in-process to use them.
#[utoipa::path(put, path = "/api/v1/self/os-events", request_body = OsEvents,
    responses((status = 202, body = OsEvents), (status = 400, body = ApiError)))]
pub async fn put_os_events(
    State(api): State<Arc<Api>>,
    Json(body): Json<OsEvents>,
) -> ApiResult<(StatusCode, Json<OsEvents>)> {
    let mut processes: Vec<String> = vec![];
    for p in body.processes.iter().map(|p| p.trim()) {
        if p.is_empty() || p.chars().count() > 64 || p.chars().any(char::is_control) {
            return Err(ApiError::bad_request(
                "a process name is 1–64 characters, with no control characters",
            ));
        }
        if !processes.iter().any(|q| q == p) {
            processes.push(p.to_string());
        }
    }
    if processes.len() > 50 {
        return Err(ApiError::bad_request("at most 50 processes"));
    }
    let list: toml_edit::Array = processes.iter().map(String::as_str).collect();
    Config::save_setting(&api.config_file, "os_events", body.enabled)
        .and_then(|()| Config::save_setting(&api.config_file, "os_event_processes", list))
        .map_err(internal)?;
    api.restart.notify_one();
    Ok((
        StatusCode::ACCEPTED,
        Json(OsEvents {
            enabled: body.enabled,
            processes,
        }),
    ))
}

/// This machine's own scripts (`[[exec]]` in config.toml, docs/collectors.md) and how each is
/// doing. Read-only: scripts run with mm-core's rights, so they're only ever added by editing the
/// config file on the machine itself.
#[utoipa::path(get, path = "/api/v1/self/exec",
    responses((status = 200, body = Vec<crate::collectors::exec::ExecStatus>)))]
pub async fn get_exec(
    State(api): State<Arc<Api>>,
) -> Json<Vec<crate::collectors::exec::ExecStatus>> {
    Json(api.exec.lock().unwrap().clone())
}

#[derive(Serialize, ToSchema)]
pub struct ConfigText {
    path: String,
    /// Empty when there's no file (mm-core uses its defaults).
    text: String,
}

/// This machine's config.toml as it is on disk, for the desktop app's editor: on Windows the
/// file is in mm-core's locked folder, which the person using the app can't read. Read-only, and
/// only for signed requests (the app, mm-core commands), never a browser session, so remote access
/// can't read it. Changing it stays a matter for the machine itself (the app saves with an
/// administrator's approval).
#[utoipa::path(get, path = "/api/v1/self/config",
    responses((status = 200, body = ConfigText), (status = 403, description = "not a signed request")))]
pub async fn get_config(
    State(api): State<Arc<Api>>,
    signed: Option<axum::Extension<super::sign::SignedRequest>>,
) -> ApiResult<Json<ConfigText>> {
    if signed.is_none() {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "only the desktop app and mm-core commands can read the config file",
        ));
    }
    let text = match std::fs::read_to_string(&api.config_file) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(ApiError::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                format!("can't read {}: {e}", api.config_file.display()),
            ));
        }
    };
    Ok(Json(ConfigText {
        path: api.config_file.display().to_string(),
        text,
    }))
}

/// This machine's syslog listener (config `syslog`, `syslog_port`): 127.0.0.1 only, UDP and TCP.
#[derive(Serialize, Deserialize, ToSchema)]
pub struct Syslog {
    enabled: bool,
    /// 5514 by default; below 1024 needs root on Linux and macOS.
    port: u16,
}

/// This machine's syslog listener settings.
#[utoipa::path(get, path = "/api/v1/self/syslog", responses((status = 200, body = Syslog)))]
pub async fn get_syslog(State(api): State<Arc<Api>>) -> Json<Syslog> {
    Json(Syslog {
        enabled: api.syslog,
        port: api.syslog_port,
    })
}

/// Saves this machine's syslog listener settings, then restarts mm-core in-process to use them.
#[utoipa::path(put, path = "/api/v1/self/syslog", request_body = Syslog,
    responses((status = 202, body = Syslog), (status = 400, body = ApiError)))]
pub async fn put_syslog(
    State(api): State<Arc<Api>>,
    Json(body): Json<Syslog>,
) -> ApiResult<(StatusCode, Json<Syslog>)> {
    if body.port == 0 || [api.port, api.agent_port, api.remote.port].contains(&body.port) {
        return Err(ApiError::bad_request(format!(
            "port {} can't be used: mm-core uses it, or it's 0",
            body.port
        )));
    }
    Config::save_setting(&api.config_file, "syslog", body.enabled)
        .and_then(|()| Config::save_setting(&api.config_file, "syslog_port", i64::from(body.port)))
        .map_err(internal)?;
    api.restart.notify_one();
    Ok((StatusCode::ACCEPTED, Json(body)))
}

/// Events for `POST /api/v1/events`.
#[derive(Deserialize, ToSchema)]
pub struct SendEvents {
    /// At most 50 at a time.
    events: Vec<NewEvent>,
}

#[derive(Deserialize, ToSchema)]
pub struct NewEvent {
    /// Who's sending: "backup", "rsync". Shown as given.
    source: String,
    #[serde(default)]
    severity: Severity,
    #[serde(default)]
    title: String,
    /// At most 8 KB; longer is cut.
    message: String,
    #[serde(default)]
    fields: std::collections::BTreeMap<String, String>,
}

/// Sends events from a program on this machine to every host (what `mm-core send` uses; ADR
/// 0009). Needs no token, only a local connection and `Content-Type: application/json`. Over
/// 20 a minute from one source, the rest are dropped and counted in one summary event.
#[utoipa::path(post, path = "/api/v1/events", request_body = SendEvents,
    responses((status = 202), (status = 400, body = ApiError)))]
pub async fn post_events(
    State(api): State<Arc<Api>>,
    Json(body): Json<SendEvents>,
) -> ApiResult<StatusCode> {
    if body.events.len() > 50 {
        return Err(ApiError::bad_request("at most 50 events at a time"));
    }
    let now = crate::collect::now_ms();
    for e in body.events {
        api.events.emit(Event {
            ts_ms: now,
            source: e.source,
            severity: e.severity,
            title: e.title,
            message: e.message,
            fields: e.fields,
            origin: Origin::Local,
            suppressed: 0,
        });
    }
    Ok(StatusCode::ACCEPTED)
}

#[utoipa::path(get, path = "/api/v1/stream", params(StreamQuery),
    responses((status = 101, description = "WebSocket of Update messages", body = Update),
        (status = 404, body = ApiError), (status = 503, body = ApiError)))]
pub async fn stream(
    State(api): State<Arc<Api>>,
    Query(q): Query<StreamQuery>,
    ws: WebSocketUpgrade,
) -> ApiResult<Response> {
    let machines = match q.machines.filter(|m| !m.is_empty()) {
        Some(list) => Some(
            list.split(',')
                .map(|s| node_id(s.trim()))
                .collect::<ApiResult<HashSet<_>>>()?,
        ),
        None => None,
    };
    // browsers send their session as a subprotocol, and fail the socket unless one is chosen
    let ws = ws.protocols([super::WS_PROTOCOL]);
    match fleet(&api)? {
        Fleet::Local(hub) => {
            let hub = hub.clone();
            Ok(ws.on_upgrade(move |socket| watch(hub, machines, socket)))
        }
        Fleet::Relay(p) => {
            let path = match &machines {
                Some(set) => {
                    let ids: Vec<String> = set.iter().map(NodeId::to_string).collect();
                    format!("/api/v1/stream?machines={}", ids.join(","))
                }
                None => "/api/v1/stream".into(),
            };
            let updates = p.view_stream(path).map_err(|e| api.unreachable(e))?;
            Ok(ws.on_upgrade(move |socket| watch_relayed(updates, socket)))
        }
    }
}

/// A relayed stream: the host's JSON updates, passed through. Ends with the host connection
/// (the dashboard reconnects); closing it stops the stream on the host within 15 s.
async fn watch_relayed(mut updates: tokio::sync::mpsc::Receiver<Vec<u8>>, mut socket: WebSocket) {
    loop {
        tokio::select! {
            update = updates.recv() => {
                let Some(json) = update.and_then(|b| String::from_utf8(b).ok()) else { return };
                if socket.send(Message::Text(json.into())).await.is_err() {
                    return;
                }
            }
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

async fn watch(hub: Arc<Hub>, machines: Option<HashSet<NodeId>>, mut socket: WebSocket) {
    let mut viewer = hub.watch(machines); // dropping it, however this ends, stops live mode
    loop {
        tokio::select! {
            update = viewer.next() => {
                let Some(update) = update else { return };
                let Ok(json) = serde_json::to_string(&*update) else { continue };
                if socket.send(Message::Text(json.into())).await.is_err() {
                    return;
                }
            }
            msg = socket.recv() => match msg {
                None | Some(Err(_)) | Some(Ok(Message::Close(_))) => return,
                Some(Ok(_)) => {}
            },
        }
    }
}

#[derive(Serialize, ToSchema)]
pub struct Pairing {
    peers: Vec<Peer>,
    /// Hosts found on the LAN by mDNS that this node isn't paired with yet.
    discovered: Vec<Discovered>,
}

#[utoipa::path(get, path = "/api/v1/pairing", responses((status = 200, body = Pairing)))]
pub async fn pairing(State(api): State<Arc<Api>>) -> Json<Pairing> {
    let discovered = api
        .publisher
        .as_ref()
        .map(|p| {
            p.discovered_hosts()
                .into_iter()
                .filter(|d| api.peers.get(&d.id).is_none())
                .collect()
        })
        .unwrap_or_default();
    Json(Pairing {
        peers: api.peers.list(),
        discovered,
    })
}

#[derive(Serialize, ToSchema)]
pub struct PairingCode {
    code: String,
    expires_in_s: u64,
    /// The host whose code this is (on an agent, the host it relays to): `--pair <host> <code>`.
    host: String,
}

/// Opens a 5-minute pairing window and returns its 6-digit code. On an agent, the window opens
/// on its host, so "Add a machine" works from any paired desktop.
#[utoipa::path(post, path = "/api/v1/pairing/code", responses((status = 200, body = PairingCode),
    (status = 404, body = ApiError), (status = 503, body = ApiError)))]
pub async fn pairing_code(State(api): State<Arc<Api>>) -> ApiResult<Response> {
    if let Fleet::Relay(p) = fleet(&api)? {
        return Ok(relay(&api, p, "POST", "/api/v1/pairing/code".into()).await);
    }
    let (code, ttl) = api.window.open();
    tracing::info!("pairing window open for {} s", ttl.as_secs());
    Ok(Json(PairingCode {
        code,
        expires_in_s: ttl.as_secs(),
        host: api.name.clone(),
    })
    .into_response())
}

#[derive(Deserialize, ToSchema)]
pub struct JoinRequest {
    /// A discovered host's name or short ID, or `address[:port]`.
    host: String,
    code: String,
}

/// Pairs this node with a host using the code shown on the host. Agents (role agent|both) only.
#[utoipa::path(post, path = "/api/v1/pairing/join", request_body = JoinRequest,
    responses((status = 200, body = Peer), (status = 400, body = ApiError), (status = 404, body = ApiError)))]
pub async fn pairing_join(
    State(api): State<Arc<Api>>,
    Json(req): Json<JoinRequest>,
) -> ApiResult<Json<Peer>> {
    let publisher = api.publisher.as_ref().ok_or_else(|| {
        ApiError::not_found("this node doesn't report to hosts (mm-core role agent|both)")
    })?;
    // Right after a start (install --pair, a role change) discovery hasn't heard from anyone
    // yet: give a host given by name a few seconds to turn up before trying it as a DNS name.
    let is_address = req.host.contains(':') || req.host.parse::<std::net::IpAddr>().is_ok();
    let named = |d: &Discovered| {
        d.name.eq_ignore_ascii_case(&req.host) || d.short_id.eq_ignore_ascii_case(&req.host)
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
    while !is_address
        && !publisher.discovered_hosts().iter().any(named)
        && tokio::time::Instant::now() < deadline
    {
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    let addr = resolve_host(&req.host, publisher.discovered_hosts(), api.agent_port);
    let peer = pair_with_host(&api.me, &api.peers, &addr, req.code.trim(), &api.name)
        .await
        .map_err(|e| ApiError::bad_request(format!("{e:#}")))?;
    tracing::info!(host = %peer.name, id = %peer.id.short(), "paired with host");
    Ok(Json(peer))
}

/// A discovered host by name or short ID, else an address (default port added).
fn resolve_host(host: &str, discovered: Vec<Discovered>, default_port: u16) -> String {
    let found = discovered
        .into_iter()
        .find(|d| d.name.eq_ignore_ascii_case(host) || d.short_id.eq_ignore_ascii_case(host));
    match found {
        Some(d) => d.addr,
        None if host.parse::<std::net::SocketAddr>().is_ok() => host.to_string(),
        None if host
            .rsplit_once(':')
            .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
            && !host.contains('[')
            && host.matches(':').count() == 1 =>
        {
            host.to_string()
        }
        None if host.contains(':') => format!("[{}]:{default_port}", host.trim_matches(['[', ']'])),
        None => format!("{host}:{default_port}"),
    }
}

/// Revokes a pairing on this side: the pin is deleted and any connection closes at once.
#[utoipa::path(delete, path = "/api/v1/pairing/{id}", params(("id" = String, Path, description = "Full node ID")),
    responses((status = 204), (status = 404, body = ApiError)))]
pub async fn revoke(State(api): State<Arc<Api>>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    let id = node_id(&id)?;
    let peer = api
        .peers
        .get(&id)
        .ok_or_else(|| ApiError::not_found("no such pairing"))?;
    api.peers
        .remove(&id)
        .map_err(|e| ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}")))?;
    if let Some(hub) = api.hub.as_ref().filter(|_| peer.is(PeerRole::Agent)) {
        hub.remove(&id);
    }
    // an agent (not a co-host) leaves the whole fleet; co-host revokes never cascade (ADR 0012)
    if let (Some(p), true) = (
        &api.publisher,
        peer.is(PeerRole::Agent) && !peer.is(PeerRole::Host),
    ) {
        p.spread_revoke(id);
    }
    tracing::info!(peer = %peer.name, "pairing revoked");
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_addresses_get_the_default_port() {
        assert_eq!(
            resolve_host("192.168.0.50", vec![], 47470),
            "192.168.0.50:47470"
        );
        assert_eq!(
            resolve_host("192.168.0.50:5000", vec![], 47470),
            "192.168.0.50:5000"
        );
        assert_eq!(
            resolve_host("web1.local", vec![], 47470),
            "web1.local:47470"
        );
        assert_eq!(resolve_host("fe80::1", vec![], 47470), "[fe80::1]:47470");
        assert_eq!(resolve_host("[fe80::1]:9", vec![], 47470), "[fe80::1]:9");
        let mac = Discovered {
            id: crate::pairing::Identity::ephemeral().id,
            short_id: "3F2A-9C1E".into(),
            name: "Mac".into(),
            addr: "10.0.0.5:47470".into(),
        };
        assert_eq!(
            resolve_host("mac", vec![mac.clone()], 47470),
            "10.0.0.5:47470"
        );
        assert_eq!(
            resolve_host("3f2a-9c1e", vec![mac], 47470),
            "10.0.0.5:47470"
        );
    }
}
