//! Host-side live state (docs/architecture.md §6): which machines exist and are online, their
//! latest values, counters turned into rates, and who is watching (which drives live mode).

mod headline;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Duration;

use serde::Serialize;
use tokio::sync::{broadcast, mpsc};
use tokio_util::sync::CancellationToken;

pub use headline::{Attention, Headline};

use crate::collect::{Batch, Kind, MachineInfo, MetricDesc, Sample, SeriesKey, now_ms};
use crate::pairing::NodeId;
use crate::transport::leases::Leases;

/// How long an agent stays live without a renewal (its own safety net).
pub const LIVE_TTL: Duration = Duration::from_secs(120);
const RENEW_EVERY: Duration = Duration::from_secs(60);
/// Viewers often flick between screens; don't drop agents to idle the instant one closes. Short
/// enough that an agent is idle within 10 s of the last view closing, the hop to it included.
const IDLE_AFTER: Duration = Duration::from_secs(8);

/// Live values for one machine, as the stream sends them.
#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Update {
    #[schema(value_type = String)]
    pub machine: NodeId,
    pub ts: i64,
    pub samples: Vec<Sample>,
}

/// What the hub can tell a connected agent.
pub type Control = mpsc::UnboundedSender<bool>;

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct MachineSummary {
    #[schema(value_type = String)]
    pub id: NodeId,
    pub short_id: String,
    pub name: String,
    pub os: String,
    /// agent, host or both, as the machine reported it.
    pub role: String,
    /// The machine's mm-core version (core/Cargo.toml, raised with each change), so an outdated one stands out.
    pub version: String,
    pub online: bool,
    pub this_node: bool,
    pub last_seen_ms: i64,
    pub headline: Headline,
    /// Its values at amber or red now, for the tray's needs-a-look rows; `ok` while offline.
    pub attention: Attention,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct MachineDetail {
    #[serde(flatten)]
    pub summary: MachineSummary,
    pub info: MachineInfo,
    /// Counters appear as `<unit>/s` gauges: the UI never sees raw counters.
    pub metrics: Vec<MetricDesc>,
    pub latest: Vec<Sample>,
}

pub struct Hub {
    me: NodeId,
    leases: Arc<Leases>,
    state: Mutex<State>,
    updates: broadcast::Sender<Arc<Update>>,
    weak: Weak<Hub>,
}

#[derive(Default)]
struct State {
    machines: BTreeMap<NodeId, Machine>,
    /// Fleet-view subscribers watch every machine, including ones that connect later.
    fleet_viewers: usize,
    next_conn: u64,
}

struct Machine {
    name: String,
    info: MachineInfo,
    metrics: Vec<MetricDesc>,
    counters: HashSet<String>,
    online: bool,
    last_seen_ms: i64,
    latest: BTreeMap<SeriesKey, Sample>,
    /// Previous raw counter value and agent timestamp, per series.
    prev: HashMap<SeriesKey, (f64, i64)>,
    clock_offset_ms: i64,
    control: Option<(u64, Control)>,
    viewers: usize,
    /// Bumped on every viewer change, so a pending "go idle" can tell it's out of date.
    view_gen: u64,
}

impl Machine {
    fn new(name: String) -> Self {
        Self {
            name,
            info: MachineInfo::default(),
            metrics: vec![],
            counters: HashSet::new(),
            online: false,
            last_seen_ms: 0,
            latest: BTreeMap::new(),
            prev: HashMap::new(),
            clock_offset_ms: 0,
            control: None,
            viewers: 0,
            view_gen: 0,
        }
    }

    fn set_metrics(&mut self, metrics: Vec<MetricDesc>) {
        self.counters = metrics
            .iter()
            .filter(|d| d.kind == Kind::Counter)
            .map(|d| d.id.clone())
            .collect();
        self.metrics = metrics
            .into_iter()
            .map(|mut d| {
                if d.kind == Kind::Counter {
                    d.kind = Kind::Gauge;
                    d.unit = format!("{}/s", d.unit);
                }
                d
            })
            .collect();
    }
}

impl Hub {
    pub fn new(
        me: NodeId,
        name: String,
        leases: Arc<Leases>,
        info: MachineInfo,
        metrics: Vec<MetricDesc>,
    ) -> Arc<Self> {
        let mut own = Machine::new(name);
        own.info = info;
        own.set_metrics(metrics);
        own.online = true;
        let mut state = State::default();
        state.machines.insert(me, own);
        Arc::new_cyclic(|weak| Self {
            me,
            leases,
            state: Mutex::new(state),
            updates: broadcast::channel(256).0,
            weak: weak.clone(),
        })
    }

    /// An agent finished its `Hello`. Returns a connection number for `disconnect`, and whether
    /// it should start in live mode.
    pub fn connect(
        &self,
        id: NodeId,
        name: String,
        info: MachineInfo,
        metrics: Vec<MetricDesc>,
        control: Control,
    ) -> (u64, bool) {
        let mut st = self.state.lock().unwrap();
        st.next_conn += 1;
        let conn = st.next_conn;
        let fleet = st.fleet_viewers;
        let m = st
            .machines
            .entry(id)
            .or_insert_with(|| Machine::new(name.clone()));
        m.name = name;
        m.info = info;
        m.set_metrics(metrics);
        m.online = true;
        m.last_seen_ms = now_ms();
        m.prev.clear(); // the agent may have restarted; don't compute a rate across that
        m.control = Some((conn, control));
        (conn, m.viewers + fleet > 0)
    }

    /// Ignored if the agent has already reconnected on a newer connection.
    pub fn disconnect(&self, id: &NodeId, conn: u64) {
        let mut st = self.state.lock().unwrap();
        if let Some(m) = st
            .machines
            .get_mut(id)
            .filter(|m| m.control.as_ref().is_some_and(|(c, _)| *c == conn))
        {
            m.online = false;
            m.control = None;
            tracing::info!(machine = %m.name, "agent offline");
        }
    }

    /// Forgets a machine (its pairing was revoked).
    pub fn remove(&self, id: &NodeId) {
        self.state.lock().unwrap().machines.remove(id);
    }

    /// This node's own collection cycle.
    pub fn ingest_own(&self, batch: &Batch) {
        self.ingest(&self.me, batch.ts_ms, batch.samples.clone(), false);
    }

    /// Values from an agent. `agent_ts_ms` is the agent's clock; on snapshots the hub measures the
    /// offset to its own clock and applies it to everything until the next snapshot.
    pub fn ingest(&self, id: &NodeId, agent_ts_ms: i64, samples: Vec<Sample>, snapshot: bool) {
        let now = now_ms();
        let mut st = self.state.lock().unwrap();
        let Some(m) = st.machines.get_mut(id) else {
            return;
        };
        if snapshot && *id != self.me {
            // the agent's clock is its own word: saturate rather than overflow on nonsense
            m.clock_offset_ms = now.saturating_sub(agent_ts_ms);
            if m.clock_offset_ms.unsigned_abs() > 5_000 {
                tracing::warn!(machine = %m.name, offset_ms = m.clock_offset_ms, "agent clock is off");
            }
        }
        m.last_seen_ms = now;
        // series that stopped (an ejected disk) go: this node's own cycles show it per metric, and
        // an agent's snapshot holds everything it still has
        if *id == self.me {
            crate::collect::forget_gone(&mut m.latest, &samples);
        } else if snapshot {
            let keys: HashSet<_> = samples.iter().map(Sample::key).collect();
            m.latest.retain(|k, _| keys.contains(k));
        }
        let mut out = Vec::with_capacity(samples.len());
        for mut s in samples {
            let key = s.key();
            if m.counters.contains(&s.id) {
                let prev = m.prev.insert(key.clone(), (s.value, agent_ts_ms));
                match prev {
                    // a counter going backwards means a reboot or a wrap: restart the baseline
                    Some((v0, t0)) if agent_ts_ms > t0 && s.value >= v0 => {
                        s.value = (s.value - v0) * 1000.0 / agent_ts_ms.saturating_sub(t0) as f64;
                    }
                    _ => continue,
                }
            }
            m.latest.insert(key, s.clone());
            out.push(s);
        }
        let ts = agent_ts_ms.saturating_add(m.clock_offset_ms);
        drop(st);
        if !out.is_empty() {
            let _ = self.updates.send(Arc::new(Update {
                machine: *id,
                ts,
                samples: out,
            }));
        }
    }

    pub fn machines(&self) -> Vec<MachineSummary> {
        let st = self.state.lock().unwrap();
        st.machines
            .iter()
            .map(|(id, m)| self.summary(id, m))
            .collect()
    }

    pub fn machine(&self, id: &NodeId) -> Option<MachineDetail> {
        let st = self.state.lock().unwrap();
        let m = st.machines.get(id)?;
        Some(MachineDetail {
            summary: self.summary(id, m),
            info: m.info.clone(),
            metrics: m.metrics.clone(),
            latest: m.latest.values().cloned().collect(),
        })
    }

    /// Every machine as alert rules see it (alerts.rs).
    pub fn alert_views(&self) -> Vec<crate::alerts::View> {
        let st = self.state.lock().unwrap();
        st.machines
            .iter()
            .map(|(id, m)| crate::alerts::View {
                id: *id,
                name: m.name.clone(),
                online: m.online,
                last_seen_ms: m.last_seen_ms,
                metrics: m.metrics.clone(),
                latest: m.latest.values().cloned().collect(),
            })
            .collect()
    }

    /// A machine's name, or its short ID once it's gone.
    pub fn name_of(&self, id: &NodeId) -> String {
        let st = self.state.lock().unwrap();
        st.machines
            .get(id)
            .map_or_else(|| id.short(), |m| m.name.clone())
    }

    fn summary(&self, id: &NodeId, m: &Machine) -> MachineSummary {
        MachineSummary {
            id: *id,
            short_id: id.short(),
            name: m.name.clone(),
            os: m.info.os.clone(),
            role: m.info.role.clone(),
            version: m.info.agent_version.clone(),
            online: m.online,
            this_node: *id == self.me,
            last_seen_ms: m.last_seen_ms,
            headline: Headline::from_latest(&m.latest),
            attention: if m.online {
                Attention::from_latest(&m.metrics, &m.latest)
            } else {
                Attention::default()
            },
        }
    }

    /// Every update as it arrives, without putting anyone in live mode (the history writer).
    pub fn subscribe(&self) -> broadcast::Receiver<Arc<Update>> {
        self.updates.subscribe()
    }

    /// Starts watching `machines` (`None` = the whole fleet). Watched machines go live; the
    /// returned `Viewer` stops watching when dropped, however the viewer goes away.
    pub fn watch(&self, machines: Option<HashSet<NodeId>>) -> Viewer {
        let rx = self.updates.subscribe();
        let mut st = self.state.lock().unwrap();
        let fleet_before = st.fleet_viewers;
        let ids: Vec<NodeId> = match &machines {
            None => {
                st.fleet_viewers += 1;
                st.machines.keys().copied().collect()
            }
            Some(set) => set
                .iter()
                .copied()
                .filter(|id| st.machines.contains_key(id))
                .collect(),
        };
        let fleet_after = st.fleet_viewers;
        for id in &ids {
            let m = st.machines.get_mut(id).expect("listed above");
            let was_watched = m.viewers + fleet_before > 0;
            if machines.is_some() {
                m.viewers += 1;
            }
            m.view_gen += 1;
            if !was_watched && m.viewers + fleet_after > 0 {
                self.send_mode(id, m, true);
            }
        }
        Viewer {
            hub: self.weak.clone(),
            machines,
            rx,
        }
    }

    fn unwatch(&self, machines: Option<&HashSet<NodeId>>) {
        let mut st = self.state.lock().unwrap();
        if machines.is_none() {
            st.fleet_viewers -= 1;
        }
        let fleet = st.fleet_viewers;
        let ids: Vec<NodeId> = match machines {
            None => st.machines.keys().copied().collect(),
            Some(set) => set.iter().copied().collect(),
        };
        for id in ids {
            let Some(m) = st.machines.get_mut(&id) else {
                continue;
            };
            if machines.is_some() {
                m.viewers = m.viewers.saturating_sub(1);
            }
            m.view_gen += 1;
            if m.viewers + fleet == 0 {
                let (generation, hub) = (m.view_gen, self.weak.clone());
                if let Ok(rt) = tokio::runtime::Handle::try_current() {
                    rt.spawn(async move {
                        tokio::time::sleep(IDLE_AFTER).await;
                        if let Some(hub) = hub.upgrade() {
                            hub.idle_if_unwatched(&id, generation);
                        }
                    });
                }
            }
        }
    }

    fn idle_if_unwatched(&self, id: &NodeId, generation: u64) {
        let mut st = self.state.lock().unwrap();
        let fleet = st.fleet_viewers;
        if let Some(m) = st
            .machines
            .get_mut(id)
            .filter(|m| m.view_gen == generation && m.viewers + fleet == 0)
        {
            self.send_mode(id, m, false);
        }
    }

    fn send_mode(&self, id: &NodeId, m: &Machine, live: bool) {
        if *id == self.me {
            if live {
                self.leases.set(self.me, LIVE_TTL)
            } else {
                self.leases.clear(&self.me)
            }
        } else if let Some((_, control)) = &m.control {
            let _ = control.send(live);
        }
        tracing::debug!(machine = %m.name, live, "rate mode");
    }

    /// Renews live leases before they expire, for as long as someone is watching.
    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        let mut tick = tokio::time::interval(RENEW_EVERY);
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tick.tick() => {}
            }
            let st = self.state.lock().unwrap();
            for (id, m) in &st.machines {
                if m.viewers + st.fleet_viewers > 0 {
                    self.send_mode(id, m, true);
                }
            }
        }
    }
}

