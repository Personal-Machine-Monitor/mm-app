//! The collector contract (brief: Collector system). Nothing here knows about the network.

mod scheduler;

use std::collections::BTreeMap;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

pub use scheduler::Scheduler;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, serde::Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Gauge,
    /// Sent raw (monotonic total); the host computes the rate.
    Counter,
    State,
    Info,
}

#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct MetricDesc {
    pub id: String,
    pub title: String,
    pub unit: String,
    pub kind: Kind,
    pub labels: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
    pub group: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
    /// For people: what this is and what's normal (the UI's help tips).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
    /// Higher is worse: at `warn` the UI shows a warning, at `crit` a problem.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warn: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crit: Option<f64>,
}

impl MetricDesc {
    pub fn new(id: &str, title: &str, unit: &str, kind: Kind, group: &str) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            unit: unit.into(),
            kind,
            labels: Vec::new(),
            min: None,
            max: None,
            group: group.into(),
            hint: None,
            help: None,
            warn: None,
            crit: None,
        }
    }

    pub fn help(mut self, text: &str) -> Self {
        self.help = Some(text.into());
        self
    }

    /// Warning and problem levels; higher is worse.
    pub fn levels(mut self, warn: f64, crit: f64) -> Self {
        (self.warn, self.crit) = (Some(warn), Some(crit));
        self
    }

    pub fn labels(mut self, keys: &[&str]) -> Self {
        self.labels = keys.iter().map(|k| k.to_string()).collect();
        self
    }

    pub fn range(mut self, min: f64, max: f64) -> Self {
        (self.min, self.max) = (Some(min), Some(max));
        self
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, utoipa::ToSchema)]
pub struct Sample {
    pub id: String,
    /// Sorted, so serialising gives canonical JSON.
    pub labels: BTreeMap<String, String>,
    pub value: f64,
    /// State/Info values travel here instead of `value`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl Sample {
    pub fn new(id: &str, value: f64) -> Self {
        Self {
            id: id.into(),
            labels: BTreeMap::new(),
            value,
            text: None,
        }
    }

    pub fn label(mut self, key: &str, value: impl Into<String>) -> Self {
        self.labels.insert(key.into(), value.into());
        self
    }
}

/// A series is a metric ID plus one set of label values.
pub type SeriesKey = (String, BTreeMap<String, String>);

impl Sample {
    pub fn key(&self) -> SeriesKey {
        (self.id.clone(), self.labels.clone())
    }
}

/// Forgets the series a collection cycle shows are gone: the cycle has their metric (a collector
/// reports all of its series at once) but not them, such as a disk that was ejected.
pub fn forget_gone<V>(latest: &mut BTreeMap<SeriesKey, V>, samples: &[Sample]) {
    let ids: std::collections::HashSet<&str> = samples.iter().map(|s| s.id.as_str()).collect();
    let keys: std::collections::HashSet<SeriesKey> = samples.iter().map(Sample::key).collect();
    latest.retain(|k, _| !ids.contains(k.0.as_str()) || keys.contains(k));
}

/// Static facts about a machine, sent once per connection in `Hello`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct MachineInfo {
    pub hostname: String,
    pub os: String,
    pub os_version: String,
    pub arch: String,
    pub cpu_model: String,
    pub cores: u32,
    pub ram_bytes: u64,
    pub agent_version: String,
    /// The machine's configured role: agent, host or both.
    pub role: String,
    /// Its display name: config `name`, else the hostname. Empty from agents before 1.4, whose
    /// hosts keep the name from pairing.
    #[serde(default)]
    pub name: String,
    /// Where its config.toml is (1.5). Empty from older agents.
    #[serde(default)]
    pub config_path: String,
}

/// One collection cycle: one message on the wire, never one per metric.
#[derive(Debug, Clone, Serialize)]
pub struct Batch {
    pub ts_ms: i64,
    pub samples: Vec<Sample>,
}

pub trait Collector: Send {
    /// "cpu", "thermal"; also the key for `[collectors.<name>]` in config.
    fn name(&self) -> &str;
    fn describe(&self) -> Vec<MetricDesc>;
    /// The idle interval. Collectors at 30 s or less run every second in live mode.
    fn default_interval(&self) -> Duration;
    /// `Ok`, or why this collector can't run on this machine (shown to the user).
    fn supported(&self) -> Result<(), String>;
    /// Blocking. Runs on a blocking thread and must return within the scheduler's deadline (500 ms);
    /// slow sources cache internally.
    fn collect(&mut self, emit: &mut dyn FnMut(Sample)) -> anyhow::Result<()>;
}

/// A value for people, by UCUM unit: SI prefixes for rates, IEC for sizes (brief: UI behaviour).
/// The CLI and the tray's needs-a-look text use it; the dashboard has its own (ui/src/lib/format.ts).
pub fn fmt_value(x: f64, unit: &str) -> String {
    let scaled = |x: f64, base: f64, units: &[&str]| {
        let mut i = 0;
        let mut x = x;
        while x.abs() >= base && i + 1 < units.len() {
            x /= base;
            i += 1;
        }
        format!("{x:.1} {}", units[i])
    };
    match unit {
        "%" => format!("{x:.1}%"),
        "Cel" => format!("{x:.0}°C"),
        "By/s" => scaled(x, 1000.0, &["B/s", "kB/s", "MB/s", "GB/s"]),
        "By" => scaled(x, 1024.0, &["B", "KiB", "MiB", "GiB", "TiB"]),
        "bit/s" => scaled(x, 1000.0, &["bit/s", "kbit/s", "Mbit/s", "Gbit/s"]),
        "s" => format!("{:.1}d", x / 86400.0),
        "" | "1" => format!("{x:.2}"),
        u if x.fract() == 0.0 => format!("{x:.0} {u}"),
        u => format!("{x:.2} {u}"),
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Per-collector test: whatever it emits must match what it describes.
#[cfg(test)]
pub fn assert_well_formed(c: &mut dyn Collector) {
    use std::collections::BTreeSet;

    if let Err(why) = c.supported() {
        eprintln!("skipping {}: {why}", c.name());
        return;
    }
    let descs = c.describe();
    let ids: BTreeSet<_> = descs.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(ids.len(), descs.len(), "{}: duplicate metric ids", c.name());

    let mut samples = Vec::new();
    for _ in 0..2 {
        // twice, so collectors that measure between runs (CPU) emit too
        let mut run = Vec::new();
        c.collect(&mut |s| run.push(s)).unwrap();
        let series: BTreeSet<_> = run.iter().map(|s| (&s.id, &s.labels)).collect();
        assert_eq!(
            series.len(),
            run.len(),
            "{}: the same series twice in one run",
            c.name()
        );
        samples.extend(run);
        std::thread::sleep(Duration::from_millis(250));
    }
    assert!(!samples.is_empty(), "{} emitted nothing", c.name());

    for s in &samples {
        let d = descs
            .iter()
            .find(|d| d.id == s.id)
            .unwrap_or_else(|| panic!("{} is not described", s.id));
        let keys: Vec<_> = s.labels.keys().cloned().collect();
        let mut want = d.labels.clone();
        want.sort();
        assert_eq!(keys, want, "{}: labels don't match the descriptor", s.id);
        assert!(s.value.is_finite(), "{} = {}", s.id, s.value);
        if let (Some(min), Some(max)) = (d.min, d.max) {
            assert!(
                s.value >= min - 1e-6 && s.value <= max + 1e-6,
                "{} = {} outside {min}..{max}",
                s.id,
                s.value
            );
        }
    }
}
