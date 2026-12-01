//! One timer for all collectors (brief: Adaptive reporting). See docs/architecture.md §3.

use std::sync::{Arc, Mutex, TryLockError};
use std::time::Duration;

use tokio::sync::watch;
use tokio::time::{Instant, sleep_until, timeout_at};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::{Batch, Collector, Sample, now_ms};
use crate::config::Config;

/// Collectors whose idle interval is at most this run every `LIVE_INTERVAL` in live mode.
const FAST_MAX: Duration = Duration::from_secs(30);
const LIVE_INTERVAL: Duration = Duration::from_secs(1);
const DEFAULT_DEADLINE: Duration = Duration::from_millis(500);
/// A collector's first run may set things up (Windows performance counters, WMI) and take far
/// longer than later runs; seen at about 0.5 s for CPU on Windows.
const FIRST_RUN_DEADLINE: Duration = Duration::from_secs(5);
const MIN_INTERVAL: Duration = Duration::from_millis(10);

pub struct Scheduler {
    entries: Vec<Entry>,
    /// true while any host is watching this node live.
    live: watch::Receiver<bool>,
    deadline: Duration,
    first_deadline: Duration,
}

struct Entry {
    name: String,
    idle: Duration,
    override_: Option<Duration>,
    /// Locked for the whole run, so a run that outlives its deadline makes the next attempt skip
    /// instead of stacking up threads.
    collector: Arc<Mutex<Box<dyn Collector>>>,
    next: Instant,
    failing: bool,
    /// Set once the first run has been attempted; until then `first_deadline` applies.
    warmed: bool,
}

impl Entry {
    fn interval(&self, live: bool) -> Duration {
        interval(self.idle, self.override_, live)
    }
}

/// Config override wins; otherwise fast collectors speed up in live mode.
fn interval(idle: Duration, override_: Option<Duration>, live: bool) -> Duration {
    let iv = override_.unwrap_or(if live && idle <= FAST_MAX {
        LIVE_INTERVAL
    } else {
        idle
    });
    iv.max(MIN_INTERVAL)
}

/// The first multiple of `iv` after `now`, counted from `start`. Every collector shares `start`,
/// so collectors with the same interval (or multiples of it) land in the same cycle.
fn align_up(start: Instant, now: Instant, iv: Duration) -> Instant {
    let k = now.saturating_duration_since(start).as_nanos() / iv.as_nanos() + 1;
    start + Duration::from_nanos((iv.as_nanos() * k) as u64)
}

enum Outcome {
    Done(Vec<Sample>),
    Busy,
    Failed(String),
}

enum Wake {
    Due,
    ModeChanged,
}

impl Scheduler {
    pub fn new(
        collectors: Vec<Box<dyn Collector>>,
        cfg: &Config,
        live: watch::Receiver<bool>,
    ) -> Self {
        let now = Instant::now();
        let entries = collectors
            .into_iter()
            .map(|c| Entry {
                name: c.name().to_string(),
                idle: c.default_interval(),
                override_: cfg.interval_override(c.name()),
                collector: Arc::new(Mutex::new(c)),
                next: now,
                failing: false,
                warmed: false,
            })
            .collect();
        Self {
            entries,
            live,
            deadline: DEFAULT_DEADLINE,
            first_deadline: FIRST_RUN_DEADLINE,
        }
    }

    /// Runs until `cancel`, handing each non-empty cycle to `sink`.
    pub async fn run(mut self, cancel: CancellationToken, mut sink: impl FnMut(Batch)) {
        if self.entries.is_empty() {
            warn!("no collectors enabled");
            return cancel.cancelled().await;
        }
        let start = Instant::now();
        for e in &mut self.entries {
            e.next = start;
        }
        loop {
            let next = self
                .entries
                .iter()
                .map(|e| e.next)
                .min()
                .expect("checked non-empty");
            let wake = tokio::select! {
                _ = cancel.cancelled() => return,
                // A dropped sender disables this branch; the timer keeps working.
                Ok(()) = self.live.changed() => Wake::ModeChanged,
                _ = sleep_until(next) => Wake::Due,
            };
            let live = *self.live.borrow();
            if let Wake::ModeChanged = wake {
                info!(live, "rate mode changed");
                let now = Instant::now();
                for e in &mut self.entries {
                    e.next = align_up(start, now, e.interval(live));
                }
                continue;
            }

            let ts_ms = now_ms();
            let now = Instant::now();
            let due: Vec<usize> = (0..self.entries.len())
                .filter(|&i| self.entries[i].next <= now)
                .collect();
            let samples = self.run_due(&due).await;
            let after = Instant::now();
            for &i in &due {
                let e = &mut self.entries[i];
                e.next = align_up(start, after, e.interval(live));
            }
            if !samples.is_empty() {
                sink(Batch { ts_ms, samples });
            }
        }
    }

