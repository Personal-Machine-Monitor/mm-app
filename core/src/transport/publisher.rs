//! Agent side: one long-lived connection per paired host (docs/architecture.md §2, §4).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot};
use tokio::time::{MissedTickBehavior, interval, interval_at, timeout};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message;
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::fleet;
use super::leases::Leases;
use super::tls::{Expect, client_config, server_name};
use super::wire::{self, Encoder, Value};
use super::{CONNECT_TIMEOUT, PING_EVERY, SILENT_LIMIT, Ws};
use crate::collect::{Batch, MachineInfo, MetricDesc, SeriesKey, now_ms};
use crate::events::Events;
use crate::pairing::{Identity, NodeId, PeerRole, Peers};
use crate::proto as pb;

/// A host seen on the LAN by mDNS.
#[derive(Debug, Clone, serde::Serialize, utoipa::ToSchema)]
pub struct Discovered {
    #[schema(value_type = String)]
    pub id: NodeId,
    pub short_id: String,
    pub name: String,
    pub addr: String,
}

/// How long a relayed request waits for the host's reply.
const VIEW_TIMEOUT: Duration = Duration::from_secs(10);

/// A local API call to relay to a host (ADR 0015).
enum ViewCall {
    Once {
        method: &'static str,
        path: String,
        reply: oneshot::Sender<(u16, Vec<u8>)>,
    },
    Stream {
        path: String,
        updates: mpsc::Sender<Vec<u8>>,
    },
}

const SNAPSHOT_EVERY: Duration = Duration::from_secs(5 * 60);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(60);

pub struct Publisher {
    me: Arc<Identity>,
    peers: Peers,
    leases: Arc<Leases>,
    info: MachineInfo,
    descs: Vec<MetricDesc>,
    /// Last value of every series, for snapshots.
    latest: Mutex<BTreeMap<SeriesKey, Value>>,
    batches: broadcast::Sender<Arc<Batch>>,
    /// Agents revoked here, to pass on to co-hosts (ADR 0012).
    revokes: broadcast::Sender<NodeId>,
    /// Hosts found by mDNS; their addresses are tried before the last one that worked.
    discovered: Mutex<HashMap<NodeId, Discovered>>,
    /// Connected hosts that answer relayed fleet-view requests (protocol 1.2).
    views: Mutex<HashMap<NodeId, mpsc::UnboundedSender<ViewCall>>>,
    events: Arc<Events>,
    /// The newest event each host has been sent, so a reconnect sends only what it missed.
    events_sent: Mutex<HashMap<NodeId, u64>>,
}

impl Publisher {
    pub fn new(
        me: Arc<Identity>,
        peers: Peers,
        leases: Arc<Leases>,
        info: MachineInfo,
        descs: Vec<MetricDesc>,
        events: Arc<Events>,
    ) -> Arc<Self> {
        Arc::new(Self {
            me,
            peers,
            leases,
            info,
            descs,
            latest: Mutex::new(BTreeMap::new()),
            batches: broadcast::channel(64).0,
            revokes: broadcast::channel(16).0,
            discovered: Mutex::new(HashMap::new()),
            views: Mutex::new(HashMap::new()),
            events,
            events_sent: Mutex::new(HashMap::new()),
        })
    }

    /// The scheduler's sink: one cycle to every connected host.
    pub fn publish(&self, batch: &Batch) {
        let mut latest = self.latest.lock().unwrap();
        for s in &batch.samples {
            latest.insert(s.key(), Value::from(s));
        }
        // so snapshots stop carrying them, and hosts forget them too
        crate::collect::forget_gone(&mut latest, &batch.samples);
        drop(latest);
        let _ = self.batches.send(Arc::new(batch.clone())); // no receivers just means no hosts yet
    }

    pub fn set_discovered(&self, host: Discovered) {
        self.discovered.lock().unwrap().insert(host.id, host);
    }

    pub fn discovered_hosts(&self) -> Vec<Discovered> {
        self.discovered.lock().unwrap().values().cloned().collect()
    }

    /// Relays a request to the first connected host that speaks 1.2. `Err` means none answered.
    pub async fn view(&self, method: &'static str, path: String) -> Result<(u16, Vec<u8>)> {
        let (reply, answer) = oneshot::channel();
        self.view_host()?
            .send(ViewCall::Once {
                method,
                path,
                reply,
            })
            .ok()
            .context("the host disconnected")?;
        timeout(VIEW_TIMEOUT, answer)
            .await
            .context("the host didn't answer")?
            .context("the host disconnected")
    }

