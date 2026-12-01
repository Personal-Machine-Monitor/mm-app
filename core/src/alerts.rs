//! Alert rules on a host (brief phase 5): a metric above or below a value for some minutes, or a
//! machine offline for some minutes. Checked every 15 s against the hub's latest values; each one
//! that starts or ends is an event (`Origin::Derived`, source `alert`) in the machine's history,
//! and those still going are what `GET /api/v1/alerts` and the desktop app's notifications show.
//! Rules are this host's own (config `alerts`); nothing is sent to the machines.
//!
//! Red values are watched too, without a rule: whatever the dashboard shows red (a value at or
//! above its metric's `crit` level) is an alert at once, with a count of how often that value has
//! gone red in the last hour. It stays until the value has stayed clear for an hour, so a value
//! that keeps going red and back makes one alert with a rising count, not a stream of them.
//!
//! ponytail: what's firing is only in memory, so a restart forgets it; one still true fires again
//! once its minutes pass. Keep it on disk if repeat notifications after a restart get annoying.

use std::collections::{BTreeMap, HashMap, VecDeque};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::collect::{MetricDesc, Sample};
use crate::events::{Event, Origin, Severity};
use crate::pairing::NodeId;

/// `metric` for a machine that has stopped reporting.
pub const OFFLINE: &str = "offline";
pub const MAX_RULES: usize = 50;
pub const CHECK_EVERY: std::time::Duration = std::time::Duration::from_secs(15);
/// A red value's alert counts the times it went red in this window, and ends after this long clear.
pub const RED_WINDOW_MS: i64 = 60 * 60_000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Rule {
    /// A metric ID (`cpu.usage`, `disk.usage`, …), or `offline`.
    pub metric: String,
    /// Fires when the value is above this…
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub above: Option<f64>,
    /// …or below this (one of the two; neither for `offline`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub below: Option<f64>,
    /// For this long (1 to 1440 minutes) before it fires.
    pub minutes: u32,
    /// Full machine IDs; empty means every machine.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub machines: Vec<String>,
    #[serde(default = "warning")]
    #[schema(value_type = String)]
    pub severity: Severity,
}

fn warning() -> Severity {
    Severity::Warning
}

impl Rule {
    pub fn check(&self) -> Result<(), String> {
        let m = self.metric.trim();
        if m.is_empty() || m.len() > 64 || m.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("a metric is an ID such as disk.usage, or offline".into());
        }
        let limits = [self.above, self.below];
        if m == OFFLINE {
            if limits.iter().any(Option::is_some) {
                return Err("an offline rule takes no above or below".into());
            }
        } else if limits.iter().flatten().count() != 1
            || limits.iter().flatten().any(|v| !v.is_finite())
        {
            return Err(format!("{m}: give one number, above or below"));
        }
        if !(1..=1440).contains(&self.minutes) {
            return Err("minutes are 1 to 1440".into());
        }
        if let Some(bad) = self
            .machines
            .iter()
            .find(|id| id.parse::<NodeId>().is_err())
        {
            return Err(format!("{bad} isn't a machine ID"));
        }
        Ok(())
    }

    fn applies_to(&self, id: &NodeId) -> bool {
        self.machines.is_empty()
            || self
                .machines
                .iter()
                .any(|m| m.parse::<NodeId>().ok() == Some(*id))
    }

    /// Whether a value breaks the rule.
    fn broken(&self, v: f64) -> bool {
        self.above.is_some_and(|a| v > a) || self.below.is_some_and(|b| v < b)
    }
}

/// What a host watches out of the box: full disks and memory, and machines that go quiet. CPU is
/// left out: build servers sit at 100% for hours, and that's them working.
pub fn defaults() -> Vec<Rule> {
    let rule = |metric: &str, above: Option<f64>| Rule {
        metric: metric.into(),
        above,
        below: None,
        minutes: 10,
        machines: vec![],
        severity: Severity::Warning,
    };
    vec![
        rule("disk.usage", Some(90.0)),
        rule("mem.usage", Some(95.0)),
        rule(OFFLINE, None),
    ]
}

/// One machine as the hub knows it, for checking.
pub struct View {
    pub id: NodeId,
    pub name: String,
    pub online: bool,
    pub last_seen_ms: i64,
    pub metrics: Vec<MetricDesc>,
    pub latest: Vec<Sample>,
}

