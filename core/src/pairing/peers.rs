//! Pinned peers: one `peers/<node_id>.json` per paired machine. Revoking deletes the file.
//! The node ID is the hash of the peer's certificate, so the ID itself is the pin.
//!
//! Two machines can be paired in both directions (each the other's host, as with two hosts that
//! report to each other), so a peer holds a set of roles, and pairing adds to it.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use super::NodeId;
use crate::collect::now_ms;

/// What the peer is to this node.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, utoipa::ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum PeerRole {
    /// We report to it.
    Host,
    /// It reports to us.
    Agent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Peer {
    #[schema(value_type = String)]
    pub id: NodeId,
    /// `host`: we report to it. `agent`: it reports to us. Both when paired both ways.
    #[serde(default)]
    pub roles: BTreeSet<PeerRole>,
    /// Display name, taken from the peer's hostname at pairing; the user may rename it.
    pub name: String,
    /// Where we last reached a host (agents use it before falling back to discovery).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_addr: Option<String>,
    pub paired_at_ms: i64,
    /// Files written before two-way pairing held a single role.
    #[serde(default, rename = "role", skip_serializing)]
    #[schema(ignore)]
    legacy_role: Option<PeerRole>,
}

impl Peer {
    pub fn is(&self, role: PeerRole) -> bool {
        self.roles.contains(&role)
    }
}

const REVOKED_FILE: &str = "revoked.txt";

/// Cheap to clone; every clone sees the same peers.
#[derive(Clone)]
pub struct Peers {
    dir: PathBuf,
    map: Arc<RwLock<BTreeMap<NodeId, Peer>>>,
    /// Machines revoked here, with when. Fleet messages (ADR 0012) never re-add these; only
    /// pairing again with a code does. Kept in `peers/revoked.txt`, one `<id> <ms>` per line.
    revoked: Arc<RwLock<BTreeMap<NodeId, i64>>>,
    changed: Arc<watch::Sender<()>>,
}

impl Peers {
    pub fn load(data_dir: &Path) -> Result<Self> {
        let dir = data_dir.join("peers");
        fs::create_dir_all(&dir).with_context(|| format!("can't create {}", dir.display()))?;
        let mut map = BTreeMap::new();
        for entry in fs::read_dir(&dir)? {
            let path = entry?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            match fs::read(&path)
                .map_err(anyhow::Error::from)
                .and_then(|b| Ok(serde_json::from_slice::<Peer>(&b)?))
            {
                Ok(mut peer) => {
                    peer.roles.extend(peer.legacy_role.take());
                    map.insert(peer.id, peer);
                }
                Err(e) => tracing::warn!("ignoring unreadable peer file {}: {e:#}", path.display()),
            }
        }
        let revoked = fs::read_to_string(dir.join(REVOKED_FILE))
            .unwrap_or_default()
            .lines()
            .filter_map(|l| {
                let (id, ms) = l.split_once(' ')?;
                Some((id.parse().ok()?, ms.trim().parse().ok()?))
            })
            .collect::<BTreeMap<NodeId, i64>>();
        // a revoke whose peer file couldn't be deleted still holds
        map.retain(|id, _| !revoked.contains_key(id));
        Ok(Self {
            dir,
            map: Arc::new(RwLock::new(map)),
            revoked: Arc::new(RwLock::new(revoked)),
            changed: Arc::new(watch::channel(()).0),
        })
    }

    pub fn get(&self, id: &NodeId) -> Option<Peer> {
        self.map.read().unwrap().get(id).cloned()
    }

    pub fn is_pinned(&self, id: &NodeId, role: PeerRole) -> bool {
        self.get(id).is_some_and(|p| p.is(role))
    }

    pub fn list(&self) -> Vec<Peer> {
        self.map.read().unwrap().values().cloned().collect()
    }

    pub fn of_role(&self, role: PeerRole) -> Vec<Peer> {
        self.list().into_iter().filter(|p| p.is(role)).collect()
    }