    /// Relays a live stream; it ends when the host connection does. Drop the receiver to stop.
    pub fn view_stream(&self, path: String) -> Result<mpsc::Receiver<Vec<u8>>> {
        let (updates, rx) = mpsc::channel(64);
        self.view_host()?
            .send(ViewCall::Stream { path, updates })
            .ok()
            .context("the host disconnected")?;
        Ok(rx)
    }

    fn view_host(&self) -> Result<mpsc::UnboundedSender<ViewCall>> {
        // ponytail: any connected host; prefer one (the first paired, say) if fleets get big
        let views = self.views.lock().unwrap();
        views.values().next().cloned().context("no host connected")
    }

    /// Keeps one connection task per paired host, following pairings and revocations.
    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        let mut tasks: HashMap<NodeId, CancellationToken> = HashMap::new();
        let mut changes = self.peers.subscribe();
        loop {
            let hosts: Vec<NodeId> = self
                .peers
                .of_role(PeerRole::Host)
                .into_iter()
                .map(|p| p.id)
                .collect();
            for id in &hosts {
                tasks.entry(*id).or_insert_with(|| {
                    let child = cancel.child_token();
                    tokio::spawn(self.clone().connection(*id, child.clone()));
                    child
                });
            }
            tasks.retain(|id, task| {
                let keep = hosts.contains(id);
                if !keep {
                    info!(host = %id.short(), "pairing revoked; disconnecting");
                    task.cancel();
                    self.leases.clear(id);
                }
                keep
            });
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = changes.changed() => {}
            }
        }
    }

    async fn connection(self: Arc<Self>, host: NodeId, cancel: CancellationToken) {
        let mut backoff = BACKOFF_MIN;
        let mut last_error = String::new();
        loop {
            let started = Instant::now();
            let result = match self.address(&host) {
                Some(addr) => self.session(host, &addr, &cancel).await,
                None => Err(anyhow::anyhow!("no known address yet")),
            };
            self.leases.clear(&host);
            if cancel.is_cancelled() {
                return;
            }
            if let Err(e) = result {
                // warn once per distinct failure, not on every retry
                let msg = format!("{e:#}");
                if msg != last_error {
                    warn!(host = %host.short(), "connection to host failed, retrying: {msg}");
                    last_error = msg;
                }
            }
            if started.elapsed() > BACKOFF_MAX {
                backoff = BACKOFF_MIN; // it was up for a while: this is a fresh outage
            }
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tokio::time::sleep(jitter(backoff)) => {}
            }
            backoff = (backoff * 2).min(BACKOFF_MAX);
        }
    }

    fn address(&self, host: &NodeId) -> Option<String> {
        self.discovered
            .lock()
            .unwrap()
            .get(host)
            .map(|d| d.addr.clone())
            .or_else(|| self.peers.get(host)?.last_addr)
    }

    async fn session(&self, host: NodeId, addr: &str, cancel: &CancellationToken) -> Result<()> {
        let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
            .await
            .context("timed out")??;
        tcp.set_nodelay(true)?;
        let tls = TlsConnector::from(client_config(&self.me, Expect::Pinned(host))?)
            .connect(server_name(), tcp)
            .await?;
        let (mut ws, _) = tokio_tungstenite::client_async(
            "ws://mm-node/v1/agent",
            tokio_rustls::TlsStream::from(tls),
        )
        .await?;
        info!(host = %host.short(), addr, "connected to host");
        if let Some(mut peer) = self
            .peers
            .get(&host)
            .filter(|p| p.last_addr.as_deref() != Some(addr))
        {
            peer.last_addr = Some(addr.to_string());
            self.peers.put(peer)?;
        }

        send(&mut ws, wire::hello(&self.info, &self.descs)).await?;
        let mut enc = Encoder::new(&self.descs);
        let mut batches = self.batches.subscribe();
        self.send_snapshot(&mut ws, &mut enc).await?;

        // To a co-host we also vouch for our agents, now and whenever they change.
        let mut fleet_changes = self.peers.subscribe();
        let mut revokes = self.revokes.subscribe();
        let mut vouched = vec![];
        // Fleet messages only once the host's Welcome shows it understands them (protocol 1.1):
        // an older host would treat them as a broken connection.
        let mut fleet_ok = false;
        // events likewise, from 1.3; before that a host would only log and drop them
        let mut events_ok = false;
        let mut new_events = self.events.subscribe();

        let mut snapshots =
            interval_at(tokio::time::Instant::now() + SNAPSHOT_EVERY, SNAPSHOT_EVERY);
        let mut pings = interval(PING_EVERY);
        pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut last_heard = Instant::now();

        // relayed fleet-view calls (ADR 0015); registered once the host's Welcome says 1.2
        let (view_tx, mut view_rx) = mpsc::unbounded_channel();
        let _unregister = Unregister(&self.views, host);
        let mut next_id = 0u32;
        let mut pending: HashMap<u32, oneshot::Sender<(u16, Vec<u8>)>> = HashMap::new();
        let mut streams: HashMap<u32, mpsc::Sender<Vec<u8>>> = HashMap::new();

        enum Next {
            Stop,
            View(Option<ViewCall>),
            Batch(Result<Arc<Batch>, broadcast::error::RecvError>),
            Snapshot,
            Ping,
            PeersChanged,
            Events,
            Revoked(Result<NodeId, broadcast::error::RecvError>),
            Incoming(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
        }
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => Next::Stop,
                b = batches.recv() => Next::Batch(b),
                _ = snapshots.tick() => Next::Snapshot,
                _ = pings.tick() => Next::Ping,
                _ = fleet_changes.changed() => Next::PeersChanged,
                _ = new_events.changed() => Next::Events,
                id = revokes.recv() => Next::Revoked(id),
                c = view_rx.recv() => Next::View(c),
                m = ws.next() => Next::Incoming(m),
            };
            match next {
                Next::View(None) => {} // never: view_tx lives as long as this loop
                Next::View(Some(call)) => {
                    next_id = next_id.wrapping_add(1);
                    let (method, path) = match call {
                        ViewCall::Once {
                            method,
                            path,
                            reply,
                        } => {
                            pending.insert(next_id, reply);
                            (method, path)
                        }
                        ViewCall::Stream { path, updates } => {
                            streams.insert(next_id, updates);
                            ("STREAM", path)
                        }
                    };
                    send(&mut ws, view_request(next_id, method, path)).await?;
                }
                Next::PeersChanged if fleet_ok => self.vouch(&mut ws, host, &mut vouched).await?,
                Next::PeersChanged => {}
                Next::Events if events_ok => self.send_events(&mut ws, host).await?,
                Next::Events => {}
                Next::Revoked(Ok(id))
                    if fleet_ok && fleet::is_cohost(&self.peers, &host) && id != host =>
                {
                    send(
                        &mut ws,
                        pb::envelope::Msg::Revoke(pb::Revoke {
                            ids: vec![id.to_string()],
                        }),
                    )
                    .await?;
                }
                Next::Revoked(_) => {}
                Next::Stop => {
                    let _ = ws.close(None).await;
                    return Ok(());
                }
                Next::Batch(Ok(batch)) => {
                    let delta = enc.delta(&batch.samples, Instant::now());
                    if !delta.points.is_empty() || !delta.defs.is_empty() {
                        send(&mut ws, pb::envelope::Msg::Delta(delta)).await?;
                    }
                }
                // fell behind (very slow link): start over from a full snapshot
                Next::Batch(Err(broadcast::error::RecvError::Lagged(_))) | Next::Snapshot => {
                    self.send_snapshot(&mut ws, &mut enc).await?
                }
                Next::Batch(Err(broadcast::error::RecvError::Closed)) => return Ok(()),
                Next::Ping => {
                    if last_heard.elapsed() > SILENT_LIMIT {
                        bail!("host stopped answering");
                    }
                    // viewers that went away: stop their streams on the host (ends live mode)
                    pending.retain(|_, r| !r.is_closed());
                    let gone: Vec<u32> = streams
                        .iter()
                        .filter(|(_, s)| s.is_closed())
                        .map(|(id, _)| *id)
                        .collect();
                    for id in gone {
                        streams.remove(&id);
                        send(&mut ws, view_request(id, "CANCEL", String::new())).await?;
                    }
                    ws.send(Message::Ping(Default::default())).await?;
                }
                Next::Incoming(None) => bail!("host closed the connection"),
                Next::Incoming(Some(Err(e))) => return Err(e.into()),
                Next::Incoming(Some(Ok(msg))) => {
                    last_heard = Instant::now();
                    match msg {
                        Message::Binary(bytes) => match wire::decode(&bytes) {
                            Ok((_, pb::envelope::Msg::ViewReply(r))) => {
                                if let Some(reply) = pending.remove(&r.id) {
                                    // not a real HTTP status: say the host gave a bad answer
                                    let status = u16::try_from(r.status).unwrap_or(502);
                                    let _ = reply.send((status, r.body));
                                }
                            }
                            Ok((_, pb::envelope::Msg::ViewUpdate(u))) => {
                                let closed = streams.get(&u.id).is_some_and(|s| {
                                    // a slow viewer skips updates: only current values matter
                                    matches!(
                                        s.try_send(u.body),
                                        Err(mpsc::error::TrySendError::Closed(_))
                                    )
                                });
                                if closed {
                                    streams.remove(&u.id);
                                    send(&mut ws, view_request(u.id, "CANCEL", String::new()))
                                        .await?;
                                }
                            }
                            decoded => {
                                let minor = self.control(host, decoded);
                                if minor >= Some(1) && !fleet_ok {
                                    fleet_ok = true;
                                    self.vouch(&mut ws, host, &mut vouched).await?;
                                }
                                if minor >= Some(2) {
                                    self.views.lock().unwrap().insert(host, view_tx.clone());
                                }
                                if minor >= Some(3) && !events_ok {
                                    events_ok = true;
                                    self.send_events(&mut ws, host).await?;
                                }
                            }
                        },
                        Message::Close(_) => bail!("host closed the connection"),
                        _ => {} // pings are answered by tungstenite; pongs just prove liveness
                    }
                }
            }
        }
    }

    async fn send_snapshot(&self, ws: &mut Ws, enc: &mut Encoder) -> Result<()> {
        let snap = enc.snapshot(&self.latest.lock().unwrap().clone(), Instant::now());
        send(ws, pb::envelope::Msg::Snapshot(snap)).await
    }

    /// Sends a host the events it hasn't had (from the buffer, after an outage).
    async fn send_events(&self, ws: &mut Ws, host: NodeId) -> Result<()> {
        let sent = self.events_sent.lock().unwrap().get(&host).copied();
        let (newest, events) = self.events.since(sent.unwrap_or(0));
        if !events.is_empty() {
            let events = events.into_iter().map(Into::into).collect();
            send(ws, pb::envelope::Msg::Events(pb::EventBatch { events })).await?;
        }
        self.events_sent.lock().unwrap().insert(host, newest);
        Ok(())
    }

    /// Sends a co-host our current agents, if they changed since the last time.
    async fn vouch(&self, ws: &mut Ws, host: NodeId, last: &mut Vec<pb::PeerRef>) -> Result<()> {
        if !fleet::is_cohost(&self.peers, &host) {
            return Ok(());
        }
        let agents = fleet::agents(&self.peers, &host);
        if agents != *last {
            send(
                ws,
                pb::envelope::Msg::Vouch(pb::Vouch {
                    agents: agents.clone(),
                }),
            )
            .await?;
            *last = agents;
        }
        Ok(())
    }

    /// Passes a revocation made here on to every co-host (ADR 0012).
    pub fn spread_revoke(&self, id: NodeId) {
        let _ = self.revokes.send(id);
    }

    /// Messages from the host: rate mode and fleet co-hosts now; collector config later.
    /// Returns the host's protocol minor version when the message was a `Welcome`.
    fn control(&self, host: NodeId, decoded: Result<(i64, pb::envelope::Msg)>) -> Option<u32> {
        let mut minor = None;
        let rate = match decoded {
            Ok((_, pb::envelope::Msg::Welcome(w))) => {
                if let Err(e) = fleet::adopt_hosts(&self.peers, &self.me.id, &w.cohosts) {
                    warn!("can't save fleet hosts: {e:#}");
                }
                minor = Some(w.proto_minor);
                w.rate_mode
            }
            Ok((_, pb::envelope::Msg::RateMode(r))) => Some(r),
            Ok((_, other)) => {
                debug!("ignoring {other:?} from host");
                None
            }
            Err(e) => {
                warn!(host = %host.short(), "bad message from host: {e:#}");
                None
            }
        };
        if let Some(r) = rate {
            if r.mode == pb::rate_mode::Mode::Live as i32 && r.ttl_s > 0 {
                self.leases.set(host, Duration::from_secs(r.ttl_s.into()));
            } else {
                self.leases.clear(&host);
            }
        }
        minor
    }
}

/// Unregisters a host's relay when its session ends, however it ends.
struct Unregister<'a>(
    &'a Mutex<HashMap<NodeId, mpsc::UnboundedSender<ViewCall>>>,
    NodeId,
);

impl Drop for Unregister<'_> {
    fn drop(&mut self) {
        self.0.lock().unwrap().remove(&self.1);
    }
}

fn view_request(id: u32, method: &str, path: String) -> pb::envelope::Msg {
    pb::envelope::Msg::ViewRequest(pb::ViewRequest {
        id,
        method: method.into(),
        path,
    })
}

pub(super) async fn send(ws: &mut Ws, msg: pb::envelope::Msg) -> Result<()> {
    ws.send(Message::Binary(wire::encode(msg, now_ms()).into()))
        .await?;
    Ok(())
}

/// ±20 %, so agents that lost the same host don't all retry in lockstep.
fn jitter(d: Duration) -> Duration {
    use ring::rand::{SecureRandom, SystemRandom};
    let mut b = [0u8; 1];
    let _ = SystemRandom::new().fill(&mut b);
    d.mul_f64(0.8 + 0.4 * f64::from(b[0]) / 255.0)
}
