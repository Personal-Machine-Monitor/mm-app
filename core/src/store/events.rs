//! Events on the host: one JSON line per event, in `history/<machine>/events/2026-11-16.jsonl` (a
//! file per UTC day), so deleting a machine's history deletes its events too. Kept 30 days, or
//! less if history is kept less, and can be deleted sooner by search (`delete_events`).
//!
//! ponytail: a search reads the day files newest first until it has enough; fine for a home or
//! office fleet. An index is the upgrade if searches over months of busy machines get slow.

use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::Path;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use utoipa::{IntoParams, ToSchema};

use super::Store;
use super::format::{DAY_MS, Tier};
use crate::events::{Event, Origin, Severity};
use crate::pairing::NodeId;

const DIR: &str = "events";
pub const KEEP_DAYS: u32 = 30;
const LIMIT_DEFAULT: usize = 100;
const LIMIT_MAX: usize = 500;

/// A search of the stored events, newest first.
#[derive(Debug, Default, Deserialize, Serialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub struct EventQuery {
    /// One machine's events only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// This severity and worse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[param(value_type = Option<String>)]
    pub severity: Option<Severity>,
    /// This severity and milder.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[param(value_type = Option<String>)]
    pub max_severity: Option<Severity>,
    /// This source only (exactly as shown, e.g. `journald:sshd`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// OS log events (`os`), messages programs sent (`local`), or alerts (`derived`) only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[param(value_type = Option<String>)]
    pub origin: Option<Origin>,
    /// Words that must all appear in the source, title, message or a field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub q: Option<String>,
    /// Only events from this time (ms) on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<i64>,
    /// Only events from before this time (ms): pass the oldest one shown to get the page after.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before: Option<i64>,
    /// At most this many (default 100, at most 500).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

impl EventQuery {
    pub fn machine_id(&self) -> Result<Option<NodeId>, String> {
        self.machine
            .as_deref()
            .filter(|m| !m.is_empty())
            .map(|m| m.parse().map_err(|e| format!("{e}")))
            .transpose()
    }

    /// The machines to look at: the one asked for, or every one with history here.
    fn machines(&self, store: &Store) -> Result<Vec<NodeId>, String> {
        Ok(match self.machine_id()? {
            Some(id) => vec![id],
            None => store.machine_ids(),
        })
    }

    /// Whether a day file (by the start of its day) can hold a match.
    fn day_wanted(&self, day: i64) -> bool {
        day <= self.before.unwrap_or(i64::MAX) && day + DAY_MS > self.after.unwrap_or(i64::MIN)
    }

    /// Everything but the machine and the limit.
    fn matches(&self) -> impl Fn(&Event) -> bool + '_ {
        let words: Vec<String> = self
            .q
            .as_deref()
            .unwrap_or("")
            .to_lowercase()
            .split_whitespace()
            .map(String::from)
            .collect();
        let source = self.source.as_deref().filter(|s| !s.is_empty());
        move |e: &Event| {
            e.ts_ms < self.before.unwrap_or(i64::MAX)
                && e.ts_ms >= self.after.unwrap_or(i64::MIN)
                && self.severity.is_none_or(|s| e.severity >= s)
                && self.max_severity.is_none_or(|s| e.severity <= s)
                && source.is_none_or(|s| e.source == s)
                && self.origin.is_none_or(|o| e.origin == o)
                && (words.is_empty() || {
                    let mut text = format!("{} {} {}", e.source, e.title, e.message);
                    for (k, v) in &e.fields {
                        text.push_str(&format!(" {k} {v}"));
                    }
                    let text = text.to_lowercase();
                    words.iter().all(|w| text.contains(w))
                })
        }
    }
}

/// An event and the machine it came from.
#[derive(Debug, Serialize, Deserialize, ToSchema)]
pub struct StoredEvent {
    #[schema(value_type = String)]
    pub machine: NodeId,
    #[serde(flatten)]
    pub event: Event,
}