    /// Runs the due collectors concurrently and waits for each until its deadline.
    async fn run_due(&mut self, due: &[usize]) -> Vec<Sample> {
        let started = Instant::now();
        let handles: Vec<_> = due
            .iter()
            .map(|&i| {
                let collector = self.entries[i].collector.clone();
                tokio::task::spawn_blocking(move || {
                    let mut c = match collector.try_lock() {
                        Ok(c) => c,
                        Err(TryLockError::WouldBlock) => return Outcome::Busy,
                        Err(TryLockError::Poisoned(_)) => {
                            return Outcome::Failed("panicked in an earlier run".into());
                        }
                    };
                    let mut out = Vec::new();
                    match c.collect(&mut |s| out.push(s)) {
                        Ok(()) => Outcome::Done(out),
                        Err(e) => Outcome::Failed(format!("{e:#}")),
                    }
                })
            })
            .collect();

        let mut samples = Vec::new();
        for (&i, handle) in due.iter().zip(handles) {
            let limit = if self.entries[i].warmed {
                self.deadline
            } else {
                self.first_deadline
            };
            let outcome = match timeout_at(started + limit, handle).await {
                Ok(Ok(outcome)) => outcome,
                Ok(Err(join)) => Outcome::Failed(format!("panicked: {join}")),
                // the thread keeps running and holds the lock; later cycles skip it until it returns
                Err(_) => Outcome::Failed(format!("missed its {limit:?} deadline")),
            };
            let e = &mut self.entries[i];
            e.warmed = true;
            match outcome {
                Outcome::Done(s) => {
                    if e.failing {
                        info!(collector = %e.name, "collector recovered");
                        e.failing = false;
                    }
                    samples.extend(s);
                }
                Outcome::Busy => debug!(collector = %e.name, "previous run still going, skipped"),
                // logged on the transition only, so a broken collector doesn't flood the log
                Outcome::Failed(why) if !e.failing => {
                    warn!(collector = %e.name, "collection failed: {why}");
                    e.failing = true;
                }
                Outcome::Failed(_) => {}
            }
        }
        samples
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::super::{Kind, MetricDesc};
    use super::*;

    struct Fake {
        name: &'static str,
        every: Duration,
        sleep: Duration,
        calls: Arc<AtomicUsize>,
    }

    impl Fake {
        fn boxed(
            name: &'static str,
            every_ms: u64,
            sleep_ms: u64,
        ) -> (Box<dyn Collector>, Arc<AtomicUsize>) {
            let calls = Arc::new(AtomicUsize::new(0));
            let every = Duration::from_millis(every_ms);
            let sleep = Duration::from_millis(sleep_ms);
            (
                Box::new(Self {
                    name,
                    every,
                    sleep,
                    calls: calls.clone(),
                }),
                calls,
            )
        }
    }

    impl Collector for Fake {
        fn name(&self) -> &str {
            self.name
        }
        fn describe(&self) -> Vec<MetricDesc> {
            vec![MetricDesc::new(
                self.name,
                self.name,
                "1",
                Kind::Gauge,
                "system",
            )]
        }
        fn default_interval(&self) -> Duration {
            self.every
        }
        fn supported(&self) -> Result<(), String> {
            Ok(())
        }
        fn collect(&mut self, emit: &mut dyn FnMut(Sample)) -> anyhow::Result<()> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(self.sleep);
            emit(Sample::new(self.name, 1.0));
            Ok(())
        }
    }

