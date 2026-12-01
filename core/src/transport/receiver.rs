//! Host side: the agent port (docs/architecture.md §5). Outside a pairing window, a peer that
//! isn't pinned fails the TLS handshake before any application data is read; during one,
//! unpinned peers get through TLS but can only reach `/v1/pair`.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio::task::{AbortHandle, JoinSet};
use tokio::time::{MissedTickBehavior, interval, timeout};
use tokio_rustls::TlsAcceptor;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::fleet;
use super::pair::pair_agent;
use super::publisher::send;
use super::tls::{Admit, peer_id, server_config};
use super::view::{self, Answer};
use super::wire::{self, Decoder, PROTO_MAJOR, PROTO_MINOR};
use super::{CONNECT_TIMEOUT, PING_EVERY, SILENT_LIMIT, Ws};
use crate::hub::{Hub, LIVE_TTL};
use crate::pairing::spake::{EXPORTER_LABEL, Window};
use crate::pairing::{Identity, NodeId, PeerRole, Peers};
use crate::proto as pb;

pub struct Receiver {
    pub me: Arc<Identity>,
    pub name: String,
    pub peers: Peers,
    pub window: Arc<Window>,
    pub hub: Arc<Hub>,
    pub store: Arc<crate::store::Store>,
    pub alerts: Arc<std::sync::Mutex<crate::alerts::Alerts>>,
}

impl Receiver {
    /// Binds now (so a busy port is an immediate error), then serves until `cancel`.
    pub async fn bind(
        self: Arc<Self>,
        addr: SocketAddr,
    ) -> Result<(SocketAddr, impl Future<Output = ()>)> {
        let listener = TcpListener::bind(addr)
            .await
            .with_context(|| format!("can't listen on {addr}"))?;
        let local = listener.local_addr()?;
        let (peers, window) = (self.peers.clone(), self.window.clone());
        let admit: Admit =
            Arc::new(move |id| peers.is_pinned(id, PeerRole::Agent) || window.is_open());
        let acceptor = TlsAcceptor::from(server_config(&self.me, admit)?);
        info!(%local, "accepting agents");
        Ok((local, async move { self.serve(listener, acceptor).await }))
    }

    async fn serve(self: Arc<Self>, listener: TcpListener, acceptor: TlsAcceptor) {
        // the caller drops this future to stop; each connection watches its own token
        let cancel = CancellationToken::new();
        let _stop_all = cancel.clone().drop_guard();
        loop {
            let (tcp, from) = match listener.accept().await {
                Ok(c) => c,
                Err(e) => {
                    // e.g. out of file handles: pause, or the loop spins at full CPU
                    warn!("accept failed: {e}");
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    continue;
                }
            };
            let (me, acceptor, cancel) = (self.clone(), acceptor.clone(), cancel.child_token());
            tokio::spawn(async move {
                if let Err(e) = me.connection(tcp, acceptor, cancel).await {
                    debug!(%from, "connection ended: {e:#}");
                }
            });
        }
    }

    async fn connection(
        &self,
        tcp: TcpStream,
        acceptor: TlsAcceptor,
        cancel: CancellationToken,
    ) -> Result<()> {
        tcp.set_nodelay(true)?;
        let tls = timeout(CONNECT_TIMEOUT, acceptor.accept(tcp))
            .await
            .context("TLS timed out")?
            .context("refused at TLS (not paired?)")?;
        let peer = peer_id(tls.get_ref().1).context("no client certificate")?;
        let mut exporter = [0u8; 32];
        tls.get_ref()
            .1
            .export_keying_material(&mut exporter, EXPORTER_LABEL, None)?;
        let path = Mutex::new(String::new());
        // the callback's error type is tungstenite's, not ours
        #[allow(clippy::result_large_err)]
        let ws = tokio_tungstenite::accept_hdr_async_with_config(
            tokio_rustls::TlsStream::from(tls),
            |req: &Request, resp: Response| {
                *path.lock().unwrap() = req.uri().path().to_string();
                Ok(resp)
            },
            Some(super::ws_limits()),
        )
        .await?;
        let path = path.into_inner().unwrap();
        match path.as_str() {
            "/v1/pair" => {
                let paired = pair_agent(
                    ws,
                    self.me.id,
                    peer,
                    exporter,
                    &self.window,
                    &self.peers,
                    &self.name,
                )
                .await;
                match &paired {
                    Ok(p) => info!(agent = %p.name, id = %p.id.short(), "paired with agent"),
                    Err(e) => warn!(id = %peer.short(), "pairing attempt failed: {e:#}"),
                }
                paired.map(|_| ())
            }
            // the pairing window lets strangers through TLS; only pinned agents get further
            "/v1/agent" if self.peers.is_pinned(&peer, PeerRole::Agent) => {
                self.agent(ws, peer, cancel).await
            }
            _ => bail!("refused {path} for {}", peer.short()),
        }
    }

