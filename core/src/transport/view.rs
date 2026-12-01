//! The fleet view relayed through a host (ADR 0015): what a host answers when one of its agents
//! asks for the read-only fleet view. Bodies are the local API's JSON, so there's one schema.

use std::collections::HashSet;

use serde_json::json;

use super::receiver::Receiver;
use crate::pairing::NodeId;
use crate::store::HistoryQuery;
use crate::store::events::EventQuery;

pub enum Answer {
    Reply(u16, Vec<u8>),
    /// Start a stream of updates for these machines (`None` = the whole fleet).
    Stream(Option<HashSet<NodeId>>),
}

fn reply(status: u16, body: &impl serde::Serialize) -> Answer {
    Answer::Reply(status, serde_json::to_vec(body).unwrap_or_default())
}

fn error(status: u16, msg: &str) -> Answer {
    reply(status, &json!({ "error": msg }))
}

/// Answers `method path` for `viewer`, a pinned agent. Anything outside the subset is refused:
/// settings, roles and revokes change only on the machine they belong to.
pub fn answer(host: &Receiver, viewer: NodeId, method: &str, path: &str) -> Answer {
    let Receiver {
        hub,
        store,
        alerts,
        window,
        name: host_name,
        ..
    } = host;
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    match (method, path) {
        ("GET", "/api/v1/machines") => {
            let mut list = hub.machines();
            // "this machine" is the one asking, not the host
            for m in &mut list {
                m.this_node = m.id == viewer;
            }
            reply(200, &list)
        }
        ("GET", p) if p.starts_with("/api/v1/machines/") && p.ends_with("/history") => {
            // strip, not slice: `/api/v1/machines/history` matches both ends and would overlap
            let id = p
                .strip_prefix("/api/v1/machines/")
                .and_then(|r| r.strip_suffix("/history"))
                .unwrap_or_default();
            let Ok(id) = id.parse::<NodeId>() else {
                return error(400, "bad node ID");
            };
            match HistoryQuery::parse(query) {
                // ponytail: read on the connection's task; a few MB at most (ADR 0016)
                Ok(q) => reply(200, &store.read(&id, &q)),
                Err(e) => error(400, e),
            }
        }
        ("GET", p) if p.starts_with("/api/v1/machines/") => {
            let Ok(id) = p["/api/v1/machines/".len()..].parse::<NodeId>() else {
                return error(400, "bad node ID");
            };
            match hub.machine(&id) {
                Some(mut m) => {
                    m.summary.this_node = id == viewer;
                    reply(200, &m)
                }
                None => error(404, "no such machine"),
            }
        }
        ("GET", "/api/v1/events") => match serde_urlencoded::from_str::<EventQuery>(query) {
            // ponytail: read on the connection's task, like history
            Ok(q) => match store.events(&q) {
                Ok(found) => reply(200, &found),
                Err(e) => error(400, &e),
            },
            Err(e) => error(400, &e.to_string()),
        },
        ("GET", "/api/v1/alerts") => {
            let alerts = alerts.lock().unwrap();
            reply(
                200,
                &json!({
                    "rules": alerts.rules(),
                    "firing": alerts.firing(|id| hub.name_of(id)),
                    "red": alerts.reds(|id| hub.name_of(id)),
                }),
            )
        }
        ("POST", "/api/v1/pairing/code") => {
            let (code, ttl) = window.open();
            tracing::info!(agent = %viewer.short(), "pairing window open for {} s", ttl.as_secs());
            reply(
                200,
                &json!({ "code": code, "expires_in_s": ttl.as_secs(), "host": host_name }),
            )
        }
        ("STREAM", "/api/v1/stream") => {
            let list = query
                .split('&')
                .find_map(|kv| kv.strip_prefix("machines="))
                .filter(|l| !l.is_empty());
            match list {
                None => Answer::Stream(None),
                Some(l) => match l.split(',').map(str::parse).collect() {
                    Ok(set) => Answer::Stream(Some(set)),
                    Err(_) => error(400, "bad node ID"),
                },
            }
        }
        _ => error(403, "not part of the relayed fleet view"),
    }
}
