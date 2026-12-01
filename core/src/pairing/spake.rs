//! The pairing exchange: SPAKE2 keyed by the 6-digit code, then key confirmation bound to the TLS
//! session (ADR 0005). The transport moves the bytes; everything that decides trust is here.
//!
//! Two bindings stop a relay that terminates TLS separately with each side and forwards the
//! SPAKE2 messages: the SPAKE2 identities are the node IDs each side saw in its own TLS session,
//! and the confirmation tags cover that session's exporter value. Either one alone would do.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow};
use ring::hmac;
use ring::rand::{SecureRandom, SystemRandom};
use spake2::{Ed25519Group, Identity as SpakeId, Password, Spake2};

use super::NodeId;

pub const CODE_TTL: Duration = Duration::from_secs(5 * 60);
/// Tries per code. Counted when a try starts, so parallel tries can't get around it.
pub const MAX_ATTEMPTS: u32 = 3;
/// TLS exporter label; both sides derive 32 bytes from their session with it.
pub const EXPORTER_LABEL: &[u8] = b"mm pairing v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Agent,
    Host,
}

impl Side {
    fn label(self) -> &'static [u8] {
        match self {
            Side::Agent => b"mm pairing v1 agent",
            Side::Host => b"mm pairing v1 host",
        }
    }
}

pub struct Exchange {
    state: Spake2<Ed25519Group>,
    /// The first message, to send to the other side.
    pub msg: Vec<u8>,
}

impl Exchange {
    /// `agent` and `host` are the node IDs as seen in *this* TLS session.
    pub fn start(side: Side, code: &str, agent: &NodeId, host: &NodeId) -> Self {
        let (pw, a, b) = (
            Password::new(code.as_bytes()),
            SpakeId::new(agent.as_bytes()),
            SpakeId::new(host.as_bytes()),
        );
        let (state, msg) = match side {
            Side::Agent => Spake2::<Ed25519Group>::start_a(&pw, &a, &b),
            Side::Host => Spake2::<Ed25519Group>::start_b(&pw, &a, &b),
        };
        Self { state, msg }
    }

    /// Derives the session key. A wrong code still yields *a* key; the tags expose the mismatch.
    pub fn finish(self, peer_msg: &[u8], exporter: &[u8]) -> Result<Confirm> {
        let key = self
            .state
            .finish(peer_msg)
            .map_err(|e| anyhow!("malformed pairing message: {e:?}"))?;
        Ok(Confirm {
            key: hmac::Key::new(hmac::HMAC_SHA256, &key),
            exporter: exporter.to_vec(),
        })
    }
}

pub struct Confirm {
    key: hmac::Key,
    exporter: Vec<u8>,
}

impl Confirm {
    pub fn tag(&self, side: Side) -> Vec<u8> {
        hmac::sign(&self.key, &[side.label(), &self.exporter].concat())
            .as_ref()
            .to_vec()
    }

    /// Constant-time check of the other side's tag.
    pub fn verify(&self, side: Side, tag: &[u8]) -> bool {
        hmac::verify(&self.key, &[side.label(), &self.exporter].concat(), tag).is_ok()
    }
}

/// The host's pairing window: one code at a time, for 5 minutes or 3 tries.
#[derive(Default)]
pub struct Window(Mutex<Option<Open>>);

struct Open {
    code: String,
    expires: Instant,
    attempts: u32,
}

impl Window {
    /// Opens (or replaces) the window; returns the code and how long it lasts.
    pub fn open(&self) -> (String, Duration) {
        let code = new_code();
        *self.0.lock().unwrap() = Some(Open {
            code: code.clone(),
            expires: Instant::now() + CODE_TTL,
            attempts: 0,
        });
        (code, CODE_TTL)
    }

    /// Starts a try: the code, if the window is open and has tries left. Call it before sending
    /// anything that lets the other side check a guess (the host's confirmation tag), so that
    /// many tries at once still get 3 guesses in total, not 3 failures each finished.
    pub fn begin(&self) -> Option<String> {
        self.code()?;
        let mut w = self.0.lock().unwrap();
        let o = w.as_mut()?;
        if o.attempts >= MAX_ATTEMPTS {
            return None;
        }
        o.attempts += 1;
        Some(o.code.clone())
    }

    /// The current code, if the window is open.
    fn code(&self) -> Option<String> {
        let mut w = self.0.lock().unwrap();
        if w.as_ref().is_some_and(|o| o.expires <= Instant::now()) {
            *w = None;
        }
        w.as_ref().map(|o| o.code.clone())
    }

    pub fn is_open(&self) -> bool {
        self.code().is_some()
    }

    /// A try failed: once every try is used, the code is void.
    pub fn failed(&self) {
        let mut w = self.0.lock().unwrap();
        if w.as_ref().is_some_and(|o| o.attempts >= MAX_ATTEMPTS) {
            tracing::warn!("pairing code voided after {MAX_ATTEMPTS} failed attempts");
            *w = None;
        }
    }