impl Store {
    /// Appends a machine's events to its day files.
    pub fn add_events(&self, id: &NodeId, events: &[Event]) -> Result<()> {
        let _files = self.event_files.lock().unwrap();
        let dir = self.machine_dir(id).join(DIR);
        fs::create_dir_all(&dir)?;
        let mut lines = std::collections::BTreeMap::<i64, String>::new();
        for e in events {
            let day = Tier::Raw.period_start(e.ts_ms);
            let line = lines.entry(day).or_default();
            line.push_str(&serde_json::to_string(e)?);
            line.push('\n');
        }
        for (day, mut text) in lines {
            // one write per day: a crash cuts at most the last line, which reading skips
            let mut file = OpenOptions::new()
                .create(true)
                .read(true)
                .append(true)
                .open(dir.join(day_file(day)))?;
            // after such a cut, start a new line, or the first event here would join the torn one
            if ends_mid_line(&mut file)? {
                text.insert(0, '\n');
            }
            file.write_all(text.as_bytes())?;
        }
        Ok(())
    }

    /// The newest events that match, from every machine or one.
    pub fn events(&self, q: &EventQuery) -> Result<Vec<StoredEvent>, String> {
        let machines = q.machines(self)?;
        let limit = q.limit.unwrap_or(LIMIT_DEFAULT).clamp(1, LIMIT_MAX);
        let matches = q.matches();
        let days: BTreeSet<i64> = machines
            .iter()
            .flat_map(|id| day_files(&self.machine_dir(id).join(DIR)))
            .map(|(day, _)| day)
            .filter(|day| q.day_wanted(*day))
            .collect();
        let mut out = vec![];
        for day in days.into_iter().rev() {
            let mut found = vec![];
            for id in &machines {
                let path = self.machine_dir(id).join(DIR).join(day_file(day));
                let Ok(text) = fs::read_to_string(path) else {
                    continue;
                };
                found.extend(
                    text.lines()
                        .filter_map(|l| serde_json::from_str::<Event>(l).ok())
                        .filter(|e| matches(e))
                        .map(|event| StoredEvent {
                            machine: *id,
                            event,
                        }),
                );
            }
            // newest first; a batch shares one time, so later lines first among equals
            found.reverse();
            found.sort_by_key(|e| std::cmp::Reverse(e.event.ts_ms));
            out.extend(found);
            if out.len() >= limit {
                break;
            }
        }
        out.truncate(limit);
        Ok(out)
    }

    /// Deletes every event that matches (all of them, not a page; `limit` is ignored) and says
    /// how many went.
    pub fn delete_events(&self, q: &EventQuery) -> Result<u64, String> {
        let machines = q.machines(self)?;
        let matches = q.matches();
        let _files = self.event_files.lock().unwrap(); // no append lands between read and rename
        let mut deleted = 0;
        for id in machines {
            for (day, path) in day_files(&self.machine_dir(&id).join(DIR)) {
                if q.day_wanted(day) {
                    deleted += rewrite(&path, |e| matches(e))?;
                }
            }
        }
        Ok(deleted)
    }

    /// Deletes these events, picked one by one: one stored copy per one asked for. Says how many
    /// were found and deleted (one already gone isn't an error).
    pub fn delete_picked(&self, picked: &[StoredEvent]) -> Result<u64, String> {
        let _files = self.event_files.lock().unwrap();
        let mut by_file = std::collections::BTreeMap::<std::path::PathBuf, Vec<&Event>>::new();
        for p in picked {
            let day = Tier::Raw.period_start(p.event.ts_ms);
            let path = self.machine_dir(&p.machine).join(DIR).join(day_file(day));
            by_file.entry(path).or_default().push(&p.event);
        }
        let mut deleted = 0;
        for (path, mut wanted) in by_file {
            if !path.exists() {
                continue;
            }
            deleted += rewrite(&path, |e| {
                let same = |w: &&Event| {
                    w.ts_ms == e.ts_ms
                        && w.source == e.source
                        && w.severity == e.severity
                        && w.title == e.title
                        && w.message == e.message
                };
                wanted
                    .iter()
                    .position(same)
                    .map(|i| wanted.swap_remove(i))
                    .is_some()
            })?;
        }
        Ok(deleted)
    }

    fn machine_ids(&self) -> Vec<NodeId> {
        fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|d| d.file_name().to_str()?.parse().ok())
            .collect()
    }

    /// Deletes day files past retention, for every machine.
    pub(super) fn retain_events(&self, now: i64) {
        let _files = self.event_files.lock().unwrap();
        let keep = i64::from(self.keep_days().min(KEEP_DAYS)) * DAY_MS;
        for id in self.machine_ids() {
            for (day, path) in day_files(&self.machine_dir(&id).join(DIR)) {
                if day + DAY_MS < now - keep
                    && let Err(e) = fs::remove_file(&path)
                {
                    tracing::warn!(file = %path.display(), "can't remove old events: {e}");
                }
            }
        }
    }
}

