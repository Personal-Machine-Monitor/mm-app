//! `fleet.toml`: the fleet you want, applied like a config file (ADR 0014). This file decides
//! what an entry means for the machine applying it; `api` executes the result.
//!
//! On the machine applying the file:
//! - its own entry sets its role and display name;
//! - if it reports (agent/both), it reports to every host/both entry;
//! - if it hosts (host/both), it accepts reports from every agent/both entry.

use std::collections::BTreeSet;

use anyhow::{Result, bail};
use serde::{Deserialize, Serialize};

use crate::config::Role;
use crate::pairing::{NodeId, Peer, PeerRole, Peers};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct FleetFile {
    #[serde(default, rename = "machine")]
    pub machines: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, utoipa::ToSchema)]
pub struct Entry {
    pub name: String,
    /// Full node ID, 64 hex digits (`mm-core peers` shows short ones; `fleet export` writes full).
    pub id: String,
    pub role: Role,
    /// `host[:port]`, for hosts on networks where discovery doesn't reach.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<String>,
}

/// A pin this machine should have.
#[derive(Debug, Clone, PartialEq)]
pub struct Want {
    pub id: NodeId,
    pub role: PeerRole,
    pub name: String,
    pub addr: Option<String>,
}

#[derive(Debug)]
pub struct Plan {
    pub me: Entry,
    pub wants: Vec<Want>,
    /// Pairings on this machine that the file doesn't list.
    pub extras: Vec<Peer>,
}

impl FleetFile {
    pub fn parse(text: &str) -> Result<Self> {
        Ok(toml::from_str(text)?)
    }

    pub fn to_toml(&self) -> Result<String> {
        Ok(toml::to_string(self)?)
    }
}

/// Works out what `file` means for this machine. Errors on bad or duplicate IDs, and when this
/// machine isn't listed (with the entry to add).
pub fn plan(
    file: &FleetFile,
    me: &NodeId,
    my_name: &str,
    peers: &Peers,
    default_port: u16,
) -> Result<Plan> {
    let mut ids = BTreeSet::new();
    let mut entries = Vec::new();
    for e in &file.machines {
        let Ok(id) = e.id.trim().parse::<NodeId>() else {
            bail!(
                "{:?} has id {:?}: use the full 64-digit ID (`mm-core fleet export` writes them)",
                e.name,
                e.id
            );
        };
        if !ids.insert(id) {
            bail!("{} is listed twice", id.short());
        }
        entries.push((id, e));
    }
    let Some((_, mine)) = entries.iter().find(|(id, _)| id == me) else {
        bail!(
            "this machine isn't in the fleet file. Add it:\n\n[[machine]]\nname = \"{my_name}\"\nid = \"{me}\"\nrole = \"agent\""
        );
    };
    let me_entry = (*mine).clone();
    let mut wants = Vec::new();
    for (id, e) in entries.iter().filter(|(id, _)| id != me) {
        if me_entry.role.reports() && e.role.hosts() {
            let addr = e.address.as_deref().map(|a| with_port(a, default_port));
            wants.push(Want {
                id: *id,
                role: PeerRole::Host,
                name: e.name.clone(),
                addr,
            });
        }
        if me_entry.role.hosts() && e.role.reports() {
            wants.push(Want {
                id: *id,
                role: PeerRole::Agent,
                name: e.name.clone(),
                addr: None,
            });
        }
    }
    let extras = peers
        .list()
        .into_iter()
        .filter(|p| !ids.contains(&p.id))
        .collect();
    Ok(Plan {
        me: me_entry,
        wants,
        extras,
    })
}

impl Plan {
    /// Wanted pins this machine doesn't have yet.
    pub fn missing<'a>(&'a self, peers: &Peers) -> Vec<&'a Want> {
        self.wants
            .iter()
            .filter(|w| !peers.is_pinned(&w.id, w.role))
            .collect()
    }
}

/// `192.168.0.50` → `192.168.0.50:47470`; leaves an explicit port (or an IPv6 literal with one) alone.
fn with_port(addr: &str, port: u16) -> String {
    if addr.parse::<std::net::SocketAddr>().is_ok()
        || (addr.matches(':').count() == 1 && !addr.starts_with('['))
    {
        addr.to_string()
    } else if addr.contains(':') && !addr.starts_with('[') {
        format!("[{addr}]:{port}")
    } else {
        format!("{addr}:{port}")
    }
}

