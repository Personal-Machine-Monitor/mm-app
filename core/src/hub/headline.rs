//! The fleet card's numbers, picked by metric ID (the brief's custom-widget allowance). Every
//! other metric is rendered generically from its descriptor.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::collect::{MetricDesc, Sample, SeriesKey, fmt_value};

#[derive(Debug, Clone, Default, PartialEq, Serialize, utoipa::ToSchema)]
pub struct Headline {
    pub cpu_pct: Option<f64>,
    pub mem_pct: Option<f64>,
    pub hottest_c: Option<f64>,
    /// Bytes per second over all interfaces (the agent already leaves out loopback).
    pub net_rx: Option<f64>,
    pub net_tx: Option<f64>,
}

impl Headline {
    pub fn from_latest(latest: &BTreeMap<SeriesKey, Sample>) -> Self {
        let mut h = Self::default();
        for s in latest.values() {
            match s.id.as_str() {
                "cpu.usage" => h.cpu_pct = Some(s.value),
                "mem.usage" => h.mem_pct = Some(s.value),
                "thermal.temp" => {
                    h.hottest_c = Some(h.hottest_c.map_or(s.value, |t| t.max(s.value)))
                }
                "net.bytes" => {
                    let slot = if s.labels.get("direction").map(String::as_str) == Some("tx") {
                        &mut h.net_tx
                    } else {
                        &mut h.net_rx
                    };
                    *slot = Some(slot.unwrap_or(0.0) + s.value);
                }
                _ => {}
            }
        }
        h
    }
}

/// How a value stands against its descriptor's levels, as the dashboard colours it.
#[derive(Debug, Clone, Copy, Default, PartialEq, PartialOrd, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    #[default]
    Ok,
    /// at or past `warn`: amber
    Warn,
    /// at or past `crit`: red
    Bad,
}

/// What needs a look on a machine, for the tray menu: its values at amber or red.
#[derive(Debug, Clone, Default, PartialEq, Serialize, utoipa::ToSchema)]
pub struct Attention {
    /// The worst of them; `ok` when none (or the machine is offline).
    pub level: Level,
    /// How many values are amber or red.
    pub count: u32,
    /// The worst one as text, such as `Disk usage (/) 96.0%`: red before amber, then the
    /// furthest past its level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub worst: Option<String>,
}

impl Attention {
    pub fn from_latest(metrics: &[MetricDesc], latest: &BTreeMap<SeriesKey, Sample>) -> Self {
        let mut out = Self::default();
        let mut worst_past = 0.0;
        for s in latest.values() {
            let Some(d) = metrics.iter().find(|d| d.id == s.id) else {
                continue;
            };
            let (level, at) = match (d.crit, d.warn) {
                (Some(c), _) if s.value >= c => (Level::Bad, c),
                (_, Some(w)) if s.value >= w => (Level::Warn, w),
                _ => continue,
            };
            out.count += 1;
            // how far past its level, as a share of it, so 99% of a 95% line beats 96%
            let past = if at > 0.0 { s.value / at } else { s.value };
            if level > out.level || (level == out.level && past > worst_past) {
                out.level = level;
                worst_past = past;
                let labels: Vec<&str> = s.labels.values().map(String::as_str).collect();
                let labels = if labels.is_empty() {
                    String::new()
                } else {
                    format!(" ({})", labels.join(", "))
                };
                out.worst = Some(format!(
                    "{}{labels} {}",
                    d.title,
                    fmt_value(s.value, &d.unit)
                ));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::Kind;

    #[test]
    fn attention_picks_the_worst_value() {
        let disk = MetricDesc::new("disk.usage", "Disk usage", "%", Kind::Gauge, "storage")
            .labels(&["mount"])
            .levels(85.0, 95.0);
        let cpu =
            MetricDesc::new("cpu.usage", "CPU usage", "%", Kind::Gauge, "cpu").levels(80.0, 95.0);
        let free = MetricDesc::new("mem.usage", "Memory usage", "%", Kind::Gauge, "memory");
        let metrics = [disk, cpu, free];
        let at = |samples: Vec<Sample>| {
            let latest = samples.into_iter().map(|s| (s.key(), s)).collect();
            Attention::from_latest(&metrics, &latest)
        };
        assert_eq!(
            at(vec![
                Sample::new("cpu.usage", 10.0),
                Sample::new("mem.usage", 99.0)
            ]),
            Attention::default()
        );
        assert_eq!(
            at(vec![
                Sample::new("cpu.usage", 90.0),
                Sample::new("disk.usage", 96.0).label("mount", "/"),
                Sample::new("disk.usage", 99.0).label("mount", "/data"),
            ]),
            Attention {
                level: Level::Bad,
                count: 3,
                worst: Some("Disk usage (/data) 99.0%".into())
            }
        );
        assert_eq!(
            at(vec![Sample::new("cpu.usage", 81.0)]).worst.as_deref(),
            Some("CPU usage 81.0%")
        );
    }

    #[test]
    fn picks_and_sums_the_headline_metrics() {
        let samples = [
            Sample::new("cpu.usage", 12.0),
            Sample::new("thermal.temp", 40.0).label("sensor", "a"),
            Sample::new("thermal.temp", 55.0).label("sensor", "b"),
            Sample::new("net.bytes", 100.0)
                .label("iface", "en0")
                .label("direction", "rx"),
            Sample::new("net.bytes", 50.0)
                .label("iface", "en1")
                .label("direction", "rx"),
            Sample::new("net.bytes", 7.0)
                .label("iface", "en0")
                .label("direction", "tx"),
        ];
        let latest = samples.into_iter().map(|s| (s.key(), s)).collect();
        let h = Headline::from_latest(&latest);
        assert_eq!(
            h,
            Headline {
                cpu_pct: Some(12.0),
                mem_pct: None,
                hottest_c: Some(55.0),
                net_rx: Some(150.0),
                net_tx: Some(7.0)
            }
        );
    }
}
