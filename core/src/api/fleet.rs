//! `/api/v1/fleet`: export, status and apply for `fleet.toml` (ADR 0014). The CLI reads the file
//! and sends it here, so the service never reads files from a user's directory.

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::{Api, ApiError};
use crate::config::{Config, Role};
use crate::fleetfile::{self, FleetFile};
use crate::pairing::PeerRole;

fn internal(e: anyhow::Error) -> ApiError {
    ApiError::new(StatusCode::INTERNAL_SERVER_ERROR, format!("{e:#}"))
}

/// This machine and its pairings, as a fleet file.
#[utoipa::path(get, path = "/api/v1/fleet", responses((status = 200, body = FleetFile)))]
pub async fn export(State(api): State<Arc<Api>>) -> Json<FleetFile> {
    let reported = |id: &_| {
        api.hub
            .as_ref()?
            .machine(id)?
            .summary
            .role
            .parse::<Role>()
            .ok()
    };
    Json(fleetfile::export(
        &api.me.id, &api.name, api.role, &api.peers, reported,
    ))
}

#[derive(Serialize, ToSchema)]
pub struct StatusRow {
    name: String,
    short_id: String,
    role: Role,
    this_node: bool,
    /// What this machine should hold for it: `host` (report to it), `agent` (accept its reports).
    expected: Vec<PeerRole>,
    /// Every expected pin is in place.
    paired: bool,
    /// Online, when it reports to this machine; unknown otherwise.
    online: Option<bool>,
}

#[derive(Serialize, ToSchema)]
pub struct FleetStatus {
    machines: Vec<StatusRow>,
    /// Paired here but not in the file.
    extra: Vec<String>,
    /// The file gives this machine a different role or name than it has.
    this_node_differs: bool,
}

/// Compares the file with this machine's pairings. Changes nothing.
#[utoipa::path(post, path = "/api/v1/fleet/status", request_body = FleetFile,
    responses((status = 200, body = FleetStatus), (status = 400, body = ApiError)))]
pub async fn status(
    State(api): State<Arc<Api>>,
    Json(file): Json<FleetFile>,
) -> Result<Json<FleetStatus>, ApiError> {
    let plan = fleetfile::plan(&file, &api.me.id, &api.name, &api.peers, api.agent_port)
        .map_err(|e| ApiError::bad_request(format!("{e:#}")))?;
    let online = |id: &_| api.hub.as_ref()?.machine(id).map(|m| m.summary.online);
    let mut machines = Vec::new();
    for e in &file.machines {
        let Ok(id) = e.id.parse() else { continue };
        let expected: Vec<PeerRole> = plan
            .wants
            .iter()
            .filter(|w| w.id == id)
            .map(|w| w.role)
            .collect();
        let paired = expected.iter().all(|r| api.peers.is_pinned(&id, *r));
        let this_node = id == api.me.id;
        let reports_here = expected.contains(&PeerRole::Agent);
        machines.push(StatusRow {
            name: e.name.clone(),
            short_id: id.short(),
            role: e.role,
            this_node,
            expected,
            paired,
            online: if this_node {
                Some(true)
            } else if reports_here {
                online(&id)
            } else {
                None
            },
        });
    }
    Ok(Json(FleetStatus {
        machines,
        extra: plan.extras.iter().map(|p| p.name.clone()).collect(),
        this_node_differs: plan.me.role != api.role || plan.me.name != api.name,
    }))
}

#[derive(Deserialize, IntoParams)]
pub struct ApplyQuery {
    /// Also revoke pairings that aren't in the file.
    #[serde(default)]
    prune: bool,
}

#[derive(Serialize, ToSchema)]
pub struct ApplyReport {
    /// Names of the machines newly paired (some may appear twice: as host and as agent).
    paired: Vec<String>,
    /// Paired here but not in the file (left alone unless `prune`).
    extra: Vec<String>,
    pruned: Vec<String>,
    /// This machine's role or name changed; mm-core is restarting with it.
    restarting: bool,
}

/// Makes this machine match the file: its own role and name, then the pins it should have.
/// Listing a machine clears an earlier revocation of it here, as pairing with a code does.
#[utoipa::path(put, path = "/api/v1/fleet", params(ApplyQuery), request_body = FleetFile,
    responses((status = 200, body = ApplyReport), (status = 400, body = ApiError)))]
pub async fn apply(
    State(api): State<Arc<Api>>,
    Query(q): Query<ApplyQuery>,
    Json(file): Json<FleetFile>,
) -> Result<Json<ApplyReport>, ApiError> {
    let plan = fleetfile::plan(&file, &api.me.id, &api.name, &api.peers, api.agent_port)
        .map_err(|e| ApiError::bad_request(format!("{e:#}")))?;
    let mut paired = Vec::new();
    for w in plan.missing(&api.peers) {
        api.peers
            .pin(w.id, w.role, w.name.clone(), w.addr.clone())
            .map_err(internal)?;
        paired.push(w.name.clone());
    }
    let mut pruned = Vec::new();
    if q.prune {
        for p in &plan.extras {
            api.peers.remove(&p.id).map_err(internal)?;
            if let Some(hub) = &api.hub {
                hub.remove(&p.id);
            }
            pruned.push(p.name.clone());
        }
    }
    let restarting = plan.me.role != api.role || plan.me.name != api.name;
    if plan.me.name != api.name {
        Config::save_name(&api.config_file, &plan.me.name).map_err(internal)?;
    }
    if plan.me.role != api.role {
        Config::save_role(&api.config_file, plan.me.role).map_err(internal)?;
    }
    if restarting {
        api.restart.notify_one();
    }
    let extra = if q.prune {
        vec![]
    } else {
        plan.extras.iter().map(|p| p.name.clone()).collect()
    };
    Ok(Json(ApplyReport {
        paired,
        extra,
        pruned,
        restarting,
    }))
}
