//! Agent↔host connections. The only module that sees protobuf (docs/architecture.md §1).

pub mod fleet;
pub mod leases;
pub mod pair;
pub mod publisher;
pub mod receiver;
pub mod tls;
pub mod view;
pub mod wire;

use std::time::Duration;

use tokio::net::TcpStream;
use tokio_tungstenite::WebSocketStream;

/// Both directions of a connection: an agent's dialled stream or a host's accepted one.
pub type Ws = WebSocketStream<tokio_rustls::TlsStream<TcpStream>>;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Liveness: a ping every 15 s, and three missed in a row means the other side is gone.
pub const PING_EVERY: Duration = Duration::from_secs(15);
pub const SILENT_LIMIT: Duration = Duration::from_secs(45);

/// Largest message the agent port accepts. A snapshot of a busy machine is tens of KB; the
/// library default (64 MB) would let a stranger with a pairing window open use far more memory
/// than mm-core's whole budget.
pub fn ws_limits() -> tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
    const MAX: usize = 1024 * 1024;
    tokio_tungstenite::tungstenite::protocol::WebSocketConfig::default()
        .max_message_size(Some(MAX))
        .max_frame_size(Some(MAX))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use futures_util::{SinkExt, StreamExt};
    use tokio_rustls::TlsConnector;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_util::sync::CancellationToken;

    use super::leases::Leases;
    use super::pair::pair_with_host;
    use super::publisher::Publisher;
    use super::receiver::Receiver;
    use super::tls::{Expect, client_config, peer_id, server_name};
    use crate::collect::{Batch, Kind, MachineInfo, MetricDesc, Sample, now_ms};
    use crate::hub::Hub;
    use crate::pairing::spake::{Exchange, Side, Window};
    use crate::pairing::{Identity, PeerRole, Peers};

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mm-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    async fn wait_for(what: &str, mut cond: impl FnMut() -> bool) {
        let start = Instant::now();
        while !cond() {
            assert!(
                start.elapsed() < Duration::from_secs(10),
                "timed out waiting for {what}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    struct Host {
        me: Arc<Identity>,
        peers: Peers,
        window: Arc<Window>,
        hub: Arc<Hub>,
        store: Arc<crate::store::Store>,
        addr: String,
    }

    async fn start_host(name: &str) -> Host {
        let dir = temp(name);
        let me = Arc::new(Identity::load_or_create(&dir).unwrap());
        let peers = Peers::load(&dir).unwrap();
        let window = Arc::new(Window::default());
        let store = crate::store::Store::new(&dir, crate::store::KEEP_DAYS_DEFAULT);
        let hub = Hub::new(
            me.id,
            "host".into(),
            Leases::new().0,
            MachineInfo::default(),
            vec![],
        );
        let receiver = Arc::new(Receiver {
            me: me.clone(),
            name: "host".into(),
            peers: peers.clone(),
            window: window.clone(),
            hub: hub.clone(),
            store: store.clone(),
            alerts: Arc::new(std::sync::Mutex::new(crate::alerts::Alerts::new(vec![], 0))),
        });
        let (addr, serve) = receiver.bind("127.0.0.1:0".parse().unwrap()).await.unwrap();
        tokio::spawn(serve);
        Host {
            me,
            peers,
            window,
            hub,
            store,
            addr: addr.to_string(),
        }
    }

    #[tokio::test]
    async fn pair_connect_go_live_and_revoke() {
        let host = start_host("e2e-host").await;
        let dir = temp("e2e-agent");
        let agent = Arc::new(Identity::load_or_create(&dir).unwrap());
        let agent_peers = Peers::load(&dir).unwrap();

        let (code, _) = host.window.open();
        let wrong = if code == "000000" { "111111" } else { "000000" };
        assert!(
            pair_with_host(&agent, &agent_peers, &host.addr, wrong, "agent")
                .await
                .is_err()
        );
        assert!(agent_peers.list().is_empty() && !host.peers.is_pinned(&agent.id, PeerRole::Agent));

        let paired = pair_with_host(&agent, &agent_peers, &host.addr, &code, "agent")
            .await
            .unwrap();
        assert_eq!((paired.id, paired.name.as_str()), (host.me.id, "host"));
        assert_eq!(host.peers.get(&agent.id).unwrap().name, "agent");
        assert!(!host.window.is_open(), "a code pairs one agent");

        let descs =
            vec![MetricDesc::new("cpu.usage", "CPU", "%", Kind::Gauge, "cpu").range(0.0, 100.0)];
        let (leases, live) = Leases::new();
        let publisher = Publisher::new(
            agent.clone(),
            agent_peers.clone(),
            leases.clone(),
            MachineInfo {
                hostname: "agent".into(),
                ..Default::default()
            },
            descs,
            crate::events::Events::new(),
        );
        publisher.publish(&Batch {
            ts_ms: now_ms(),
            samples: vec![Sample::new("cpu.usage", 42.0)],
        });
        let cancel = CancellationToken::new();
        tokio::spawn(publisher.clone().run(cancel.clone()));
        tokio::spawn(leases.clone().run(cancel.clone()));

        let hub = host.hub.clone();
        wait_for("the agent's snapshot", || {
            hub.machine(&agent.id)
                .is_some_and(|m| m.summary.online && m.summary.headline.cpu_pct == Some(42.0))
        })
        .await;

        let mut viewer = hub.watch(Some([agent.id].into()));
        wait_for("live mode on the agent", || *live.borrow()).await;
        publisher.publish(&Batch {
            ts_ms: now_ms(),
            samples: vec![Sample::new("cpu.usage", 80.0)],
        });
        let update = tokio::time::timeout(Duration::from_secs(5), viewer.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!((update.machine, update.samples[0].value), (agent.id, 80.0));
        drop(viewer);

        host.peers.remove(&agent.id).unwrap();
        wait_for("the revoked agent to disappear", || {
            hub.machine(&agent.id).is_none()
        })
        .await;
        tokio::time::sleep(Duration::from_millis(1500)).await; // the agent retries, and is refused at TLS
        assert!(hub.machine(&agent.id).is_none());
        cancel.cancel();
    }

    /// A guesser that reads the host's tag and hangs up must still use up an attempt.
    #[tokio::test]
    async fn hanging_up_mid_exchange_counts_as_a_failed_attempt() {
        let host = start_host("hangup-host").await;
        let (code, _) = host.window.open();
        let guesser = Identity::ephemeral();
        for _ in 0..3 {
            let tcp = tokio::net::TcpStream::connect(&host.addr).await.unwrap();
            let tls = TlsConnector::from(client_config(&guesser, Expect::Pairing).unwrap())
                .connect(server_name(), tcp)
                .await
                .unwrap();
            let host_id = peer_id(tls.get_ref().1).unwrap();
            let (mut ws, _) = tokio_tungstenite::client_async(
                "ws://mm-node/v1/pair",
                tokio_rustls::TlsStream::from(tls),
            )
            .await
            .unwrap();
            let guess = if code == "123456" { "654321" } else { "123456" };
            ws.send(Message::Binary(
                Exchange::start(Side::Agent, guess, &guesser.id, &host_id)
                    .msg
                    .into(),
            ))
            .await
            .unwrap();
            let _spake = ws.next().await;
            let _host_tag = ws.next().await;
            drop(ws); // hang up instead of sending a tag
        }
        let window = host.window.clone();
        wait_for("the code to be voided", || !window.is_open()).await;
    }

    /// A stranger let through TLS by an open window can't send the host huge messages.
    #[tokio::test]
    async fn the_agent_port_refuses_oversized_messages() {
        let host = start_host("big-host").await;
        host.window.open();
        let stranger = Identity::ephemeral();
        let tcp = tokio::net::TcpStream::connect(&host.addr).await.unwrap();
        let tls = TlsConnector::from(client_config(&stranger, Expect::Pairing).unwrap())
            .connect(server_name(), tcp)
            .await
            .unwrap();
        let (mut ws, _) = tokio_tungstenite::client_async(
            "ws://mm-node/v1/pair",
            tokio_rustls::TlsStream::from(tls),
        )
        .await
        .unwrap();
        let _ = ws
            .send(Message::Binary(vec![0u8; 2 * 1024 * 1024].into()))
            .await;
        let reply = tokio::time::timeout(Duration::from_secs(5), ws.next())
            .await
            .unwrap();
        assert!(
            !matches!(reply, Some(Ok(Message::Binary(_)))),
            "the host answered a 2 MB message: {reply:?}"
        );
        assert!(host.window.is_open(), "a refused message isn't a try");
    }

    /// ADR 0015: an agent reads the fleet view through its host, and only that.
    #[tokio::test]
    async fn an_agent_views_the_fleet_through_its_host() {
        let host = start_host("view-host").await;
        let dir = temp("view-agent");
        let agent = Arc::new(Identity::load_or_create(&dir).unwrap());
        let agent_peers = Peers::load(&dir).unwrap();
        let (code, _) = host.window.open();
        pair_with_host(&agent, &agent_peers, &host.addr, &code, "agent")
            .await
            .unwrap();

        let descs = vec![MetricDesc::new("cpu.usage", "CPU", "%", Kind::Gauge, "cpu")];
        let (leases, live) = Leases::new();
        // sent before any host is connected: kept, then delivered once the host says 1.3
        let events = crate::events::Events::new();
        events.emit(crate::events::Event {
            ts_ms: now_ms(),
            source: "backup".into(),
            severity: crate::events::Severity::Error,
            title: "Nightly backup".into(),
            message: "disk full".into(),
            fields: Default::default(),
            origin: crate::events::Origin::Local,
            suppressed: 0,
        });
        let publisher = Publisher::new(
            agent.clone(),
            agent_peers,
            leases.clone(),
            MachineInfo {
                hostname: "agent".into(),
                ..Default::default()
            },
            descs,
            events,
        );
        publisher.publish(&Batch {
            ts_ms: now_ms(),
            samples: vec![Sample::new("cpu.usage", 42.0)],
        });
        let cancel = CancellationToken::new();
        tokio::spawn(publisher.clone().run(cancel.clone()));
        tokio::spawn(leases.clone().run(cancel.clone()));

        // the relay is up once the host's Welcome (1.2) arrives
        let start = Instant::now();
        let (status, body) = loop {
            match publisher.view("GET", "/api/v1/machines".into()).await {
                Ok(r) => break r,
                Err(_) if start.elapsed() < Duration::from_secs(10) => {
                    tokio::time::sleep(Duration::from_millis(50)).await
                }
                Err(e) => panic!("no relay: {e:#}"),
            }
        };
        assert_eq!(status, 200);
        let list: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let me = list
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["id"] == agent.id.to_string())
            .expect("the agent is in its host's fleet");
        assert_eq!(me["this_node"], true, "marked relative to the viewer");

        let (status, body) = publisher
            .view("GET", format!("/api/v1/machines/{}", agent.id))
            .await
            .unwrap();
        assert_eq!(status, 200);
        let detail: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(detail["latest"][0]["value"], 42.0);

        // history is relayed too, and its query is checked on the host
        let history =
            |q: &str| publisher.view("GET", format!("/api/v1/machines/{}/history?{q}", agent.id));
        let (status, body) = history("metric=cpu.usage&from=0&to=60000").await.unwrap();
        assert_eq!(status, 200);
        let h: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(h["tier"], "raw");
        assert_eq!(history("metric=../x&from=0&to=1").await.unwrap().0, 400);
        // no ID between the two ends: a 400, not a panic on the host
        let (status, _) = publisher
            .view("GET", "/api/v1/machines/history".into())
            .await
            .unwrap();
        assert_eq!(status, 400);

        // the buffered event reached the host's store, and is searchable through the relay
        let store = host.store.clone();
        wait_for("the agent's event on the host", || {
            !store.events(&Default::default()).unwrap().is_empty()
        })
        .await;
        let (status, body) = publisher
            .view("GET", "/api/v1/events?q=disk%20full&severity=error".into())
            .await
            .unwrap();
        assert_eq!(status, 200);
        let found: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(found[0]["machine"], agent.id.to_string());
        assert_eq!(found[0]["title"], "Nightly backup");

        // settings, roles and revokes are never relayed
        for (method, path) in [
            ("PUT", "/api/v1/self/role"),
            ("DELETE", "/api/v1/pairing/x"),
        ] {
            assert_eq!(publisher.view(method, path.into()).await.unwrap().0, 403);
        }

        let (status, body) = publisher
            .view("POST", "/api/v1/pairing/code".into())
            .await
            .unwrap();
        assert_eq!(status, 200);
        assert!(
            host.window.is_open(),
            "Add a machine opens the host's window"
        );
        let pc: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(pc["host"], "host");

        // a relayed stream makes the agent live and carries its updates
        let mut updates = publisher
            .view_stream(format!("/api/v1/stream?machines={}", agent.id))
            .unwrap();
        wait_for("live mode on the agent", || *live.borrow()).await;
        publisher.publish(&Batch {
            ts_ms: now_ms(),
            samples: vec![Sample::new("cpu.usage", 80.0)],
        });
        let update = tokio::time::timeout(Duration::from_secs(5), updates.recv())
            .await
            .unwrap()
            .unwrap();
        let update: serde_json::Value = serde_json::from_slice(&update).unwrap();
        assert_eq!(update["samples"][0]["value"], 80.0);
        cancel.cancel();
    }
}