    /// Records a completed pairing: adds `role` to the peer (creating it if new), keeping any
    /// role it already had, so pairing the other way round never undoes the first pairing.
    pub fn pin(
        &self,
        id: NodeId,
        role: PeerRole,
        name: String,
        last_addr: Option<String>,
    ) -> Result<Peer> {
        let name = clean_name(&name);
        let mut peer = self.get(&id).unwrap_or_else(|| Peer {
            id,
            roles: BTreeSet::new(),
            name: name.clone(),
            last_addr: None,
            paired_at_ms: now_ms(),
            legacy_role: None,
        });
        peer.roles.insert(role);
        peer.name = name;
        if last_addr.is_some() {
            peer.last_addr = last_addr;
        }
        // pairing with a code is the user's explicit word, and overrides an earlier revoke
        if self.revoked.write().unwrap().remove(&id).is_some() {
            self.save_revoked()?;
        }
        self.put(peer.clone())?;
        Ok(peer)
    }

    /// A pin learned from the fleet rather than from a code. Refused for machines revoked here.
    /// Returns whether anything changed.
    pub fn adopt(
        &self,
        id: NodeId,
        role: PeerRole,
        name: String,
        last_addr: Option<String>,
    ) -> Result<bool> {
        if self.is_revoked(&id) || self.is_pinned(&id, role) {
            return Ok(false);
        }
        let name = clean_name(&name);
        let mut peer = self.get(&id).unwrap_or_else(|| Peer {
            id,
            roles: BTreeSet::new(),
            name: name.clone(),
            last_addr: None,
            paired_at_ms: now_ms(),
            legacy_role: None,
        });
        peer.roles.insert(role);
        if peer.last_addr.is_none() {
            peer.last_addr = last_addr;
        }
        self.put(peer)?;
        Ok(true)
    }

    pub fn is_revoked(&self, id: &NodeId) -> bool {
        self.revoked.read().unwrap().contains_key(id)
    }

    fn save_revoked(&self) -> Result<()> {
        let text: String = self
            .revoked
            .read()
            .unwrap()
            .iter()
            .map(|(id, ms)| format!("{id} {ms}\n"))
            .collect();
        let path = self.dir.join(REVOKED_FILE);
        fs::write(path.with_extension("tmp"), text)?;
        fs::rename(path.with_extension("tmp"), path)?;
        Ok(())
    }

    /// Saves a peer as given. Written to a temporary file and renamed, so a crash can't leave
    /// half a pin behind.
    pub fn put(&self, peer: Peer) -> Result<()> {
        let path = self.path(&peer.id);
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&peer)?)?;
        fs::rename(&tmp, &path)?;
        self.map.write().unwrap().insert(peer.id, peer);
        self.changed.send_replace(());
        Ok(())
    }

    /// The name a paired machine says it goes by now, kept so it shows while it's offline too.
    /// None (and nothing changed) for an empty name or a machine that isn't paired.
    pub fn rename(&self, id: &NodeId, name: &str) -> Option<String> {
        let name = clean_name(name.trim());
        let mut peer = self.get(id)?;
        if name.trim().is_empty() {
            return None;
        }
        if peer.name != name {
            peer.name = name.clone();
            if let Err(e) = self.put(peer) {
                tracing::warn!("can't save a peer's new name: {e:#}");
            }
        }
        Some(name)
    }

    /// Revokes every pairing with this machine, in both directions; false if there was none.
    pub fn remove(&self, id: &NodeId) -> Result<bool> {
        if self.map.write().unwrap().remove(id).is_none() {
            return Ok(false);
        }
        // in force now, even if the disk then fails: connections to it close on this signal
        self.revoked.write().unwrap().insert(*id, now_ms());
        self.changed.send_replace(());
        // revoked.txt first: `load` drops a revoked peer even if its file stays behind
        self.save_revoked()?;
        fs::remove_file(self.path(id)).or_else(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                Ok(())
            } else {
                Err(e)
            }
        })?;
        Ok(true)
    }

    /// Fires whenever a peer is added, changed or removed.
    pub fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    fn path(&self, id: &NodeId) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }
}