/// Rewrites a day file without the events `gone` picks, beside itself and renamed over, so a crash
/// leaves the old file or the new one, never half of one. Removes it once nothing's left. Lines a
/// crash cut short are dropped: they hold no event. Says how many events went.
fn rewrite(path: &Path, mut gone: impl FnMut(&Event) -> bool) -> Result<u64, String> {
    let text = fs::read_to_string(path).map_err(|e| format!("can't read events: {e}"))?;
    let mut kept = String::new();
    let mut deleted = 0;
    for line in text.lines() {
        match serde_json::from_str::<Event>(line) {
            Ok(e) if gone(&e) => deleted += 1,
            Ok(_) => {
                kept.push_str(line);
                kept.push('\n');
            }
            Err(_) => {}
        }
    }
    if deleted == 0 {
        return Ok(0);
    }
    let done = if kept.is_empty() {
        fs::remove_file(path)
    } else {
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, &kept).and_then(|()| fs::rename(&tmp, path))
    };
    done.map_err(|e| format!("can't delete events: {e}"))?;
    Ok(deleted)
}

/// Whether a file's last byte isn't a newline (an empty one is fine).
fn ends_mid_line(file: &mut fs::File) -> std::io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

/// `2026-11-16.jsonl`
fn day_file(day: i64) -> String {
    Tier::Raw.file_name(day).replace(".mmh", ".jsonl")
}