/// An alert that's going on now.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Firing {
    /// Which rule (its place in the list).
    pub rule: usize,
    #[schema(value_type = String)]
    pub machine: NodeId,
    pub name: String,
    /// "Disk usage (/) above 90%"
    pub title: String,
    #[schema(value_type = String)]
    pub severity: Severity,
    /// When the rule started being broken (ms).
    pub since_ms: i64,
    /// The latest value, for metric rules.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
}

/// A value the dashboard shows red, now or within the last hour.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Red {
    #[schema(value_type = String)]
    pub machine: NodeId,
    pub name: String,
    /// "CPU usage at or above 95%"
    pub title: String,
    /// Always "error": red is a problem.
    #[schema(value_type = String)]
    pub severity: Severity,
    /// When it first went red, this time round (ms).
    pub since_ms: i64,
    /// When it was last seen red (ms).
    pub last_ms: i64,
    /// Red right now.
    pub now: bool,
    /// Times it went red in the last hour (at least 1).
    pub count: usize,
    /// The latest value.
    pub value: f64,
}

/// Rule, machine, and series labels.
type Key = (usize, NodeId, BTreeMap<String, String>);
/// Machine, metric, and series labels.
type RedKey = (NodeId, String, BTreeMap<String, String>);

struct RedTrack {
    since_ms: i64,
    last_ms: i64,
    now: bool,
    /// When it went red, within the window
    starts: VecDeque<i64>,
    /// Times it went red since `since_ms`, for the message when it ends
    total: usize,
    value: f64,
    what: String,
}

struct Track {
    since_ms: i64,
    value: Option<f64>,
    /// "Disk usage (/) above 90%"
    what: String,
    /// "Disk usage (/)" and its unit, for the message
    series: String,
    unit: String,
    fired: bool,
}

pub struct Alerts {
    rules: Vec<Rule>,
    tracks: HashMap<Key, Track>,
    reds: HashMap<RedKey, RedTrack>,
    started_ms: i64,
}

