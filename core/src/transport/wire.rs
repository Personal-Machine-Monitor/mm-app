//! Turning batches into protobuf and back: series refs and the delta filter (ADR 0004).

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use prost::Message;

use crate::collect::{Kind, MachineInfo, MetricDesc, Sample, SeriesKey};
use crate::proto as pb;

pub const PROTO_MAJOR: u32 = 1;
pub const PROTO_MINOR: u32 = 5; // 1.5: MachineInfo.config_path; 1.4: MachineInfo.name; 1.1: fleet pairing (Vouch, Revoke, Welcome.cohosts); 1.2: View*;
// 1.3: EventBatch (agents send events only to hosts at 1.3 or later, which store them)
/// Every series is re-sent at least this often, so a host can tell "unchanged" from "lost".
const RESEND_AFTER: Duration = Duration::from_secs(60);
/// A gauge moving less than this fraction of its range (or of its last value) isn't re-sent.
const GAUGE_THRESHOLD: f64 = 0.005;

pub fn encode(msg: pb::envelope::Msg, ts_ms: i64) -> Vec<u8> {
    pb::Envelope {
        ts_ms,
        msg: Some(msg),
    }
    .encode_to_vec()
}

pub fn decode(bytes: &[u8]) -> Result<(i64, pb::envelope::Msg)> {
    let env = pb::Envelope::decode(bytes).context("malformed frame")?;
    Ok((env.ts_ms, env.msg.context("empty frame")?))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub value: f64,
    pub text: Option<String>,
}

impl From<&Sample> for Value {
    fn from(s: &Sample) -> Self {
        Self {
            value: s.value,
            text: s.text.clone(),
        }
    }
}

struct Sent {
    value: Value,
    at: Instant,
}

/// Agent side, one per connection: assigns refs and drops points that haven't really changed.
pub struct Encoder {
    refs: HashMap<SeriesKey, u32>,
    sent: HashMap<u32, Sent>,
    /// Per metric ID: kind and range, for the threshold.
    rules: HashMap<String, (Kind, Option<(f64, f64)>)>,
}

impl Encoder {
    pub fn new(descs: &[MetricDesc]) -> Self {
        let rules = descs
            .iter()
            .map(|d| (d.id.clone(), (d.kind, d.min.zip(d.max))))
            .collect();
        Self {
            refs: HashMap::new(),
            sent: HashMap::new(),
            rules,
        }
    }

    /// Every known series with fresh refs; the host resets its table on receipt.
    pub fn snapshot(&mut self, latest: &BTreeMap<SeriesKey, Value>, now: Instant) -> pb::Batch {
        self.refs.clear();
        self.sent.clear();
        let mut batch = pb::Batch::default();
        for (key, value) in latest {
            let r = self.assign(key, &mut batch);
            batch.points.push(point(r, value));
            self.sent.insert(
                r,
                Sent {
                    value: value.clone(),
                    at: now,
                },
            );
        }
        batch
    }

    /// Only points worth sending. Empty if nothing changed.
    pub fn delta(&mut self, samples: &[Sample], now: Instant) -> pb::Batch {
        let mut batch = pb::Batch::default();
        for s in samples {
            let key = s.key();
            let r = match self.refs.get(&key) {
                Some(&r) => r,
                None => self.assign(&key, &mut batch),
            };
            let value = Value::from(s);
            let (kind, range) = self
                .rules
                .get(&s.id)
                .copied()
                .unwrap_or((Kind::Gauge, None));
            if worth_sending(kind, range, self.sent.get(&r), &value, now) {
                batch.points.push(point(r, &value));
                self.sent.insert(r, Sent { value, at: now });
            }
        }
        batch
    }

    fn assign(&mut self, key: &SeriesKey, batch: &mut pb::Batch) -> u32 {
        let r = self.refs.len() as u32;
        self.refs.insert(key.clone(), r);
        batch.defs.push(pb::SeriesDef {
            r#ref: r,
            metric_id: key.0.clone(),
            labels: key.1.clone().into_iter().collect(),
        });
        r
    }
}

fn point(r: u32, v: &Value) -> pb::Point {
    pb::Point {
        r#ref: r,
        value: v.value,
        text: v.text.clone().unwrap_or_default(),
    }
}

