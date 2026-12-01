//! Fleet pairing (ADR 0012): hosts paired with each other both ways are co-hosts, and a machine
//! paired with one co-host is paired with all of them. Every trust decision is in this file.
//!
//! - An agent adopts the co-hosts its own pinned host names in `Welcome` (or at pairing).
//! - A host adopts agents from a `Vouch`, and drops them on a `Revoke`, only when the sender is a
//!   co-host. A plain agent can't add or remove machines.
//! - Nothing here re-adds a machine revoked on this node (`Peers::adopt` refuses).

use anyhow::Result;
use tracing::{info, warn};

use crate::pairing::{NodeId, Peer, PeerRole, Peers};
use crate::proto as pb;

/// A co-host: we report to it and it reports to us.
pub fn is_cohost(peers: &Peers, id: &NodeId) -> bool {
    peers.is_pinned(id, PeerRole::Host) && peers.is_pinned(id, PeerRole::Agent)
}

/// This node's co-hosts, leaving out `except` (the machine the list is going to).
pub fn cohosts(peers: &Peers, except: &NodeId) -> Vec<pb::PeerRef> {
    peers
        .list()
        .iter()
        .filter(|p| p.id != *except && p.is(PeerRole::Host) && p.is(PeerRole::Agent))
        .map(to_ref)
        .collect()
}

/// Everything that reports to this node, leaving out `except`.
pub fn agents(peers: &Peers, except: &NodeId) -> Vec<pb::PeerRef> {
    peers
        .of_role(PeerRole::Agent)
        .iter()
        .filter(|p| p.id != *except)
        .map(to_ref)
        .collect()
}

fn to_ref(p: &Peer) -> pb::PeerRef {
    pb::PeerRef {
        id: p.id.to_string(),
        name: p.name.clone(),
        addr: p.last_addr.clone().unwrap_or_default(),
    }
}

/// Agent side: the co-hosts a pinned host told us about. Returns how many were new.
pub fn adopt_hosts(peers: &Peers, me: &NodeId, refs: &[pb::PeerRef]) -> Result<usize> {
    let mut added = 0;
    for r in refs {
        let Ok(id) = r.id.parse::<NodeId>() else {
            continue;
        };
        if id == *me {
            continue;
        }
        let addr = (!r.addr.is_empty()).then(|| r.addr.clone());
        if peers.adopt(id, PeerRole::Host, r.name.clone(), addr)? {
            info!(host = %r.name, id = %id.short(), "now also reporting to this fleet host");
            added += 1;
        }
    }
    Ok(added)
}

/// Host side: agents a co-host vouched for. Ignored (and logged) from anyone else.
pub fn adopt_agents(
    peers: &Peers,
    me: &NodeId,
    from: &NodeId,
    refs: &[pb::PeerRef],
) -> Result<usize> {
    if !is_cohost(peers, from) {
        warn!(from = %from.short(), "ignored a Vouch from a machine that isn't a co-host");
        return Ok(0);
    }
    let mut added = 0;
    for r in refs {
        let Ok(id) = r.id.parse::<NodeId>() else {
            continue;
        };
        if id != *me && peers.adopt(id, PeerRole::Agent, r.name.clone(), None)? {
            info!(agent = %r.name, id = %id.short(), via = %from.short(), "agent joined through the fleet");
            added += 1;
        }
    }
    Ok(added)
}

/// Host side: agents a co-host revoked. Never removes a co-host (no cascades) or this node.
/// Returns the machines removed, so the caller can drop them from the hub.
pub fn revoke(peers: &Peers, me: &NodeId, from: &NodeId, ids: &[String]) -> Result<Vec<NodeId>> {
    if !is_cohost(peers, from) {
        warn!(from = %from.short(), "ignored a Revoke from a machine that isn't a co-host");
        return Ok(vec![]);
    }
    let mut removed = vec![];
    for id in ids.iter().filter_map(|s| s.parse::<NodeId>().ok()) {
        if id == *me || is_cohost(peers, &id) || !peers.is_pinned(&id, PeerRole::Agent) {
            continue;
        }
        if peers.remove(&id)? {
            info!(id = %id.short(), via = %from.short(), "agent revoked through the fleet");
            removed.push(id);
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::Identity;

    fn peers(name: &str) -> Peers {
        let dir = std::env::temp_dir().join(format!("mm-fleet-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Peers::load(&dir).unwrap()
    }

    fn r(id: NodeId, name: &str) -> pb::PeerRef {
        pb::PeerRef {
            id: id.to_string(),
            name: name.into(),
            addr: String::new(),
        }
    }

    #[test]
    fn only_a_cohost_can_vouch_or_revoke() {
        let p = peers("vouch");
        let (me, cohost, plain, newcomer) = (
            Identity::ephemeral().id,
            Identity::ephemeral().id,
            Identity::ephemeral().id,
            Identity::ephemeral().id,
        );
        p.pin(cohost, PeerRole::Host, "server".into(), None)
            .unwrap();
        p.pin(cohost, PeerRole::Agent, "server".into(), None)
            .unwrap();
        p.pin(plain, PeerRole::Agent, "pc".into(), None).unwrap();

        assert_eq!(
            adopt_agents(&p, &me, &plain, &[r(newcomer, "x")]).unwrap(),
            0,
            "a plain agent can't add machines"
        );
        assert!(!p.is_pinned(&newcomer, PeerRole::Agent));
        assert_eq!(
            adopt_agents(&p, &me, &cohost, &[r(newcomer, "x"), r(me, "me")]).unwrap(),
            1
        );
        assert!(p.is_pinned(&newcomer, PeerRole::Agent));

        assert!(
            revoke(&p, &me, &plain, &[newcomer.to_string()])
                .unwrap()
                .is_empty(),
            "a plain agent can't revoke"
        );
        assert_eq!(
            revoke(&p, &me, &cohost, &[newcomer.to_string()]).unwrap(),
            vec![newcomer]
        );
        assert_eq!(
            adopt_agents(&p, &me, &cohost, &[r(newcomer, "x")]).unwrap(),
            0,
            "a stale vouch can't undo a revoke"
        );
    }

    #[test]
    fn a_revoke_never_cascades_to_cohosts() {
        let p = peers("cascade");
        let (me, a, b) = (
            Identity::ephemeral().id,
            Identity::ephemeral().id,
            Identity::ephemeral().id,
        );
        for id in [a, b] {
            p.pin(id, PeerRole::Host, "h".into(), None).unwrap();
            p.pin(id, PeerRole::Agent, "h".into(), None).unwrap();
        }
        assert!(revoke(&p, &me, &a, &[b.to_string()]).unwrap().is_empty());
        assert!(is_cohost(&p, &b));
    }

    #[test]
    fn agents_adopt_the_hosts_their_host_names() {
        let p = peers("hosts");
        let (me, other) = (Identity::ephemeral().id, Identity::ephemeral().id);
        let refs = [
            pb::PeerRef {
                id: other.to_string(),
                name: "server".into(),
                addr: "10.0.0.3:47470".into(),
            },
            r(me, "me"),
        ];
        assert_eq!(adopt_hosts(&p, &me, &refs).unwrap(), 1);
        assert_eq!(
            p.get(&other).unwrap().last_addr.as_deref(),
            Some("10.0.0.3:47470")
        );
        assert_eq!(adopt_hosts(&p, &me, &refs).unwrap(), 0);
        assert_eq!(
            cohosts(&p, &me),
            vec![],
            "an agent-only pin isn't a co-host"
        );
    }
}
