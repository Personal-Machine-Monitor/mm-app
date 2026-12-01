//! Live-mode leases on an agent: live while any host's lease is unexpired, so a host that dies
//! can't leave the agent collecting every second (docs/architecture.md §3).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::{Notify, watch};
use tokio_util::sync::CancellationToken;

use crate::pairing::NodeId;

pub struct Leases {
    expiry: Mutex<HashMap<NodeId, Instant>>,
    live: watch::Sender<bool>,
    changed: Notify,
}

impl Leases {
    /// The receiver drives the scheduler's rate mode.
    pub fn new() -> (Arc<Self>, watch::Receiver<bool>) {
        let (live, rx) = watch::channel(false);
        (
            Arc::new(Self {
                expiry: Mutex::new(HashMap::new()),
                live,
                changed: Notify::new(),
            }),
            rx,
        )
    }

    pub fn set(&self, holder: NodeId, ttl: Duration) {
        self.expiry
            .lock()
            .unwrap()
            .insert(holder, Instant::now() + ttl);
        self.recompute();
        self.changed.notify_one(); // run() re-plans its timer
    }

    pub fn clear(&self, holder: &NodeId) {
        self.expiry.lock().unwrap().remove(holder);
        self.recompute();
        self.changed.notify_one();
    }

    /// Drops expired leases, updates the live flag, and returns the next expiry. Must not
    /// notify: run() calls it on every wake, and would wake itself forever.
    fn recompute(&self) -> Option<Instant> {
        let now = Instant::now();
        let mut expiry = self.expiry.lock().unwrap();
        expiry.retain(|_, until| *until > now);
        let live = !expiry.is_empty();
        self.live
            .send_if_modified(|v| std::mem::replace(v, live) != live);
        expiry.values().min().copied()
    }

    /// Expires leases on time.
    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        loop {
            let next = self.recompute();
            let wait = async {
                match next {
                    Some(at) => tokio::time::sleep_until(at.into()).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = self.changed.notified() => {}
                _ = wait => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::Identity;

    #[tokio::test]
    async fn live_while_any_lease_is_unexpired() {
        let (leases, live) = Leases::new();
        let cancel = CancellationToken::new();
        tokio::spawn(leases.clone().run(cancel.clone()));
        let (a, b) = (Identity::ephemeral().id, Identity::ephemeral().id);

        leases.set(a, Duration::from_millis(150));
        leases.set(b, Duration::from_secs(60));
        assert!(*live.borrow());
        leases.clear(&b);
        assert!(*live.borrow(), "a still holds a lease");
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert!(!*live.borrow(), "a's lease should have expired on its own");
        cancel.cancel();
    }
}
