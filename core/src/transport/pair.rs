//! Both halves of pairing over `/v1/pair` (docs/architecture.md §5). The crypto and the trust
//! decisions live in `pairing::spake`; this file only moves bytes in a fixed order:
//!
//!   agent → host  SPAKE2 message A        host → agent  SPAKE2 message B
//!   host → agent  host's tag              agent → host  agent's tag
//!   agent → host  agent's name            host → agent  host's name

use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::Message;

use super::fleet;
use super::tls::{Expect, client_config, peer_id, server_name};
use super::{CONNECT_TIMEOUT, Ws};
use crate::pairing::spake::{EXPORTER_LABEL, Exchange, Side, Window};
use crate::pairing::{Identity, NodeId, Peer, PeerRole, Peers};
use crate::proto as pb;

const STEP_TIMEOUT: Duration = Duration::from_secs(15);

/// Agent side: pairs with the host at `addr` using the code shown on the host.
pub async fn pair_with_host(
    me: &Identity,
    peers: &Peers,
    addr: &str,
    code: &str,
    my_name: &str,
) -> Result<Peer> {
    let tcp = timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .context("timed out")??;
    let tls = TlsConnector::from(client_config(me, Expect::Pairing)?)
        .connect(server_name(), tcp)
        .await?;
    let host = peer_id(tls.get_ref().1).context("host sent no certificate")?;
    let mut exporter = [0u8; 32];
    tls.get_ref()
        .1
        .export_keying_material(&mut exporter, EXPORTER_LABEL, None)?;
    let (mut ws, _) =
        tokio_tungstenite::client_async("ws://mm-node/v1/pair", tokio_rustls::TlsStream::from(tls))
            .await?;

    let exchange = Exchange::start(Side::Agent, code, &me.id, &host);
    ws.send(Message::Binary(exchange.msg.clone().into()))
        .await?;
    let confirm = exchange.finish(&recv_binary(&mut ws).await?, &exporter)?;
    ensure!(
        confirm.verify(Side::Host, &recv_binary(&mut ws).await?),
        "pairing failed: wrong code, or the code has expired"
    );
    ws.send(Message::Binary(confirm.tag(Side::Agent).into()))
        .await?;
    ws.send(Message::Text(my_name.into())).await?;
    // The host's last message: its name and its co-hosts (ADR 0012). This channel was just
    // authenticated by the code, so those co-hosts are trusted like the host itself.
    // An older host sends its bare name.
    let reply = recv_text(&mut ws, 64 * 1024).await?;
    let _ = ws.close(None).await;
    let (host_name, cohosts) = match serde_json::from_str::<serde_json::Value>(&reply) {
        Ok(v) if v.is_object() => (
            short(v["name"].as_str().unwrap_or_default()),
            refs(&v["cohosts"]),
        ),
        _ => (short(&reply), vec![]),
    };
    let peer = peers.pin(host, PeerRole::Host, host_name, Some(addr.to_string()))?;
    fleet::adopt_hosts(peers, &me.id, &cohosts)?;
    Ok(peer)
}

fn short(name: &str) -> String {
    name.chars().take(64).collect()
}

fn refs(v: &serde_json::Value) -> Vec<pb::PeerRef> {
    v.as_array()
        .into_iter()
        .flatten()
        .map(|r| pb::PeerRef {
            id: r["id"].as_str().unwrap_or_default().into(),
            name: short(r["name"].as_str().unwrap_or_default()),
            addr: r["addr"].as_str().unwrap_or_default().into(),
        })
        .collect()
}

/// Host side, after the TLS handshake. `peer` and `exporter` come from this connection.
pub async fn pair_agent(
    mut ws: Ws,
    me: NodeId,
    peer: NodeId,
    exporter: [u8; 32],
    window: &Window,
    peers: &Peers,
    my_name: &str,
) -> Result<Peer> {
    let agent_msg = recv_binary(&mut ws).await?;
    // The try counts from here, before our tag (which lets a guesser check a guess offline)
    // is sent, and however it ends: so parallel tries and hang-ups get no free guesses.
    let code = window
        .begin()
        .context("no pairing window is open, or its tries are used up")?;
    let result = async {
        let exchange = Exchange::start(Side::Host, &code, &peer, &me);
        ws.send(Message::Binary(exchange.msg.clone().into()))
            .await?;
        let confirm = exchange.finish(&agent_msg, &exporter)?;
        ws.send(Message::Binary(confirm.tag(Side::Host).into()))
            .await?;
        if !confirm.verify(Side::Agent, &recv_binary(&mut ws).await?) {
            bail!("wrong code");
        }
        let name = recv_text(&mut ws, 64).await?;
        Ok(name)
    }
    .await;
    let name = match result {
        Ok(name) => name,
        Err(e) => {
            window.failed();
            return Err(e);
        }
    };
    ensure!(
        window.succeed(&code),
        "the pairing code was used or expired during this attempt"
    );
    let peer = peers.pin(peer, PeerRole::Agent, name, None)?;
    let cohosts: Vec<_> = fleet::cohosts(peers, &peer.id)
        .into_iter()
        .map(|r| serde_json::json!({ "id": r.id, "name": r.name, "addr": r.addr }))
        .collect();
    let reply = serde_json::json!({ "name": my_name, "cohosts": cohosts });
    ws.send(Message::Text(reply.to_string().into())).await?;
    let _ = ws.close(None).await;
    Ok(peer)
}

async fn recv(ws: &mut Ws) -> Result<Message> {
    loop {
        match timeout(STEP_TIMEOUT, ws.next())
            .await
            .context("pairing timed out")?
        {
            None | Some(Ok(Message::Close(_))) => bail!("the other side hung up"),
            Some(Err(e)) => return Err(e.into()),
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            Some(Ok(m)) => return Ok(m),
        }
    }
}

async fn recv_binary(ws: &mut Ws) -> Result<Vec<u8>> {
    match recv(ws).await? {
        Message::Binary(b) => Ok(b.to_vec()),
        _ => bail!("unexpected pairing message"),
    }
}

async fn recv_text(ws: &mut Ws, max_chars: usize) -> Result<String> {
    match recv(ws).await? {
        Message::Text(t) => Ok(t.as_str().chars().take(max_chars).collect()),
        _ => bail!("unexpected pairing message"),
    }
}