impl Alerts {
    pub fn new(rules: Vec<Rule>, now_ms: i64) -> Self {
        Self {
            rules,
            tracks: HashMap::new(),
            reds: HashMap::new(),
            started_ms: now_ms,
        }
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// New rules start from nothing: what was firing under the old ones is forgotten quietly.
    pub fn set_rules(&mut self, rules: Vec<Rule>) {
        self.rules = rules;
        self.tracks.clear();
    }

    pub fn firing(&self, names: impl Fn(&NodeId) -> String) -> Vec<Firing> {
        let mut out: Vec<Firing> = self
            .tracks
            .iter()
            .filter(|(_, t)| t.fired)
            .map(|((rule, id, _), t)| Firing {
                rule: *rule,
                machine: *id,
                name: names(id),
                title: t.what.clone(),
                severity: self.rules[*rule].severity,
                since_ms: t.since_ms,
                value: t.value,
            })
            .collect();
        out.sort_by_key(|f| (std::cmp::Reverse(f.severity), f.since_ms));
        out
    }

    /// Red values now or within the last hour: red now first, then the most recent.
    pub fn reds(&self, names: impl Fn(&NodeId) -> String) -> Vec<Red> {
        let mut out: Vec<Red> = self
            .reds
            .iter()
            .map(|((id, _, _), t)| Red {
                machine: *id,
                name: names(id),
                title: t.what.clone(),
                severity: Severity::Error,
                since_ms: t.since_ms,
                last_ms: t.last_ms,
                now: t.now,
                count: t.starts.len().max(1),
                value: t.value,
            })
            .collect();
        out.sort_by_key(|r| (!r.now, std::cmp::Reverse(r.last_ms)));
        out
    }

    /// Checks every rule, and every red value, against every machine; returns the events for
    /// alerts that started or ended, each with the machine it's about.
    pub fn check(&mut self, now: i64, machines: &[View]) -> Vec<(NodeId, Event)> {
        let mut out = self.check_rules(now, machines);
        out.extend(self.check_red(now, machines));
        out
    }

    fn check_red(&mut self, now: i64, machines: &[View]) -> Vec<(NodeId, Event)> {
        let mut out = vec![];
        let mut seen: Vec<RedKey> = vec![];
        for m in machines.iter().filter(|m| m.online) {
            for s in &m.latest {
                let Some(desc) = m.metrics.iter().find(|d| d.id == s.id) else {
                    continue;
                };
                let Some(crit) = desc.crit else { continue };
                let key = (m.id, s.id.clone(), s.labels.clone());
                let red = s.value >= crit; // as the dashboard's level()
                seen.push(key.clone());
                if let Some(t) = self.reds.get_mut(&key) {
                    t.value = s.value;
                    if red {
                        if !t.now {
                            t.starts.push_back(now);
                            t.total += 1;
                        }
                        t.last_ms = now;
                    }
                    t.now = red;
                } else if red {
                    let rule = Rule {
                        metric: s.id.clone(),
                        above: None,
                        below: None,
                        minutes: 0,
                        machines: vec![],
                        severity: Severity::Error,
                    };
                    let (series, unit, _) = title(&rule, Some(desc), s);
                    let what = format!("{series} at or above {}", show(crit, &unit));
                    let message = format!("{series} is {}.", show(s.value, &unit));
                    out.push((m.id, event(Severity::Error, what.clone(), message)));
                    self.reds.insert(
                        key,
                        RedTrack {
                            since_ms: now,
                            last_ms: now,
                            now: true,
                            starts: VecDeque::from([now]),
                            total: 1,
                            value: s.value,
                            what,
                        },
                    );
                }
            }
        }
        // a machine that's offline keeps what it had; a value or machine that's gone isn't red
        let offline: Vec<NodeId> = machines
            .iter()
            .filter(|m| !m.online)
            .map(|m| m.id)
            .collect();
        let mut ended = vec![];
        for (key, t) in &mut self.reds {
            if !seen.contains(key) && !offline.contains(&key.0) {
                t.now = false;
            }
            while t.starts.front().is_some_and(|&at| now - at > RED_WINDOW_MS) {
                t.starts.pop_front();
            }
            if !t.now && now - t.last_ms >= RED_WINDOW_MS {
                ended.push(key.clone());
            }
        }
        for key in ended {
            let t = self.reds.remove(&key).expect("listed above");
            let times = if t.total == 1 {
                "once".to_string()
            } else {
                format!("{} times", t.total)
            };
            let message = format!("Went red {times}; clear for the last hour.");
            out.push((
                key.0,
                event(Severity::Info, format!("Resolved: {}", t.what), message),
            ));
        }
        out
    }

    fn check_rules(&mut self, now: i64, machines: &[View]) -> Vec<(NodeId, Event)> {
        let mut seen: Vec<Key> = vec![];
        let mut out = vec![];
        for (r, rule) in self.rules.iter().enumerate() {
            for m in machines.iter().filter(|m| rule.applies_to(&m.id)) {
                if rule.metric == OFFLINE {
                    let key = (r, m.id, BTreeMap::new());
                    if !m.online {
                        // a machine not seen since this host started counts from the start
                        let since = m.last_seen_ms.max(self.started_ms);
                        seen.push(key.clone());
                        self.tracks.entry(key).or_insert(Track {
                            since_ms: since,
                            value: None,
                            what: format!("{} offline", m.name),
                            series: String::new(),
                            unit: String::new(),
                            fired: false,
                        });
                    }
                    continue;
                }
                if !m.online {
                    // nothing new to judge by: keep what it had until it's back
                    seen.extend(
                        self.tracks
                            .keys()
                            .filter(|(kr, id, _)| *kr == r && *id == m.id)
                            .cloned(),
                    );
                    continue;
                }
                let desc = m.metrics.iter().find(|d| d.id == rule.metric);
                for s in m
                    .latest
                    .iter()
                    .filter(|s| s.id == rule.metric && rule.broken(s.value))
                {
                    let key = (r, m.id, s.labels.clone());
                    seen.push(key.clone());
                    let t = self.tracks.entry(key).or_insert_with(|| {
                        let (series, unit, what) = title(rule, desc, s);
                        Track {
                            since_ms: now,
                            value: None,
                            what,
                            series,
                            unit,
                            fired: false,
                        }
                    });
                    t.value = Some(s.value);
                }
            }
        }
        // fire what has lasted long enough; end what's no longer broken
        for (key, t) in &mut self.tracks {
            let rule = &self.rules[key.0];
            if !t.fired
                && seen.contains(key)
                && now - t.since_ms >= i64::from(rule.minutes) * 60_000
            {
                t.fired = true;
                let message = match t.value {
                    Some(v) => format!(
                        "{} is {}, for {} min so far.",
                        t.series,
                        show(v, &t.unit),
                        mins(now - t.since_ms)
                    ),
                    None => format!("Not heard from for {} min.", mins(now - t.since_ms)),
                };
                out.push((key.1, event(rule.severity, t.what.clone(), message)));
            }
        }
        let ended: Vec<Key> = self
            .tracks
            .keys()
            .filter(|k| !seen.contains(k))
            .cloned()
            .collect();
        for key in ended {
            let t = self.tracks.remove(&key).expect("listed above");
            if t.fired {
                let message = format!("After {} min.", mins(now - t.since_ms));
                out.push((
                    key.1,
                    event(Severity::Info, format!("Resolved: {}", t.what), message),
                ));
            }
        }
        out
    }
}

fn mins(ms: i64) -> i64 {
    (ms / 60_000).max(1)
}

/// "Disk usage (/)", its unit, and "Disk usage (/) above 90%".
fn title(rule: &Rule, desc: Option<&MetricDesc>, s: &Sample) -> (String, String, String) {
    let name = desc.map_or(rule.metric.as_str(), |d| d.title.as_str());
    let unit = desc.map_or("", |d| d.unit.as_str());
    let labels: Vec<&str> = s.labels.values().map(String::as_str).collect();
    let series = if labels.is_empty() {
        String::new()
    } else {
        format!(" ({})", labels.join(", "))
    };
    let (word, limit) = match (rule.above, rule.below) {
        (Some(a), _) => ("above", a),
        (_, Some(b)) => ("below", b),
        _ => ("at", 0.0),
    };
    let series = format!("{name}{series}");
    let what = format!("{series} {word} {}", show(limit, unit));
    (series, unit.to_string(), what)
}

/// A value with its unit, as people write it: 90%, 85 °C, 2.5.
fn show(v: f64, unit: &str) -> String {
    let n = if v.fract() == 0.0 {
        format!("{v}")
    } else {
        format!("{v:.1}")
    };
    match unit {
        "%" => format!("{n}%"),
        "Cel" => format!("{n} °C"),
        "" | "1" => n,
        u => format!("{n} {u}"),
    }
}

fn event(severity: Severity, title: String, message: String) -> Event {
    Event {
        ts_ms: crate::collect::now_ms(),
        source: "alert".into(),
        severity,
        title,
        message,
        fields: BTreeMap::new(),
        origin: Origin::Derived,
        suppressed: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::Kind;

    const MIN: i64 = 60_000;

    fn view(id: &NodeId, online: bool, disks: &[(&str, f64)]) -> View {
        View {
            id: *id,
            name: "box".into(),
            online,
            last_seen_ms: 0,
            metrics: vec![MetricDesc::new(
                "disk.usage",
                "Disk usage",
                "%",
                Kind::Gauge,
                "storage",
            )],
            latest: disks
                .iter()
                .map(|(mount, v)| Sample::new("disk.usage", *v).label("mount", *mount))
                .collect(),
        }
    }

    fn titles(found: &[(NodeId, Event)]) -> Vec<String> {
        found.iter().map(|(_, e)| e.title.clone()).collect()
    }

    #[test]
    fn a_metric_fires_after_its_minutes_and_resolves() {
        let id: NodeId = "01".repeat(32).parse().unwrap();
        let mut a = Alerts::new(defaults()[..2].to_vec(), 0); // not offline: it'd fire too
        // over 90% on / only: nothing yet, then once 10 minutes have passed
        assert!(
            a.check(0, &[view(&id, true, &[("/", 95.0), ("/data", 50.0)])])
                .is_empty()
        );
        assert!(
            a.check(9 * MIN, &[view(&id, true, &[("/", 96.0)])])
                .is_empty()
        );
        let fired = a.check(10 * MIN, &[view(&id, true, &[("/", 97.0)])]);
        assert_eq!(titles(&fired), ["Disk usage (/) above 90%"]);
        assert_eq!(
            fired[0].1.message,
            "Disk usage (/) is 97%, for 10 min so far."
        );
        assert_eq!(fired[0].1.origin, Origin::Derived);
        assert_eq!(a.firing(|_| "box".into()).len(), 1);
        // still over: no second event
        assert!(
            a.check(11 * MIN, &[view(&id, true, &[("/", 97.0)])])
                .is_empty()
        );
        // offline for a while: the disk alert stays (nothing new to judge by)
        assert!(a.check(12 * MIN, &[view(&id, false, &[])]).is_empty());
        let back = a.check(13 * MIN, &[view(&id, true, &[("/", 80.0)])]);
        assert_eq!(titles(&back), ["Resolved: Disk usage (/) above 90%"]);
        assert_eq!(back[0].1.severity, Severity::Info);
        assert!(a.firing(|_| String::new()).is_empty());
    }

    #[test]
    fn a_dip_starts_the_minutes_again() {
        let id: NodeId = "01".repeat(32).parse().unwrap();
        let mut a = Alerts::new(defaults(), 0);
        a.check(0, &[view(&id, true, &[("/", 95.0)])]);
        a.check(5 * MIN, &[view(&id, true, &[("/", 85.0)])]);
        assert!(
            a.check(10 * MIN, &[view(&id, true, &[("/", 95.0)])])
                .is_empty()
        );
        assert!(
            a.check(19 * MIN, &[view(&id, true, &[("/", 95.0)])])
                .is_empty()
        );
        assert_eq!(
            a.check(20 * MIN, &[view(&id, true, &[("/", 95.0)])]).len(),
            1
        );
    }

    #[test]
    fn offline_counts_from_last_seen_or_this_host_starting() {
        let id: NodeId = "01".repeat(32).parse().unwrap();
        let other: NodeId = "02".repeat(32).parse().unwrap();
        let only_one = Rule {
            machines: vec![id.to_string()],
            ..defaults().remove(2)
        };
        let mut a = Alerts::new(vec![only_one], 100 * MIN);
        let gone = |online| [view(&id, online, &[]), view(&other, false, &[])];
        assert!(a.check(105 * MIN, &gone(false)).is_empty());
        let fired = a.check(110 * MIN, &gone(false));
        assert_eq!(titles(&fired), ["box offline"]);
        assert_eq!(fired[0].0, id, "the other machine isn't in the rule");
        assert_eq!(
            titles(&a.check(111 * MIN, &gone(true))),
            ["Resolved: box offline"]
        );
    }

    #[test]
    fn red_values_alert_at_once_and_count() {
        let id: NodeId = "01".repeat(32).parse().unwrap();
        let mut a = Alerts::new(vec![], 0);
        let cpu = |v: f64| View {
            id,
            name: "box".into(),
            online: true,
            last_seen_ms: 0,
            metrics: vec![
                MetricDesc::new("cpu.usage", "CPU usage", "%", Kind::Gauge, "cpu")
                    .levels(80.0, 95.0),
            ],
            latest: vec![Sample::new("cpu.usage", v)],
        };
        assert!(a.check(0, &[cpu(90.0)]).is_empty(), "amber isn't red");
        let fired = a.check(MIN, &[cpu(95.0)]);
        assert_eq!(titles(&fired), ["CPU usage at or above 95%"]);
        assert_eq!(fired[0].1.severity, Severity::Error);
        // red, clear, red again: one alert, counted twice
        assert!(a.check(2 * MIN, &[cpu(50.0)]).is_empty());
        assert!(a.check(3 * MIN, &[cpu(99.0)]).is_empty());
        let r = &a.reds(|_| "box".into())[0];
        assert_eq!(
            (r.count, r.now, r.since_ms, r.last_ms),
            (2, true, MIN, 3 * MIN)
        );
        // clear: it stays an hour from the last red, then resolves
        assert!(a.check(4 * MIN, &[cpu(10.0)]).is_empty());
        assert!(!a.reds(|_| String::new())[0].now);
        assert!(a.check(62 * MIN, &[cpu(10.0)]).is_empty());
        assert_eq!(
            a.reds(|_| String::new())[0].count,
            1,
            "the first went out of the hour"
        );
        let done = a.check(63 * MIN, &[cpu(10.0)]);
        assert_eq!(titles(&done), ["Resolved: CPU usage at or above 95%"]);
        assert_eq!(
            done[0].1.message,
            "Went red 2 times; clear for the last hour."
        );
        assert!(a.reds(|_| String::new()).is_empty());
    }

    #[test]
    fn rules_are_checked() {
        let ok = defaults();
        assert!(ok.iter().all(|r| r.check().is_ok()));
        let bad = |f: fn(&mut Rule)| {
            let mut r = ok[0].clone();
            f(&mut r);
            r.check().is_err()
        };
        assert!(bad(|r| r.above = None));
        assert!(bad(|r| r.below = Some(1.0)));
        assert!(bad(|r| r.above = Some(f64::NAN)));
        assert!(bad(|r| r.minutes = 0));
        assert!(bad(|r| r.minutes = 1441));
        assert!(bad(|r| r.metric = "disk usage".into()));
        assert!(bad(|r| r.machines = vec!["nope".into()]));
        assert!(bad(|r| {
            r.metric = OFFLINE.into();
        }));
    }
}