pub struct Viewer {
    hub: Weak<Hub>,
    machines: Option<HashSet<NodeId>>,
    rx: broadcast::Receiver<Arc<Update>>,
}

impl Viewer {
    /// The next update for a watched machine; `None` when the hub shuts down. A viewer that
    /// falls behind skips ahead: live values are only interesting when current.
    pub async fn next(&mut self) -> Option<Arc<Update>> {
        loop {
            match self.rx.recv().await {
                Ok(u)
                    if self
                        .machines
                        .as_ref()
                        .is_none_or(|m| m.contains(&u.machine)) =>
                {
                    return Some(u);
                }
                Ok(_) | Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }
}

impl Drop for Viewer {
    fn drop(&mut self) {
        if let Some(hub) = self.hub.upgrade() {
            hub.unwatch(self.machines.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pairing::Identity;

    fn hub() -> (Arc<Hub>, tokio::sync::watch::Receiver<bool>) {
        let (leases, live) = Leases::new();
        let metrics = vec![MetricDesc::new("cpu.usage", "CPU", "%", Kind::Gauge, "cpu")];
        (
            Hub::new(
                Identity::ephemeral().id,
                "host".into(),
                leases,
                MachineInfo::default(),
                metrics,
            ),
            live,
        )
    }

    fn agent(hub: &Hub) -> (NodeId, mpsc::UnboundedReceiver<bool>) {
        let id = Identity::ephemeral().id;
        let (tx, rx) = mpsc::unbounded_channel();
        let metrics = vec![
            MetricDesc::new("net.bytes", "Net", "By", Kind::Counter, "network")
                .labels(&["iface", "direction"]),
        ];
        hub.connect(id, "agent".into(), MachineInfo::default(), metrics, tx);
        (id, rx)
    }

    #[test]
    fn counters_become_rates_and_resets_restart_the_baseline() {
        let (hub, _) = hub();
        let (id, _) = agent(&hub);
        let net = |v: f64| {
            vec![
                Sample::new("net.bytes", v)
                    .label("iface", "en0")
                    .label("direction", "rx"),
            ]
        };
        hub.ingest(&id, 10_000, net(1_000.0), true);
        hub.ingest(&id, 12_000, net(5_000.0), false);
        let d = hub.machine(&id).unwrap();
        assert_eq!(d.latest[0].value, 2_000.0, "4000 bytes over 2 s");
        assert_eq!(d.metrics[0].unit, "By/s");
        assert_eq!(d.metrics[0].kind, Kind::Gauge);
        hub.ingest(&id, 14_000, net(100.0), false); // reboot: counter went backwards
        assert_eq!(
            hub.machine(&id).unwrap().latest[0].value,
            2_000.0,
            "no rate across a reset"
        );
        hub.ingest(&id, 16_000, net(300.0), false);
        assert_eq!(hub.machine(&id).unwrap().latest[0].value, 100.0);
    }

    #[test]
    fn series_that_stop_are_forgotten() {
        let (hub, _) = hub();
        let (id, _) = agent(&hub);
        let disk = |mount: &str| Sample::new("disk.usage", 50.0).label("mount", mount);
        let mounts = |id: &NodeId| -> Vec<String> {
            let d = hub.machine(id).unwrap();
            d.latest.iter().map(|s| s.labels["mount"].clone()).collect()
        };
        // an agent: deltas only add; its next snapshot is everything it still has
        hub.ingest(
            &id,
            1_000,
            vec![disk("/"), disk("/Volumes/Installer")],
            true,
        );
        hub.ingest(&id, 2_000, vec![disk("/")], false);
        assert_eq!(
            mounts(&id).len(),
            2,
            "a delta says nothing about what's gone"
        );
        hub.ingest(&id, 3_000, vec![disk("/")], true);
        assert_eq!(mounts(&id), ["/"]);
        // this machine: each cycle has all of a metric's series
        let me = hub.me;
        let cpu = Sample::new("cpu.usage", 5.0);
        hub.ingest(
            &me,
            1_000,
            vec![disk("/"), disk("/Volumes/USB"), cpu.clone()],
            false,
        );
        hub.ingest(&me, 2_000, vec![disk("/")], false);
        let d = hub.machine(&me).unwrap();
        assert_eq!(
            d.latest.len(),
            2,
            "the USB disk went; CPU wasn't in this cycle, so it stays"
        );
    }

    #[test]
    fn a_stale_connection_cannot_mark_a_reconnected_agent_offline() {
        let (hub, _) = hub();
        let id = Identity::ephemeral().id;
        let (old, _) = hub.connect(
            id,
            "a".into(),
            MachineInfo::default(),
            vec![],
            mpsc::unbounded_channel().0,
        );
        let (new, _) = hub.connect(
            id,
            "a".into(),
            MachineInfo::default(),
            vec![],
            mpsc::unbounded_channel().0,
        );
        hub.disconnect(&id, old);
        assert!(hub.machine(&id).unwrap().summary.online);
        hub.disconnect(&id, new);
        assert!(!hub.machine(&id).unwrap().summary.online);
    }

    #[tokio::test(start_paused = true)]
    async fn watching_drives_live_mode_and_idles_ten_seconds_after_the_last_viewer() {
        let (hub, own_live) = hub();
        let (id, mut ctl) = agent(&hub);
        let fleet = hub.watch(None);
        assert_eq!(ctl.try_recv(), Ok(true), "fleet view makes agents live");
        assert!(*own_live.borrow(), "and this node too");
        let detail = hub.watch(Some([id].into()));
        drop(fleet);
        tokio::time::sleep(IDLE_AFTER * 2).await;
        assert!(ctl.try_recv().is_err(), "still watched in detail: no idle");
        drop(detail);
        tokio::time::sleep(IDLE_AFTER / 2).await;
        assert!(ctl.try_recv().is_err(), "not idle immediately");
        tokio::time::sleep(IDLE_AFTER).await;
        assert_eq!(ctl.try_recv(), Ok(false));
    }

    #[tokio::test]
    async fn viewers_only_see_their_machines() {
        let (hub, _) = hub();
        let (a, _) = agent(&hub);
        let (b, _) = agent(&hub);
        let mut viewer = hub.watch(Some([b].into()));
        let net = |v: f64| {
            vec![
                Sample::new("net.bytes", v)
                    .label("iface", "en0")
                    .label("direction", "rx"),
            ]
        };
        for (id, t) in [(a, 0), (a, 1000), (b, 0), (b, 1000)] {
            hub.ingest(&id, t, net(t as f64), false);
        }
        assert_eq!(viewer.next().await.unwrap().machine, b);
    }

    #[test]
    fn own_cycles_reach_alert_rules() {
        let (hub, me) = hub();
        hub.ingest_own(&Batch {
            ts_ms: now_ms(),
            samples: vec![Sample::new("cpu.usage", 7.0)],
        });
        let rule = crate::alerts::Rule {
            metric: "cpu.usage".into(),
            above: Some(0.0),
            below: None,
            minutes: 1,
            machines: vec![],
            severity: crate::events::Severity::Error,
        };
        let mut a = crate::alerts::Alerts::new(vec![rule], 0);
        let views = hub.alert_views();
        assert_eq!(views.len(), 1, "{me:?}");
        assert!(a.check(1_000, &views).is_empty());
        assert_eq!(a.check(61_000, &hub.alert_views()).len(), 1);
    }
}
