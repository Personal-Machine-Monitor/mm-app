//! Events (docs/architecture.md §8a, ADR 0009): messages sent by programs on this machine
//! (`mm-core send`, `POST /api/v1/events`), and OS logs (`os`). They're rate-limited here, kept in a
//! small buffer, and passed to every host, which stores them (`store::events`).

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;
use utoipa::ToSchema;

use crate::collect::now_ms;
use crate::proto as pb;

pub mod os;
pub mod syslog;

/// Events kept while no host is connected (ADR 0009): a lost crash report is worse than a gap.
const BUFFER: usize = 200;
/// Per source, per minute; past it, one "suppressed N" summary stands in for the rest.
const PER_SOURCE: u32 = 20;
/// All sources together, so inventing a new source name for every message doesn't get around it.
const PER_MINUTE: u32 = 120;
pub const MESSAGE_MAX: usize = 8 * 1024;
const TITLE_MAX: usize = 200;
const SOURCE_MAX: usize = 64;
const FIELDS_MAX: usize = 32;
const FIELD_MAX: usize = 1024;

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Serialize, Deserialize, ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Debug,
    #[default]
    Info,
    Warning,
    Error,
    Critical,
}

impl std::str::FromStr for Severity {
    type Err = String;
    fn from_str(s: &str) -> Result<Self, String> {
        match s.to_ascii_lowercase().as_str() {
            "debug" => Ok(Self::Debug),
            "info" => Ok(Self::Info),
            "warning" | "warn" => Ok(Self::Warning),
            "error" | "err" => Ok(Self::Error),
            "critical" | "crit" => Ok(Self::Critical),
            _ => Err(format!(
                "unknown severity {s:?} (debug, info, warning, error or critical)"
            )),
        }
    }
}