    /// Closes the window if `code` is still the open one. False means another attempt already
    /// used it or it expired mid-exchange, and this pairing must not be saved.
    pub fn succeed(&self, code: &str) -> bool {
        let mut w = self.0.lock().unwrap();
        let ok = w
            .as_ref()
            .is_some_and(|o| o.code == code && o.expires > Instant::now());
        if ok {
            *w = None;
        }
        ok
    }
}

/// Six uniformly random digits (rejection sampling avoids modulo bias).
fn new_code() -> String {
    let rng = SystemRandom::new();
    loop {
        let mut b = [0; 4];
        rng.fill(&mut b).expect("system RNG");
        let n = u32::from_le_bytes(b);
        if n < 4_294_000_000 {
            return format!("{:06}", n % 1_000_000);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::Identity;

    /// Runs both sides; returns (host accepts agent, agent accepts host).
    fn run(
        agent_code: &str,
        host_code: &str,
        agent_view: (NodeId, NodeId),
        host_view: (NodeId, NodeId),
        agent_exp: &[u8],
        host_exp: &[u8],
    ) -> (bool, bool) {
        let a = Exchange::start(Side::Agent, agent_code, &agent_view.0, &agent_view.1);
        let h = Exchange::start(Side::Host, host_code, &host_view.0, &host_view.1);
        let (a_msg, h_msg) = (a.msg.clone(), h.msg.clone());
        let a = a.finish(&h_msg, agent_exp).unwrap();
        let h = h.finish(&a_msg, host_exp).unwrap();
        (
            h.verify(Side::Agent, &a.tag(Side::Agent)),
            a.verify(Side::Host, &h.tag(Side::Host)),
        )
    }

    #[test]
    fn same_code_same_session_confirms_both_ways() {
        let (agent, host) = (Identity::ephemeral().id, Identity::ephemeral().id);
        assert_eq!(
            run("482913", "482913", (agent, host), (agent, host), b"x", b"x"),
            (true, true)
        );
    }

    #[test]
    fn a_wrong_code_fails_both_ways() {
        let (agent, host) = (Identity::ephemeral().id, Identity::ephemeral().id);
        assert_eq!(
            run("482913", "482914", (agent, host), (agent, host), b"x", b"x"),
            (false, false)
        );
    }

    #[test]
    fn a_relay_between_two_tls_sessions_fails() {
        let (agent, host, relay) = (
            Identity::ephemeral().id,
            Identity::ephemeral().id,
            Identity::ephemeral().id,
        );
        // each side saw the relay's certificate instead of the other's, and a different exporter
        assert_eq!(
            run(
                "482913",
                "482913",
                (agent, relay),
                (relay, host),
                b"x",
                b"x"
            ),
            (false, false)
        );
        // exporter binding alone also catches it
        assert_eq!(
            run(
                "482913",
                "482913",
                (agent, host),
                (agent, host),
                b"session-1",
                b"session-2"
            ),
            (false, false)
        );
    }

    #[test]
    fn tags_are_not_interchangeable_between_sides() {
        let (agent, host) = (Identity::ephemeral().id, Identity::ephemeral().id);
        let a = Exchange::start(Side::Agent, "1", &agent, &host);
        let h = Exchange::start(Side::Host, "1", &agent, &host);
        let a_msg = a.msg.clone();
        let a = a.finish(&h.msg, b"x").unwrap();
        let h = h.finish(&a_msg, b"x").unwrap();
        assert!(
            !h.verify(Side::Agent, &h.tag(Side::Host)),
            "a host must not accept its own tag reflected back"
        );
        assert!(h.verify(Side::Agent, &a.tag(Side::Agent)));
    }

    #[test]
    fn the_window_gives_six_digits_and_voids_after_three_failures() {
        let w = Window::default();
        assert!(!w.is_open());
        let (code, ttl) = w.open();
        assert!(code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()));
        assert_eq!(ttl, CODE_TTL);
        for _ in 0..2 {
            assert_eq!(w.begin().as_deref(), Some(code.as_str()));
            w.failed();
        }
        assert!(w.is_open());
        w.begin();
        w.failed();
        assert!(!w.is_open(), "third failure must void the code");
        assert!(!w.succeed(&code));
    }

    /// Tries in flight count: a guesser opening many connections at once gets 3 guesses.
    #[test]
    fn parallel_tries_share_the_three() {
        let w = Window::default();
        let (code, _) = w.open();
        let started = (0..10).filter_map(|_| w.begin()).count();
        assert_eq!(started, 3);
        assert!(
            w.succeed(&code),
            "one of the three may still be the right one"
        );
    }

    #[test]
    fn a_code_pairs_one_agent_only() {
        let w = Window::default();
        let (code, _) = w.open();
        assert!(!w.succeed("000000x"));
        assert!(w.succeed(&code));
        assert!(!w.succeed(&code), "second use of the same code");
        assert!(!w.is_open());
    }
}