/// Names arrive from other machines (pairing, fleet messages): no control characters, at most
/// 64 characters, the same rule as `mm-core name`.
fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::Identity;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mm-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn peers_persist_and_revoke() {
        let dir = temp("peers");
        let host = Identity::ephemeral().id;
        let peers = Peers::load(&dir).unwrap();
        let mut changes = peers.subscribe();
        peers
            .pin(
                host,
                PeerRole::Host,
                "mac".into(),
                Some("10.0.0.2:47470".into()),
            )
            .unwrap();
        assert!(changes.has_changed().unwrap());
        changes.mark_unchanged();

        let reloaded = Peers::load(&dir).unwrap();
        assert!(reloaded.is_pinned(&host, PeerRole::Host));
        assert!(
            !reloaded.is_pinned(&host, PeerRole::Agent),
            "pins are per role"
        );
        assert_eq!(reloaded.of_role(PeerRole::Host).len(), 1);

        assert!(peers.remove(&host).unwrap());
        assert!(changes.has_changed().unwrap());
        assert!(
            !Peers::load(&dir).unwrap().is_pinned(&host, PeerRole::Host),
            "revocation must delete the file"
        );
        assert!(!peers.remove(&host).unwrap());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn pairing_the_other_way_adds_a_role_instead_of_replacing() {
        let dir = temp("peers-both");
        let other = Identity::ephemeral().id;
        let peers = Peers::load(&dir).unwrap();
        peers
            .pin(other, PeerRole::Agent, "server".into(), None)
            .unwrap();
        peers
            .pin(
                other,
                PeerRole::Host,
                "server".into(),
                Some("10.0.0.3:47470".into()),
            )
            .unwrap();
        let reloaded = Peers::load(&dir).unwrap();
        assert!(
            reloaded.is_pinned(&other, PeerRole::Agent)
                && reloaded.is_pinned(&other, PeerRole::Host)
        );
        assert_eq!(
            reloaded.get(&other).unwrap().last_addr.as_deref(),
            Some("10.0.0.3:47470")
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_fleet_cannot_re_add_a_revoked_machine_but_a_code_can() {
        let dir = temp("peers-revoked");
        let id = Identity::ephemeral().id;
        let peers = Peers::load(&dir).unwrap();
        assert!(peers.adopt(id, PeerRole::Agent, "pc".into(), None).unwrap());
        assert!(
            !peers.adopt(id, PeerRole::Agent, "pc".into(), None).unwrap(),
            "already pinned"
        );
        let pin = fs::read(peers.path(&id)).unwrap();
        peers.remove(&id).unwrap();
        assert!(
            !peers.adopt(id, PeerRole::Agent, "pc".into(), None).unwrap(),
            "revoked here"
        );
        // a peer file left behind (say the delete failed) doesn't bring the pin back
        fs::write(peers.path(&id), pin).unwrap();
        assert!(Peers::load(&dir).unwrap().get(&id).is_none());
        assert!(
            Peers::load(&dir).unwrap().is_revoked(&id),
            "the revocation survives a restart"
        );
        peers.pin(id, PeerRole::Agent, "pc".into(), None).unwrap();
        assert!(
            !Peers::load(&dir).unwrap().is_revoked(&id),
            "pairing with a code clears it"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn files_from_before_two_way_pairing_still_load() {
        let dir = temp("peers-legacy");
        let id = Identity::ephemeral().id;
        fs::create_dir_all(dir.join("peers")).unwrap();
        let old = format!(r#"{{"id":"{id}","role":"host","name":"mac","paired_at_ms":1}}"#);
        fs::write(dir.join("peers").join(format!("{id}.json")), old).unwrap();
        assert!(Peers::load(&dir).unwrap().is_pinned(&id, PeerRole::Host));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_from_other_machines_lose_control_characters() {
        let peers = Peers::load(&temp("peer-names")).unwrap();
        let id = crate::pairing::Identity::ephemeral().id;
        let p = peers
            .pin(id, PeerRole::Agent, "evil\u{1b}[2Jbox".into(), None)
            .unwrap();
        assert_eq!(p.name, "evil[2Jbox");
    }
}