    async fn run_for(sched: Scheduler, ms: u64) -> Vec<Batch> {
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            stop.cancel();
        });
        let mut batches = Vec::new();
        sched.run(cancel, |b| batches.push(b)).await;
        batches
    }

    fn has(b: &Batch, id: &str) -> bool {
        b.samples.iter().any(|s| s.id == id)
    }

    #[test]
    fn live_mode_speeds_up_fast_collectors_only() {
        let s = Duration::from_secs;
        assert_eq!(interval(s(30), None, false), s(30));
        assert_eq!(interval(s(30), None, true), s(1));
        assert_eq!(interval(s(300), None, true), s(300));
        assert_eq!(interval(s(30), Some(s(10)), true), s(10));
    }

    #[test]
    fn align_up_is_strictly_after_now_on_the_grid() {
        let start = Instant::now();
        let iv = Duration::from_secs(30);
        assert_eq!(align_up(start, start, iv), start + iv);
        assert_eq!(
            align_up(start, start + Duration::from_secs(31), iv),
            start + iv * 2
        );
        assert_eq!(align_up(start, start + iv * 2, iv), start + iv * 3);
    }

    #[tokio::test]
    async fn collectors_on_the_same_grid_share_a_batch() {
        let (a, _) = Fake::boxed("a", 100, 0);
        let (b, _) = Fake::boxed("b", 100, 0);
        let (slow, _) = Fake::boxed("slow", 200, 0);
        let (_tx, rx) = watch::channel(false);
        let batches = run_for(
            Scheduler::new(vec![a, b, slow], &Config::default(), rx),
            650,
        )
        .await;

        assert!(batches.len() >= 5, "only {} cycles", batches.len());
        assert!(
            ["a", "b", "slow"].iter().all(|id| has(&batches[0], id)),
            "first cycle runs everything"
        );
        assert!(
            batches
                .iter()
                .filter(|b| has(b, "slow"))
                .all(|b| has(b, "a") && has(b, "b"))
        );
        assert!(
            batches.iter().any(|b| !has(b, "slow")),
            "slow ran every cycle"
        );
    }

    #[tokio::test]
    async fn a_hung_collector_is_skipped_not_awaited() {
        let (fast, _) = Fake::boxed("fast", 100, 0);
        let (hung, hung_calls) = Fake::boxed("hung", 100, 350);
        let (_tx, rx) = watch::channel(false);
        let mut sched = Scheduler::new(vec![fast, hung], &Config::default(), rx);
        sched.deadline = Duration::from_millis(50);
        sched.first_deadline = sched.deadline;
        let batches = run_for(sched, 1000).await;

        let fast_cycles = batches.iter().filter(|b| has(b, "fast")).count();
        assert!(
            fast_cycles >= 7,
            "fast collector ran only {fast_cycles} times"
        );
        assert!(
            !batches.iter().any(|b| has(b, "hung")),
            "a run past its deadline must be dropped"
        );
        let calls = hung_calls.load(Ordering::SeqCst);
        assert!(
            calls <= 4,
            "hung collector started {calls} times; in-flight runs must be skipped"
        );
    }

    #[tokio::test]
    async fn the_first_run_gets_a_longer_deadline() {
        // like CPU on Windows: the first run is slow, later ones would be too if they overran
        let (slow, _) = Fake::boxed("slow", 200, 100);
        let (_tx, rx) = watch::channel(false);
        let mut sched = Scheduler::new(vec![slow], &Config::default(), rx);
        sched.deadline = Duration::from_millis(50);
        let batches = run_for(sched, 700).await;

        assert!(
            has(&batches[0], "slow"),
            "first run should be allowed to finish"
        );
        assert_eq!(
            batches.iter().filter(|b| has(b, "slow")).count(),
            1,
            "later runs keep the short deadline"
        );
    }

    #[tokio::test]
    async fn switching_to_live_reschedules() {
        let (c, calls) = Fake::boxed("c", 30_000, 0);
        let (tx, rx) = watch::channel(false);
        let cancel = CancellationToken::new();
        let stop = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(100)).await;
            tx.send(true).unwrap();
            tokio::time::sleep(Duration::from_millis(2200)).await;
            stop.cancel();
        });
        Scheduler::new(vec![c], &Config::default(), rx)
            .run(cancel, |_| {})
            .await;
        // t=0 at startup, then every second once live: at least 2 more
        assert!(
            calls.load(Ordering::SeqCst) >= 3,
            "ran {} times",
            calls.load(Ordering::SeqCst)
        );
    }
}