    async fn agent(&self, mut ws: Ws, peer: NodeId, cancel: CancellationToken) -> Result<()> {
        let hello = match timeout(CONNECT_TIMEOUT, ws.next())
            .await
            .context("no Hello")?
        {
            Some(Ok(Message::Binary(b))) => wire::decode(&b)?,
            _ => bail!("expected Hello"),
        };
        let pb::envelope::Msg::Hello(hello) = hello.1 else {
            bail!("expected Hello")
        };
        // current major, or the one before (brief: versioning)
        ensure!(
            hello.proto_major == PROTO_MAJOR
                || hello.proto_major.checked_add(1) == Some(PROTO_MAJOR),
            "unsupported protocol {}",
            hello.proto_major
        );
        let (info, metrics) = wire::from_hello(hello);
        // the name it goes by now (1.4); an older agent sends none, so the one from pairing
        let name = match self.peers.rename(&peer, &info.name) {
            Some(n) => n,
            None => self
                .peers
                .get(&peer)
                .map_or_else(|| info.hostname.clone(), |p| p.name),
        };

        let (control, mut modes) = mpsc::unbounded_channel();
        let (conn, live) = self.hub.connect(peer, name.clone(), info, metrics, control);
        info!(agent = %name, live, "agent online");
        let result = self
            .agent_loop(&mut ws, peer, live, &mut modes, cancel)
            .await;
        self.hub.disconnect(&peer, conn);
        result
    }