/// A machine's event files, by the start of their day.
pub(super) fn day_files(dir: &Path) -> Vec<(i64, std::path::PathBuf)> {
    fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let (y, rest) = name.strip_suffix(".jsonl")?.split_once('-')?;
            let (m, d) = rest.split_once('-')?;
            let day =
                super::format::days_from_civil(y.parse().ok()?, m.parse().ok()?, d.parse().ok()?);
            Some((day * DAY_MS, e.path()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::events::Origin;

    fn ev(ts_ms: i64, severity: Severity, message: &str) -> Event {
        Event {
            ts_ms,
            source: "backup".into(),
            severity,
            title: String::new(),
            message: message.into(),
            fields: BTreeMap::from([("job".into(), "nightly".into())]),
            origin: Origin::Local,
            suppressed: 0,
        }
    }

    #[test]
    fn events_are_stored_searched_and_expire() {
        let dir = std::env::temp_dir().join(format!("mm-events-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir, 365);
        let a: NodeId = "01".repeat(32).parse().unwrap();
        let b: NodeId = "02".repeat(32).parse().unwrap();
        let now = crate::collect::now_ms();
        store
            .add_events(
                &a,
                &[
                    ev(now - 2 * DAY_MS, Severity::Error, "disk full"),
                    ev(now, Severity::Info, "done"),
                ],
            )
            .unwrap();
        store
            .add_events(&b, &[ev(now - 1000, Severity::Warning, "slow disk")])
            .unwrap();
        // a torn last line is skipped
        let today = store
            .machine_dir(&b)
            .join(DIR)
            .join(day_file(Tier::Raw.period_start(now - 1000)));
        OpenOptions::new()
            .append(true)
            .open(&today)
            .unwrap()
            .write_all(b"{\"ts_ms\":")
            .unwrap();
        // the next append starts a new line, so it isn't lost to the torn one
        store
            .add_events(&b, &[ev(now - 900, Severity::Info, "after a crash")])
            .unwrap();
        assert!(
            store
                .events(&EventQuery::default())
                .unwrap()
                .iter()
                .any(|e| e.event.message == "after a crash")
        );
        store
            .delete_events(&EventQuery {
                q: Some("crash".into()),
                ..Default::default()
            })
            .unwrap();

        let all = store.events(&EventQuery::default()).unwrap();
        let messages: Vec<_> = all.iter().map(|e| e.event.message.as_str()).collect();
        assert_eq!(messages, ["done", "slow disk", "disk full"]);

        let q = |q: EventQuery| store.events(&q).unwrap().len();
        assert_eq!(
            q(EventQuery {
                severity: Some(Severity::Warning),
                ..Default::default()
            }),
            2
        );
        assert_eq!(
            q(EventQuery {
                q: Some("DISK nightly".into()),
                ..Default::default()
            }),
            2
        );
        assert_eq!(
            q(EventQuery {
                machine: Some(a.to_string()),
                ..Default::default()
            }),
            2
        );
        assert_eq!(
            q(EventQuery {
                before: Some(now - 1000),
                ..Default::default()
            }),
            1
        );
        assert_eq!(
            q(EventQuery {
                limit: Some(1),
                ..Default::default()
            }),
            1
        );

        store.set_keep_days(1);
        store.retain_events(now);
        assert_eq!(q(EventQuery::default()), 2);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn events_are_deleted_by_filter_and_date() {
        let dir = std::env::temp_dir().join(format!("mm-events-del-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir, 365);
        let a: NodeId = "01".repeat(32).parse().unwrap();
        let day = Tier::Raw.period_start(crate::collect::now_ms());
        let mut os = ev(day - DAY_MS + 5, Severity::Info, "old os");
        os.source = "journald:sshd".into();
        os.origin = Origin::Os;
        store
            .add_events(
                &a,
                &[
                    os,
                    ev(day + 1, Severity::Info, "chatter"),
                    ev(day + 2, Severity::Error, "disk full"),
                    ev(day + 3, Severity::Warning, "slow"),
                ],
            )
            .unwrap();
        let left = || -> Vec<String> {
            let mut m: Vec<_> = store
                .events(&EventQuery::default())
                .unwrap()
                .into_iter()
                .map(|e| e.event.message)
                .collect();
            m.sort();
            m
        };
        let del = |q: EventQuery| store.delete_events(&q).unwrap();

        // milder than an error, from one source: the error stays
        assert_eq!(
            del(EventQuery {
                source: Some("backup".into()),
                max_severity: Some(Severity::Warning),
                after: Some(day),
                ..Default::default()
            }),
            2
        );
        assert_eq!(left(), ["disk full", "old os"]);

        // by origin and date: yesterday's file goes once it's empty
        let yesterday = store.machine_dir(&a).join(DIR).join(day_file(day - DAY_MS));
        assert!(yesterday.exists());
        assert_eq!(
            del(EventQuery {
                origin: Some(Origin::Os),
                before: Some(day),
                ..Default::default()
            }),
            1
        );
        assert!(!yesterday.exists());

        // a line a crash cut short is dropped on rewrite, and appending still works after
        let today = store.machine_dir(&a).join(DIR).join(day_file(day));
        OpenOptions::new()
            .append(true)
            .open(&today)
            .unwrap()
            .write_all(b"{\"ts_ms\":\n")
            .unwrap();
        store
            .add_events(&a, &[ev(day + 4, Severity::Info, "later")])
            .unwrap();
        assert_eq!(
            del(EventQuery {
                q: Some("nothing like this".into()),
                ..Default::default()
            }),
            0
        );
        assert_eq!(
            del(EventQuery {
                severity: Some(Severity::Critical),
                ..Default::default()
            }),
            0
        );
        assert_eq!(
            del(EventQuery {
                q: Some("later".into()),
                ..Default::default()
            }),
            1
        );
        assert!(
            !fs::read_to_string(&today)
                .unwrap()
                .contains("{\"ts_ms\":\n")
        );
        assert_eq!(left(), ["disk full"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn picked_events_are_deleted_one_copy_each() {
        let dir = std::env::temp_dir().join(format!("mm-events-pick-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let store = Store::new(&dir, 365);
        let a: NodeId = "01".repeat(32).parse().unwrap();
        let now = crate::collect::now_ms();
        let twin = ev(now, Severity::Info, "same");
        store
            .add_events(
                &a,
                &[twin.clone(), twin.clone(), ev(now, Severity::Error, "keep")],
            )
            .unwrap();
        let pick = |e: &Event| StoredEvent {
            machine: a,
            event: e.clone(),
        };
        // one of two identical events: one goes; one never stored: nothing
        let ghost = ev(now - 5 * DAY_MS, Severity::Info, "never stored");
        assert_eq!(
            store.delete_picked(&[pick(&twin), pick(&ghost)]).unwrap(),
            1
        );
        let left: Vec<_> = store
            .events(&EventQuery::default())
            .unwrap()
            .into_iter()
            .map(|e| e.event.message)
            .collect();
        assert_eq!(left.len(), 2);
        assert!(left.contains(&"keep".to_string()) && left.contains(&"same".to_string()));
        let _ = fs::remove_dir_all(&dir);
    }
}