/// The fleet as this machine sees it: itself plus its pairings. A peer's role is what it
/// reported (if it reports here), else inferred from the pairing.
pub fn export(
    me: &NodeId,
    my_name: &str,
    my_role: Role,
    peers: &Peers,
    reported: impl Fn(&NodeId) -> Option<Role>,
) -> FleetFile {
    let mut machines = vec![Entry {
        name: my_name.into(),
        id: me.to_string(),
        role: my_role,
        address: None,
    }];
    for p in peers.list() {
        let inferred = match (p.is(PeerRole::Host), p.is(PeerRole::Agent)) {
            (true, true) => Role::Both,
            (true, false) => Role::Host,
            _ => Role::Agent,
        };
        let address = p.is(PeerRole::Host).then(|| p.last_addr.clone()).flatten();
        machines.push(Entry {
            name: p.name.clone(),
            id: p.id.to_string(),
            role: reported(&p.id).unwrap_or(inferred),
            address,
        });
    }
    FleetFile { machines }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::Identity;

    fn peers(name: &str) -> Peers {
        let dir = std::env::temp_dir().join(format!("mm-fleetfile-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        Peers::load(&dir).unwrap()
    }

    fn entry(id: NodeId, name: &str, role: Role) -> Entry {
        Entry {
            name: name.into(),
            id: id.to_string(),
            role,
            address: None,
        }
    }

    #[test]
    fn what_each_role_pins() {
        let (mac, server, pc) = (
            Identity::ephemeral().id,
            Identity::ephemeral().id,
            Identity::ephemeral().id,
        );
        let mut file = FleetFile {
            machines: vec![
                entry(mac, "Mac", Role::Both),
                entry(server, "server", Role::Both),
                entry(pc, "PC", Role::Agent),
            ],
        };
        file.machines[1].address = Some("192.168.0.50".into());
        let p = peers("roles");

        let on_mac = plan(&file, &mac, "Mac", &p, 47470).unwrap();
        let got: BTreeSet<_> = on_mac
            .wants
            .iter()
            .map(|w| (w.name.as_str(), w.role))
            .collect();
        assert_eq!(
            got,
            [
                ("PC", PeerRole::Agent),
                ("server", PeerRole::Agent),
                ("server", PeerRole::Host)
            ]
            .into()
        );
        assert_eq!(
            on_mac
                .wants
                .iter()
                .find(|w| w.role == PeerRole::Host)
                .unwrap()
                .addr
                .as_deref(),
            Some("192.168.0.50:47470")
        );

        let on_pc = plan(&file, &pc, "PC", &p, 47470).unwrap();
        let got: BTreeSet<_> = on_pc
            .wants
            .iter()
            .map(|w| (w.name.as_str(), w.role))
            .collect();
        assert_eq!(
            got,
            [("Mac", PeerRole::Host), ("server", PeerRole::Host)].into(),
            "an agent reports to every host, accepts nobody"
        );
    }

    #[test]
    fn rejects_files_it_cannot_apply_safely() {
        let (me, other) = (Identity::ephemeral().id, Identity::ephemeral().id);
        let p = peers("reject");
        let not_listed = FleetFile {
            machines: vec![entry(other, "x", Role::Host)],
        };
        let err = plan(&not_listed, &me, "Mac", &p, 1)
            .unwrap_err()
            .to_string();
        assert!(
            err.contains(&me.to_string()),
            "the error gives the entry to add: {err}"
        );
        let short = FleetFile {
            machines: vec![
                entry(me, "me", Role::Both),
                Entry {
                    id: other.short(),
                    ..entry(other, "x", Role::Agent)
                },
            ],
        };
        assert!(
            plan(&short, &me, "Mac", &p, 1).is_err(),
            "short IDs could collide"
        );
        let twice = FleetFile {
            machines: vec![
                entry(me, "me", Role::Both),
                entry(other, "x", Role::Agent),
                entry(other, "y", Role::Host),
            ],
        };
        assert!(plan(&twice, &me, "Mac", &p, 1).is_err());
    }

    #[test]
    fn missing_and_extras_follow_current_pins() {
        let (me, a, stray) = (
            Identity::ephemeral().id,
            Identity::ephemeral().id,
            Identity::ephemeral().id,
        );
        let p = peers("drift");
        p.pin(stray, PeerRole::Agent, "stray".into(), None).unwrap();
        let file = FleetFile {
            machines: vec![entry(me, "me", Role::Host), entry(a, "a", Role::Agent)],
        };
        let plan1 = plan(&file, &me, "me", &p, 1).unwrap();
        assert_eq!(plan1.missing(&p).len(), 1);
        assert_eq!(
            plan1
                .extras
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec!["stray"]
        );
        p.pin(a, PeerRole::Agent, "a".into(), None).unwrap();
        assert!(
            plan(&file, &me, "me", &p, 1)
                .unwrap()
                .missing(&p)
                .is_empty(),
            "applying twice changes nothing"
        );
    }

    #[test]
    fn export_round_trips_through_toml() {
        let (me, host) = (Identity::ephemeral().id, Identity::ephemeral().id);
        let p = peers("export");
        p.pin(
            host,
            PeerRole::Host,
            "server".into(),
            Some("192.168.0.50:47470".into()),
        )
        .unwrap();
        let file = export(&me, "PC", Role::Agent, &p, |_| None);
        let text = file.to_toml().unwrap();
        assert!(
            text.contains("[[machine]]") && text.contains("192.168.0.50:47470"),
            "{text}"
        );
        assert_eq!(FleetFile::parse(&text).unwrap(), file);
        assert_eq!(file.machines[1].role, Role::Host);
    }
}