    async fn agent_loop(
        &self,
        ws: &mut Ws,
        peer: NodeId,
        live: bool,
        modes: &mut mpsc::UnboundedReceiver<bool>,
        cancel: CancellationToken,
    ) -> Result<()> {
        let pb::envelope::Msg::RateMode(rate) = wire::rate_mode(live, LIVE_TTL) else {
            unreachable!()
        };
        send(
            ws,
            pb::envelope::Msg::Welcome(pb::Welcome {
                proto_minor: PROTO_MINOR,
                rate_mode: Some(rate),
                collectors: vec![],
                cohosts: fleet::cohosts(&self.peers, &peer),
            }),
        )
        .await?;
        let mut cohosts_sent = fleet::cohosts(&self.peers, &peer);

        let mut decoder = Decoder::default();
        let mut revocations = self.peers.subscribe();
        let mut pings = interval(PING_EVERY);
        pings.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut last_heard = Instant::now();

        // relayed fleet-view streams (ADR 0015): one task per stream, all stopped with this loop
        let mut streams: HashMap<u32, AbortHandle> = HashMap::new();
        let mut stream_tasks = JoinSet::new();
        let (stream_tx, mut stream_rx) = mpsc::channel::<(u32, Vec<u8>)>(64);

        enum Next {
            Stop,
            Mode(Option<bool>),
            PeersChanged,
            Ping,
            ViewUpdate(Option<(u32, Vec<u8>)>),
            Incoming(Option<Result<Message, tokio_tungstenite::tungstenite::Error>>),
        }
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => Next::Stop,
                m = modes.recv() => Next::Mode(m),
                _ = revocations.changed() => Next::PeersChanged,
                _ = pings.tick() => Next::Ping,
                u = stream_rx.recv() => Next::ViewUpdate(u),
                m = ws.next() => Next::Incoming(m),
            };
            match next {
                Next::ViewUpdate(Some((id, body))) => {
                    send(
                        ws,
                        pb::envelope::Msg::ViewUpdate(pb::ViewUpdate { id, body }),
                    )
                    .await?
                }
                Next::ViewUpdate(None) => {} // never: this loop holds a sender
                Next::Stop | Next::Mode(None) => {
                    let _ = ws.close(None).await;
                    return Ok(());
                }
                Next::Mode(Some(live)) => send(ws, wire::rate_mode(live, LIVE_TTL)).await?,
                Next::PeersChanged if !self.peers.is_pinned(&peer, PeerRole::Agent) => {
                    self.hub.remove(&peer);
                    let _ = ws.close(None).await;
                    bail!("pairing revoked");
                }
                Next::PeersChanged => {
                    // a new co-host: tell this agent to report to it too (no rate change)
                    let cohosts = fleet::cohosts(&self.peers, &peer);
                    if cohosts != cohosts_sent {
                        let welcome = pb::Welcome {
                            proto_minor: PROTO_MINOR,
                            rate_mode: None,
                            collectors: vec![],
                            cohosts: cohosts.clone(),
                        };
                        send(ws, pb::envelope::Msg::Welcome(welcome)).await?;
                        cohosts_sent = cohosts;
                    }
                }
                Next::Ping => {
                    if last_heard.elapsed() > SILENT_LIMIT {
                        bail!("agent stopped answering");
                    }
                    ws.send(Message::Ping(Default::default())).await?;
                }
                Next::Incoming(None) => bail!("agent closed the connection"),
                Next::Incoming(Some(Err(e))) => return Err(e.into()),
                Next::Incoming(Some(Ok(msg))) => {
                    last_heard = Instant::now();
                    match msg {
                        // newer agents may send messages this host doesn't know: skip them
                        Message::Binary(bytes) => match wire::decode(&bytes) {
                            Err(e) => {
                                debug!("skipping a message this version can't read: {e:#}");
                            }
                            Ok((ts, pb::envelope::Msg::Snapshot(b))) => {
                                self.hub.ingest(&peer, ts, decoder.apply(b, true), true)
                            }
                            Ok((ts, pb::envelope::Msg::Delta(b))) => {
                                self.hub.ingest(&peer, ts, decoder.apply(b, false), false)
                            }
                            Ok((_, pb::envelope::Msg::Vouch(v))) => {
                                fleet::adopt_agents(&self.peers, &self.me.id, &peer, &v.agents)?;
                            }
                            Ok((_, pb::envelope::Msg::Revoke(r))) => {
                                for id in fleet::revoke(&self.peers, &self.me.id, &peer, &r.ids)? {
                                    self.hub.remove(&id);
                                }
                            }
                            Ok((_, pb::envelope::Msg::ViewRequest(r))) => {
                                if let Some(reply) =
                                    self.view(peer, r, &mut streams, &mut stream_tasks, &stream_tx)
                                {
                                    send(ws, pb::envelope::Msg::ViewReply(reply)).await?;
                                }
                            }
                            Ok((_, pb::envelope::Msg::Events(b))) if !b.events.is_empty() => {
                                let events: Vec<crate::events::Event> =
                                    b.events.into_iter().map(Into::into).collect();
                                if let Err(e) = self.store.add_events(&peer, &events) {
                                    warn!(agent = %peer.short(), "can't store events: {e:#}");
                                }
                            }
                            Ok((_, other)) => debug!("ignoring {other:?} from agent"),
                        },
                        Message::Close(_) => bail!("agent closed the connection"),
                        _ => {}
                    }
                }
            }
        }
    }

    /// One relayed request from a pinned agent. A stream gets no reply until it ends: its
    /// updates are the answer. CANCEL stops one (dropping its viewer ends live mode).
    fn view(
        &self,
        peer: NodeId,
        r: pb::ViewRequest,
        streams: &mut HashMap<u32, AbortHandle>,
        tasks: &mut JoinSet<()>,
        tx: &mpsc::Sender<(u32, Vec<u8>)>,
    ) -> Option<pb::ViewReply> {
        // ponytail: a fixed cap; per-agent settings if anyone needs more views per desktop
        const MAX_STREAMS: usize = 16;
        if r.method == "CANCEL" {
            if let Some(task) = streams.remove(&r.id) {
                task.abort();
            }
            return None;
        }
        let answer = view::answer(self, peer, &r.method, &r.path);
        let (status, body) = match answer {
            Answer::Reply(status, body) => (status, body),
            Answer::Stream(_) if streams.len() >= MAX_STREAMS => {
                (429, br#"{"error":"too many open streams"}"#.to_vec())
            }
            Answer::Stream(machines) => {
                let mut viewer = self.hub.watch(machines);
                let (tx, id) = (tx.clone(), r.id);
                let task = tasks.spawn(async move {
                    while let Some(u) = viewer.next().await {
                        let Ok(json) = serde_json::to_vec(&*u) else {
                            continue;
                        };
                        if tx.send((id, json)).await.is_err() {
                            return;
                        }
                    }
                });
                streams.insert(r.id, task);
                return None;
            }
        };
        Some(pb::ViewReply {
            id: r.id,
            status: status.into(),
            body,
        })
    }
}