fn worth_sending(
    kind: Kind,
    range: Option<(f64, f64)>,
    last: Option<&Sent>,
    v: &Value,
    now: Instant,
) -> bool {
    let Some(last) = last else { return true };
    if now.duration_since(last.at) >= RESEND_AFTER || v.text != last.value.text {
        return true;
    }
    if kind != Kind::Gauge {
        return v.value != last.value.value;
    }
    let threshold = match range {
        Some((min, max)) => GAUGE_THRESHOLD * (max - min),
        None => GAUGE_THRESHOLD * last.value.value.abs(),
    };
    (v.value - last.value.value).abs() > threshold
}

/// Host side, one per connection: maps refs back to series.
#[derive(Default)]
pub struct Decoder {
    refs: HashMap<u32, SeriesKey>,
}

impl Decoder {
    pub fn apply(&mut self, batch: pb::Batch, snapshot: bool) -> Vec<Sample> {
        if snapshot {
            self.refs.clear();
        }
        for d in batch.defs {
            self.refs
                .insert(d.r#ref, (d.metric_id, d.labels.into_iter().collect()));
        }
        batch
            .points
            .into_iter()
            .filter_map(|p| {
                let Some((id, labels)) = self.refs.get(&p.r#ref) else {
                    tracing::debug!(r = p.r#ref, "point for an unknown series ref, dropped");
                    return None;
                };
                Some(Sample {
                    id: id.clone(),
                    labels: labels.clone(),
                    value: p.value,
                    text: (!p.text.is_empty()).then_some(p.text),
                })
            })
            .collect()
    }
}

pub fn hello(info: &MachineInfo, descs: &[MetricDesc]) -> pb::envelope::Msg {
    pb::envelope::Msg::Hello(pb::Hello {
        proto_major: PROTO_MAJOR,
        proto_minor: PROTO_MINOR,
        machine: Some(pb::MachineInfo {
            hostname: info.hostname.clone(),
            os: info.os.clone(),
            os_version: info.os_version.clone(),
            arch: info.arch.clone(),
            cpu_model: info.cpu_model.clone(),
            cores: info.cores,
            ram_bytes: info.ram_bytes,
            agent_version: info.agent_version.clone(),
            role: info.role.clone(),
            name: info.name.clone(),
            config_path: info.config_path.clone(),
        }),
        metrics: descs.iter().map(desc_to_pb).collect(),
        compression: vec![],
    })
}

/// Text another machine sent about itself, as it's shown here (dashboard, CLI, menu): one line,
/// no control characters, at most `max` characters.
fn shown(s: String, max: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(max).collect()
}

pub fn from_hello(h: pb::Hello) -> (MachineInfo, Vec<MetricDesc>) {
    let m = h.machine.unwrap_or_default();
    let info = MachineInfo {
        hostname: shown(m.hostname, 255),
        os: shown(m.os, 64),
        os_version: shown(m.os_version, 64),
        arch: shown(m.arch, 32),
        cpu_model: shown(m.cpu_model, 128),
        cores: m.cores,
        ram_bytes: m.ram_bytes,
        agent_version: shown(m.agent_version, 64),
        role: shown(m.role, 16),
        name: shown(m.name, 64),
        config_path: shown(m.config_path, 1024),
    };
    (info, h.metrics.into_iter().map(desc_from_pb).collect())
}

fn desc_to_pb(d: &MetricDesc) -> pb::MetricDesc {
    let kind = match d.kind {
        Kind::Gauge => pb::Kind::Gauge,
        Kind::Counter => pb::Kind::Counter,
        Kind::State => pb::Kind::State,
        Kind::Info => pb::Kind::Info,
    };
    pb::MetricDesc {
        id: d.id.clone(),
        title: d.title.clone(),
        unit: d.unit.clone(),
        kind: kind as i32,
        labels: d.labels.clone(),
        min: d.min,
        max: d.max,
        group: d.group.clone(),
        hint: d.hint.clone().unwrap_or_default(),
        help: d.help.clone().unwrap_or_default(),
        warn: d.warn,
        crit: d.crit,
    }
}

fn desc_from_pb(d: pb::MetricDesc) -> MetricDesc {
    // newer agents may send kinds this host doesn't know; render those as gauges
    let kind = match pb::Kind::try_from(d.kind) {
        Ok(pb::Kind::Counter) => Kind::Counter,
        Ok(pb::Kind::State) => Kind::State,
        Ok(pb::Kind::Info) => Kind::Info,
        _ => Kind::Gauge,
    };
    MetricDesc {
        id: shown(d.id, 128),
        title: shown(d.title, 128),
        unit: shown(d.unit, 16),
        kind,
        labels: d.labels.into_iter().map(|k| shown(k, 64)).collect(),
        min: d.min,
        max: d.max,
        group: shown(d.group, 32),
        hint: (!d.hint.is_empty()).then(|| shown(d.hint, 256)),
        help: (!d.help.is_empty()).then(|| shown(d.help, 2048)),
        warn: d.warn,
        crit: d.crit,
    }
}

pub fn rate_mode(live: bool, ttl: Duration) -> pb::envelope::Msg {
    let mode = if live {
        pb::rate_mode::Mode::Live
    } else {
        pb::rate_mode::Mode::Idle
    };
    pb::envelope::Msg::RateMode(pb::RateMode {
        mode: mode as i32,
        ttl_s: ttl.as_secs() as u32,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gauge(id: &str, v: f64) -> Sample {
        Sample::new(id, v)
    }

    #[test]
    fn deltas_skip_small_gauge_moves_and_resend_after_a_minute() {
        let descs =
            vec![MetricDesc::new("cpu.usage", "", "%", Kind::Gauge, "cpu").range(0.0, 100.0)];
        let mut enc = Encoder::new(&descs);
        let t0 = Instant::now();
        let first = enc.delta(&[gauge("cpu.usage", 10.0)], t0);
        assert_eq!((first.defs.len(), first.points.len()), (1, 1));
        let small = enc.delta(&[gauge("cpu.usage", 10.4)], t0 + Duration::from_secs(1));
        assert!(
            small.points.is_empty() && small.defs.is_empty(),
            "0.4 of a 0-100 range is under 0.5 %"
        );
        let big = enc.delta(&[gauge("cpu.usage", 11.0)], t0 + Duration::from_secs(2));
        assert_eq!(big.points.len(), 1);
        let stale = enc.delta(&[gauge("cpu.usage", 11.0)], t0 + Duration::from_secs(63));
        assert_eq!(stale.points.len(), 1, "every series at least once a minute");
    }

    #[test]
    fn counters_send_any_change() {
        let descs = vec![MetricDesc::new(
            "net.bytes",
            "",
            "By",
            Kind::Counter,
            "network",
        )];
        let mut enc = Encoder::new(&descs);
        let t0 = Instant::now();
        enc.delta(&[gauge("net.bytes", 1_000_000_000.0)], t0);
        assert_eq!(
            enc.delta(&[gauge("net.bytes", 1_000_000_001.0)], t0)
                .points
                .len(),
            1
        );
        assert!(
            enc.delta(&[gauge("net.bytes", 1_000_000_001.0)], t0)
                .points
                .is_empty()
        );
    }

    #[test]
    fn decoder_round_trips_snapshot_then_delta() {
        let descs =
            vec![MetricDesc::new("disk.used", "", "By", Kind::Gauge, "storage").labels(&["mount"])];
        let mut enc = Encoder::new(&descs);
        let mut dec = Decoder::default();
        let t0 = Instant::now();
        let s = Sample::new("disk.used", 5.0).label("mount", "/");
        let mut latest = BTreeMap::new();
        latest.insert(s.key(), Value::from(&s));

        let snap = enc.snapshot(&latest, t0);
        let bytes = encode(pb::envelope::Msg::Snapshot(snap), 1);
        let (_, pb::envelope::Msg::Snapshot(snap)) = decode(&bytes).unwrap() else {
            panic!()
        };
        assert_eq!(dec.apply(snap, true), vec![s.clone()]);

        let new_series = Sample::new("disk.used", 9.0).label("mount", "/data");
        let delta = enc.delta(std::slice::from_ref(&new_series), t0);
        assert_eq!(
            dec.apply(delta, false),
            vec![new_series],
            "new series arrive with their def"
        );
    }

    #[test]
    fn hello_round_trips() {
        let info = MachineInfo {
            hostname: "mac".into(),
            cores: 12,
            config_path: "/etc/mm/config.toml".into(),
            ..Default::default()
        };
        let descs =
            vec![MetricDesc::new("cpu.usage", "CPU", "%", Kind::Gauge, "cpu").range(0.0, 100.0)];
        let pb::envelope::Msg::Hello(h) = hello(&info, &descs) else {
            panic!()
        };
        assert_eq!(from_hello(h), (info, descs));
    }

    #[test]
    fn what_a_machine_says_about_itself_is_cleaned() {
        let info = MachineInfo {
            hostname: "box\x1b]0;evil\x07".into(),
            config_path: "x".repeat(5000),
            ..Default::default()
        };
        let pb::envelope::Msg::Hello(h) = hello(&info, &[]) else {
            panic!()
        };
        let (got, _) = from_hello(h);
        assert_eq!(got.hostname, "box]0;evil");
        assert_eq!(got.config_path.len(), 1024);
    }
}
