//! mDNS (docs/architecture.md §5, §12): hosts advertise `_mmhost._tcp`, agents browse for it.
//! Discovery only supplies addresses. Trust still comes from pairing: an agent dials a
//! discovered address only for a host it has pinned, and the TLS pin decides, so a spoofed
//! advertisement can at worst cause a failed connection.

use std::net::Ipv4Addr;
use std::sync::Arc;

use anyhow::Result;
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use crate::app::name::MDNS_SERVICE;
use crate::pairing::NodeId;
use crate::transport::publisher::{Discovered, Publisher};

/// Starts the responder; `None` (and a warning) if this network stack won't allow it. Manual
/// `address[:port]` pairing still works then.
pub fn daemon() -> Option<ServiceDaemon> {
    ServiceDaemon::new()
        .map_err(|e| warn!("mDNS unavailable, discovery off (pair by address instead): {e}"))
        .ok()
}

pub fn advertise(daemon: &ServiceDaemon, me: &NodeId, name: &str, port: u16) -> Result<()> {
    let id = me.to_string();
    // A host name of our own, never the machine's (`office-mac.local`): the OS's mDNS responder
    // owns that one, and a second responder claiming it makes macOS rename the computer.
    let host = format!("mm-{}.local.", &id[..8]);
    let props = [("v", "1"), ("id", id.as_str()), ("name", name)];
    let info = ServiceInfo::new(
        MDNS_SERVICE,
        &format!("{name} ({})", me.short()),
        &host,
        "",
        port,
        &props[..],
    )?
    .enable_addr_auto();
    daemon.register(info)?;
    info!(port, "advertising this host on the LAN");
    Ok(())
}

/// Feeds hosts seen on the LAN to the publisher until `cancel`.
pub async fn browse(
    daemon: ServiceDaemon,
    me: NodeId,
    publisher: Arc<Publisher>,
    cancel: CancellationToken,
) {
    let events = match daemon.browse(MDNS_SERVICE) {
        Ok(rx) => rx,
        Err(e) => return warn!("can't browse for hosts: {e}"),
    };
    loop {
        let event = tokio::select! {
            _ = cancel.cancelled() => break,
            e = events.recv_async() => match e { Ok(e) => e, Err(_) => break },
        };
        let ServiceEvent::ServiceResolved(s) = event else {
            continue;
        };
        let Some(id) = s
            .get_property_val_str("id")
            .and_then(|v| v.parse::<NodeId>().ok())
        else {
            continue;
        };
        if id == me {
            continue; // this node, when it's both host and agent
        }
        let Some(ip) = best_v4(s.get_addresses_v4()) else {
            continue;
        };
        let name = s
            .get_property_val_str("name")
            .unwrap_or(s.get_hostname())
            .to_string();
        let addr = format!("{ip}:{}", s.get_port());
        debug!(host = %name, %addr, "found host on the LAN");
        publisher.set_discovered(Discovered {
            id,
            short_id: id.short(),
            name,
            addr,
        });
    }
    let _ = daemon.stop_browse(MDNS_SERVICE);
}

/// A LAN address first; then link-local (169.254.x.x, one segment only); loopback last (it is
/// only right when host and agent share a machine, and then it's the only address heard).
fn best_v4(addrs: std::collections::HashSet<Ipv4Addr>) -> Option<Ipv4Addr> {
    let mut v: Vec<_> = addrs.into_iter().collect();
    v.sort_by_key(|ip| (ip.is_loopback(), ip.is_link_local(), *ip));
    v.first().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_lan_addresses_over_link_local() {
        let addrs = ["127.0.0.1", "169.254.3.4", "192.168.0.50"]
            .iter()
            .map(|a| a.parse().unwrap())
            .collect();
        assert_eq!(best_v4(addrs), Some("192.168.0.50".parse().unwrap()));
        assert_eq!(best_v4(Default::default()), None);
    }
}