/// Where an event came from. Local ones carry the source their sender claimed: never shown as OS
/// events (ADR 0009).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    /// An OS log: journald, Event Log, unified log.
    Os,
    /// Sent by a program on the machine.
    #[default]
    Local,
    /// From an alert rule.
    Derived,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub struct Event {
    pub ts_ms: i64,
    /// Who sent it: "backup", "journald"; as claimed, for local events.
    pub source: String,
    pub severity: Severity,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// At most 8 KB.
    pub message: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, String>,
    pub origin: Origin,
    /// More than 0: a rate-limit summary standing in for this many events that were dropped.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub suppressed: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

impl Event {
    /// Cuts every part to its limit, so neither a sender nor an agent can make one huge.
    pub fn clamp(mut self) -> Self {
        let line = |s: &str| s.replace(['\r', '\n', '\t'], " ");
        self.source = cut(line(self.source.trim()), SOURCE_MAX);
        if self.source.is_empty() {
            self.source = "unknown".into();
        }
        self.title = cut(line(self.title.trim()), TITLE_MAX);
        self.message = cut(self.message, MESSAGE_MAX);
        self.fields = std::mem::take(&mut self.fields)
            .into_iter()
            .take(FIELDS_MAX)
            .map(|(k, v)| (cut(line(&k), SOURCE_MAX), cut(v, FIELD_MAX)))
            .collect();
        self
    }
}

/// At most `max` bytes, cut on a character boundary.
fn cut(mut s: String, max: usize) -> String {
    if s.len() > max {
        let mut end = max;
        while !s.is_char_boundary(end) {
            end -= 1;
        }
        s.truncate(end);
    }
    s
}

impl From<Event> for pb::Event {
    fn from(e: Event) -> Self {
        Self {
            ts_ms: e.ts_ms,
            source: e.source,
            severity: match e.severity {
                Severity::Debug => pb::Severity::Debug,
                Severity::Info => pb::Severity::Info,
                Severity::Warning => pb::Severity::Warning,
                Severity::Error => pb::Severity::Error,
                Severity::Critical => pb::Severity::Critical,
            } as i32,
            title: e.title,
            message: e.message,
            fields: e.fields.into_iter().collect(),
            origin: match e.origin {
                Origin::Os => pb::Origin::Os,
                Origin::Local => pb::Origin::Local,
                Origin::Derived => pb::Origin::Derived,
            } as i32,
            suppressed: e.suppressed,
        }
    }
}

impl From<pb::Event> for Event {
    fn from(e: pb::Event) -> Self {
        let severity = match pb::Severity::try_from(e.severity) {
            Ok(pb::Severity::Debug) => Severity::Debug,
            Ok(pb::Severity::Warning) => Severity::Warning,
            Ok(pb::Severity::Error) => Severity::Error,
            Ok(pb::Severity::Critical) => Severity::Critical,
            _ => Severity::Info,
        };
        let origin = match pb::Origin::try_from(e.origin) {
            Ok(pb::Origin::Os) => Origin::Os,
            Ok(pb::Origin::Derived) => Origin::Derived,
            _ => Origin::Local,
        };
        Self {
            ts_ms: e.ts_ms,
            source: e.source,
            severity,
            title: e.title,
            message: e.message,
            fields: e.fields.into_iter().collect(),
            origin,
            suppressed: e.suppressed,
        }
        .clamp()
    }
}

/// One minute's count for a source.
#[derive(Default)]
struct Count {
    minute: i64,
    sent: u32,
    dropped: u32,
    /// The dropped events', so a summary for an OS source isn't shown as sent by a program
    origin: Origin,
}

#[derive(Default)]
struct Inner {
    /// Newest last, each with its sequence number.
    buffer: VecDeque<(u64, Event)>,
    next: u64,
    counts: HashMap<String, Count>,
    all: Count,
}

/// The "Messages dropped" event standing in for `c`'s dropped ones, which it then forgets.
fn dropped_summary(source: &str, c: &mut Count) -> Event {
    let n = std::mem::take(&mut c.dropped);
    Event {
        ts_ms: now_ms(),
        source: source.to_string(),
        severity: Severity::Warning,
        title: "Messages dropped".into(),
        message: format!(
            "{n} more messages from {source} were dropped: at most {PER_SOURCE} a minute are kept from one source, and {PER_MINUTE} from all of them."
        ),
        fields: BTreeMap::new(),
        origin: c.origin,
        suppressed: n,
    }
}

/// This machine's events: rate-limited, buffered, and numbered so each host can be sent the ones
/// it hasn't had yet.
pub struct Events {
    inner: Mutex<Inner>,
    newest: watch::Sender<u64>,
}

impl Events {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inner: Mutex::default(),
            newest: watch::channel(0).0,
        })
    }

    /// Adds an event, unless its source (or everything together) is over the limit this minute.
    pub fn emit(&self, event: Event) {
        let event = event.clamp();
        let minute = now_ms().div_euclid(60_000);
        let mut inner = self.inner.lock().unwrap();
        let Inner { counts, all, .. } = &mut *inner;
        let count = counts.entry(event.source.clone()).or_default();
        // a source still sending in a new minute: its last minute's summary goes first, or a
        // source that never goes quiet would never get one
        let summary = (count.minute != minute && count.dropped > 0)
            .then(|| dropped_summary(&event.source, count));
        for c in [&mut *count, &mut *all] {
            if c.minute != minute {
                c.minute = minute;
                c.sent = 0;
            }
        }
        let kept = count.sent < PER_SOURCE && all.sent < PER_MINUTE;
        if kept {
            count.sent += 1;
            all.sent += 1;
        } else {
            count.dropped += 1;
            count.origin = event.origin;
        }
        if let Some(s) = summary {
            Self::push(&mut inner, s);
        }
        if kept {
            Self::push(&mut inner, event);
        }
        let newest = inner.next;
        drop(inner);
        self.newest.send_replace(newest);
    }

    fn push(inner: &mut Inner, event: Event) {
        inner.next += 1;
        let seq = inner.next;
        inner.buffer.push_back((seq, event));
        if inner.buffer.len() > BUFFER {
            inner.buffer.pop_front();
        }
    }

    /// For each source that dropped events in a finished minute, one summary event. Forgets
    /// sources that have been quiet since.
    fn summarise(&self) {
        let minute = now_ms().div_euclid(60_000);
        let mut inner = self.inner.lock().unwrap();
        let mut summaries = vec![];
        inner.counts.retain(|source, c| {
            if c.minute < minute && c.dropped > 0 {
                summaries.push(dropped_summary(source, c));
            }
            c.minute == minute
        });
        if summaries.is_empty() {
            return;
        }
        for s in summaries {
            Self::push(&mut inner, s);
        }
        let newest = inner.next;
        drop(inner);
        self.newest.send_replace(newest);
    }

    /// Events numbered after `seq` that are still in the buffer, and the newest number.
    pub fn since(&self, seq: u64) -> (u64, Vec<Event>) {
        let inner = self.inner.lock().unwrap();
        let events = inner
            .buffer
            .iter()
            .filter(|(s, _)| *s > seq)
            .map(|(_, e)| e.clone())
            .collect();
        (inner.next, events)
    }

    /// Changes whenever there are new events.
    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.newest.subscribe()
    }

    /// Writes the summaries of dropped events, until `cancel`.
    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        loop {
            tokio::select! {
                _ = cancel.cancelled() => return,
                _ = tick.tick() => self.summarise(),
            }
        }
    }

    /// Passes every event to `each` as it arrives, from the first one still buffered, until
    /// `cancel`. A host uses this to store its own events.
    pub async fn follow(&self, cancel: CancellationToken, mut each: impl FnMut(Vec<Event>)) {
        let mut newest = self.subscribe();
        let mut seen = 0;
        loop {
            let (last, events) = self.since(seen);
            seen = last;
            if !events.is_empty() {
                each(events);
            }
            tokio::select! {
                _ = cancel.cancelled() => return,
                r = newest.changed() => if r.is_err() { return },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(source: &str, message: &str) -> Event {
        Event {
            ts_ms: now_ms(),
            source: source.into(),
            severity: Severity::Error,
            title: String::new(),
            message: message.into(),
            fields: BTreeMap::new(),
            origin: Origin::Local,
            suppressed: 0,
        }
    }

    #[test]
    fn a_noisy_source_is_capped_and_summarised() {
        let events = Events::new();
        for i in 0..30 {
            events.emit(ev("noisy", &i.to_string()));
        }
        events.emit(ev("quiet", "still gets through"));
        let (_, kept) = events.since(0);
        assert_eq!(kept.len(), PER_SOURCE as usize + 1);
        assert_eq!(kept.last().unwrap().source, "quiet");

        // the minute ends: one summary for the 10 dropped
        events
            .inner
            .lock()
            .unwrap()
            .counts
            .get_mut("noisy")
            .unwrap()
            .minute -= 1;
        events.summarise();
        let (_, all) = events.since(0);
        let summary = all.last().unwrap();
        assert_eq!((summary.source.as_str(), summary.suppressed), ("noisy", 10));
        assert!(!events.inner.lock().unwrap().counts.contains_key("noisy"));
    }

    /// A source that never goes quiet still gets its summary, first thing in the next minute.
    #[test]
    fn a_source_that_keeps_sending_is_summarised_too() {
        let events = Events::new();
        let mut os = ev("unified:imagent", "x");
        os.origin = Origin::Os;
        for _ in 0..25 {
            events.emit(os.clone());
        }
        let back_a_minute = |events: &Events| {
            let mut inner = events.inner.lock().unwrap();
            inner.counts.get_mut("unified:imagent").unwrap().minute -= 1;
            inner.all.minute -= 1;
        };
        back_a_minute(&events);
        events.emit(os.clone());
        let (_, all) = events.since(0);
        let summary = &all[all.len() - 2];
        assert_eq!((summary.suppressed, summary.origin), (5, Origin::Os));
        assert_eq!(
            all.last().unwrap().suppressed,
            0,
            "then the new minute's event"
        );
    }

    #[test]
    fn the_buffer_keeps_the_newest_and_hosts_pick_up_where_they_left_off() {
        let events = Events::new();
        for i in 0..(BUFFER + 5) {
            // a source each, so the per-source limit doesn't apply; reset the overall one
            events.inner.lock().unwrap().all.sent = 0;
            events.emit(ev(&format!("s{i}"), "x"));
        }
        let (newest, all) = events.since(0);
        assert_eq!((newest, all.len()), (BUFFER as u64 + 5, BUFFER));
        assert_eq!(all[0].source, "s5");
        let (_, rest) = events.since(newest - 2);
        assert_eq!(rest.len(), 2);
    }

    #[test]
    fn events_are_clamped_and_survive_the_wire() {
        let mut e = ev(" back\nup ", &"é".repeat(MESSAGE_MAX));
        e.title = "t".repeat(500);
        e.fields.insert("job".into(), "nightly".into());
        let e = e.clamp();
        assert_eq!(e.source, "back up");
        assert!(e.message.len() <= MESSAGE_MAX && e.title.len() == TITLE_MAX);
        assert_eq!(Event::from(pb::Event::from(e.clone())), e);
        assert_eq!("WARN".parse::<Severity>(), Ok(Severity::Warning));
    }
}
