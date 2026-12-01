//! History on the host (ADR 0016): raw values appended to one file per machine per day, and
//! summarised once an hour into minute and hour files. Only this module touches `history/`.
//!
//! ponytail: file reads and writes run on the async runtime's thread. They're small (a day's file
//! for one machine is a few MB) and the writer flushes every 5 s; move them to `spawn_blocking`
//! if a host with many machines shows stalls.

pub mod events;
pub mod format;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{Notify, mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use crate::collect::{MetricDesc, Sample, now_ms};
use crate::hub::{Hub, Update};
use crate::pairing::NodeId;
use format::{DAY_MS, HOUR_MS, MINUTE_MS, Point, Tier};

const FLUSH_EVERY: Duration = Duration::from_secs(5);
const TIDY_EVERY: Duration = Duration::from_secs(300);
/// Values can arrive a little late (agents buffer while reconnecting); wait before summarising.
const SETTLE_MS: i64 = 2 * MINUTE_MS;

/// How many days of history a host keeps unless its config says otherwise (`history_days`).
pub const KEEP_DAYS_DEFAULT: u32 = 365;
pub const KEEP_DAYS_MAX: u32 = 3650;

/// How long each tier is kept (ADR 0016): raw values 2 days and minute values 14, hour values for
/// the days chosen in Settings. A choice shorter than a tier's own time cuts that tier too.
fn keep(tier: Tier, days: u32) -> i64 {
    let own = match tier {
        Tier::Raw => 2 * DAY_MS,
        Tier::Minute => 14 * DAY_MS,
        Tier::Hour => i64::MAX,
    };
    own.min(i64::from(days) * DAY_MS)
}

/// `cpu.usage`, or `cpu.usage{"core":"3"}`: labels as canonical JSON, so any label text is safe.
pub fn series_key(id: &str, labels: &BTreeMap<String, String>) -> String {
    if labels.is_empty() {
        id.into()
    } else {
        format!("{id}{}", serde_json::to_string(labels).unwrap_or_default())
    }
}

fn split_key(key: &str) -> (&str, BTreeMap<String, String>) {
    match key.find('{') {
        Some(i) => (
            &key[..i],
            serde_json::from_str(&key[i..]).unwrap_or_default(),
        ),
        None => (key, BTreeMap::new()),
    }
}

/// A machine whose history is to be deleted, and where to say it's done.
type Delete = (NodeId, oneshot::Sender<Result<()>>);

pub struct Store {
    dir: PathBuf,
    keep_days: AtomicU32,
    /// Wakes the writer to apply a new retention now rather than at its next tidy.
    tidy_now: Notify,
    /// Deletes go through the writer, which may have the machine's raw file open.
    deletes: mpsc::UnboundedSender<Delete>,
    delete_rx: Mutex<Option<mpsc::UnboundedReceiver<Delete>>>,
    /// Held while event files are appended to or rewritten (events.rs).
    event_files: Mutex<()>,
}

/// One machine's history on disk, for Settings.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct StoredMachine {
    #[schema(value_type = String)]
    pub id: NodeId,
    /// As it was when its history was last written; a retired machine keeps its name here.
    pub name: String,
    pub bytes: u64,
    /// When its oldest value is from (ms); none if it has no files yet.
    pub oldest_ms: Option<i64>,
}

impl Store {
    pub fn new(data_dir: &Path, keep_days: u32) -> Arc<Self> {
        let (deletes, delete_rx) = mpsc::unbounded_channel();
        Arc::new(Self {
            dir: data_dir.join("history"),
            keep_days: keep_days.clamp(1, KEEP_DAYS_MAX).into(),
            tidy_now: Notify::new(),
            deletes,
            delete_rx: Mutex::new(Some(delete_rx)),
            event_files: Mutex::new(()),
        })
    }

    pub fn keep_days(&self) -> u32 {
        self.keep_days.load(Ordering::Relaxed)
    }

    /// Changes how long history is kept; older files go within moments.
    pub fn set_keep_days(&self, days: u32) {
        self.keep_days
            .store(days.clamp(1, KEEP_DAYS_MAX), Ordering::Relaxed);
        self.tidy_now.notify_one();
    }

    /// Deletes all of a machine's history. If it still reports, new history starts from now.
    pub async fn delete(&self, id: NodeId) -> Result<()> {
        let (tx, rx) = oneshot::channel();
        if self.deletes.send((id, tx)).is_err() {
            return self.remove(&id); // the writer has stopped
        }
        rx.await.unwrap_or_else(|_| self.remove(&id))
    }

    fn remove(&self, id: &NodeId) -> Result<()> {
        match fs::remove_dir_all(self.machine_dir(id)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                Err(e).context("can't delete the history")
            }
            _ => Ok(()),
        }
    }

    /// Every machine with history here: its size on disk and how far back it goes.
    pub fn usage(&self) -> Vec<StoredMachine> {
        let Ok(dirs) = fs::read_dir(&self.dir) else {
            return vec![];
        };
        let mut out: Vec<_> = dirs
            .flatten()
            .filter_map(|d| {
                let id: NodeId = d.file_name().to_str()?.parse().ok()?;
                let dir = d.path();
                let name = fs::read(dir.join("machine.json"))
                    .ok()
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                    .and_then(|v| Some(v["name"].as_str()?.to_string()))
                    .unwrap_or_else(|| id.short());
                let size = |p: &Path| fs::metadata(p).map_or(0, |m| m.len());
                let all: Vec<_> = Tier::ALL
                    .iter()
                    .flat_map(|t| files(&dir.join(t.dir())))
                    .collect();
                let events = events::day_files(&dir.join("events"));
                let bytes = size(&dir.join("machine.json"))
                    + all.iter().chain(&events).map(|(_, p)| size(p)).sum::<u64>();
                // the first value in the oldest file: an hour file starts on the 1st of its month
                let oldest_ms = all.iter().min().and_then(|(start, path)| {
                    let mut first = None::<i64>;
                    format::parse(&fs::read(path).ok()?, |_, p| {
                        first = Some(first.map_or(p.ts, |f| f.min(p.ts)))
                    })?;
                    Some(first.unwrap_or(*start))
                });
                Some(StoredMachine {
                    id,
                    name,
                    bytes,
                    oldest_ms,
                })
            })
            .collect();
        out.sort_by_key(|m| m.name.to_lowercase());
        out
    }

    fn machine_dir(&self, id: &NodeId) -> PathBuf {
        self.dir.join(id.to_string())
    }

    /// Writes everything the hub receives, until `cancel`.
    pub async fn run(self: Arc<Self>, hub: Arc<Hub>, cancel: CancellationToken) {
        let Some(mut deletes) = self.delete_rx.lock().unwrap().take() else {
            return tracing::error!("the history writer is already running");
        };
        let mut updates = hub.subscribe();
        let mut w = Writer::new(self.clone(), hub);
        let mut flush = tokio::time::interval(FLUSH_EVERY);
        let mut tidy = tokio::time::interval(TIDY_EVERY); // first tick now: catch up at start
        loop {
            tokio::select! {
                _ = cancel.cancelled() => break,
                u = updates.recv() => match u {
                    Ok(u) => w.append(&u),
                    Err(RecvError::Lagged(n)) => tracing::warn!("history missed {n} updates"),
                    Err(RecvError::Closed) => break,
                },
                _ = flush.tick() => w.flush(),
                _ = tidy.tick() => self.tidy(&mut w),
                _ = self.tidy_now.notified() => self.tidy(&mut w),
                Some((id, reply)) = deletes.recv() => {
                    w.forget(&id);
                    let _ = reply.send(self.remove(&id));
                }
            }
        }
        w.flush();
    }

    fn tidy(&self, w: &mut Writer) {
        w.flush();
        self.summarise_all(now_ms(), &mut w.done);
        self.retain(now_ms(), &w.done);
        self.retain_events(now_ms());
    }

    /// Summarises every finished hour that isn't yet, for every machine.
    fn summarise_all(&self, now: i64, done: &mut HashMap<NodeId, i64>) {
        let Ok(dirs) = fs::read_dir(&self.dir) else {
            return;
        };
        let until = (now - SETTLE_MS).div_euclid(HOUR_MS) * HOUR_MS;
        for id in dirs
            .flatten()
            .filter_map(|d| d.file_name().to_str()?.parse::<NodeId>().ok())
        {
            let dir = self.machine_dir(&id);
            let from = match done.get(&id) {
                Some(t) => *t,
                None => match summarised_until(&dir).or_else(|| first_raw(&dir)) {
                    Some(t) => t,
                    None => continue,
                },
            };
            // a day at a time, noting each finished one: a failure retries only its own day
            let mut t = from;
            while t < until {
                let end = (Tier::Raw.period_start(t) + DAY_MS).min(until);
                if let Err(e) = summarise(&dir, t, end) {
                    tracing::warn!(machine = %id.short(), "can't summarise history: {e:#}");
                    break;
                }
                t = end;
            }
            done.insert(id, t);
        }
    }

    /// Deletes files past their tier's retention. Raw files go only once they're summarised.
    fn retain(&self, now: i64, done: &HashMap<NodeId, i64>) {
        let Ok(dirs) = fs::read_dir(&self.dir) else {
            return;
        };
        let days = self.keep_days();
        for d in dirs.flatten() {
            let summarised = d
                .file_name()
                .to_str()
                .and_then(|n| n.parse().ok())
                .and_then(|id| done.get(&id).copied());
            for tier in Tier::ALL {
                for (start, path) in files(&d.path().join(tier.dir())) {
                    let end = tier.period_end(start);
                    let raw_pending = tier == Tier::Raw && summarised.is_none_or(|s| s < end);
                    if end < now - keep(tier, days) && !raw_pending {
                        match fs::remove_file(&path) {
                            Ok(()) => {
                                tracing::debug!(file = %path.display(), "history past retention removed")
                            }
                            Err(e) => {
                                tracing::warn!(file = %path.display(), "can't remove old history: {e}")
                            }
                        }
                    }
                }
            }
        }
    }

    /// One metric's history for a machine, from the tier that suits the range: raw up to 6 hours,
    /// minute up to 3 days, hour beyond. The newest part, not yet summarised, comes from raw.
    pub fn read(&self, machine: &NodeId, q: &HistoryQuery) -> History {
        let (metric, from, to) = (q.metric.as_str(), q.from, q.to);
        let dir = self.machine_dir(machine);
        let span = to - from;
        let (tier, bucket) = if span <= 6 * HOUR_MS {
            (Tier::Raw, 0)
        } else if span <= 3 * DAY_MS {
            (Tier::Minute, MINUTE_MS)
        } else {
            (Tier::Hour, HOUR_MS)
        };
        let mut series: BTreeMap<String, Vec<Point>> = BTreeMap::new();
        let mut desc = None;
        read_range(&dir, tier, from, to, metric, &mut series, &mut desc);
        if tier != Tier::Raw {
            let last = series.values().filter_map(|p| p.last()).map(|p| p.ts).max();
            let gap_from = last.map_or(from, |t| t + bucket);
            let mut raw = BTreeMap::new();
            read_range(&dir, Tier::Raw, gap_from, to, metric, &mut raw, &mut desc);
            for (key, points) in raw {
                let summed = bucketed(points.iter().map(|p| (p.ts, p.avg)), bucket);
                series.entry(key).or_default().extend(summed);
            }
        }
        History {
            tier: tier.dir().into(),
            desc,
            series: series
                .into_iter()
                .map(|(key, points)| SeriesHistory {
                    labels: split_key(&key).1,
                    points: points
                        .iter()
                        .map(|p| [p.ts as f64, p.avg as f64, p.min as f64, p.max as f64])
                        .collect(),
                })
                .collect(),
        }
    }
}

/// What to read: GET /api/v1/machines/{id}/history?metric=cpu.usage&from=…&to=… (Unix ms).
#[derive(Debug, Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct HistoryQuery {
    /// A metric ID, such as `cpu.usage`.
    pub metric: String,
    pub from: i64,
    pub to: i64,
}

impl HistoryQuery {
    /// From a relayed request's query string (ADR 0015), already checked.
    pub fn parse(query: &str) -> Result<Self, &'static str> {
        let get = |k: &str| {
            query
                .split('&')
                .find_map(|kv| kv.strip_prefix(k)?.strip_prefix('='))
        };
        let q = Self {
            metric: get("metric").ok_or("metric is required")?.into(),
            from: get("from")
                .and_then(|v| v.parse().ok())
                .ok_or("from must be a time in ms")?,
            to: get("to")
                .and_then(|v| v.parse().ok())
                .ok_or("to must be a time in ms")?,
        };
        q.check().map(|()| q)
    }

    /// Metric IDs are plain (`cpu.usage`), so they pass through a relayed path unescaped.
    pub fn check(&self) -> Result<(), &'static str> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-');
        if self.metric.is_empty() || self.metric.len() > 64 || !self.metric.chars().all(plain) {
            return Err("not a metric ID");
        }
        if self.from >= self.to || self.to - self.from > 400 * DAY_MS {
            return Err("from must be before to, and at most 400 days apart");
        }
        Ok(())
    }

    pub fn to_query(&self) -> String {
        format!("metric={}&from={}&to={}", self.metric, self.from, self.to)
    }
}

/// One metric's history for one machine.
#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct History {
    /// Which values these are: raw, minute or hour.
    pub tier: String,
    pub desc: Option<MetricDesc>,
    pub series: Vec<SeriesHistory>,
}

#[derive(Debug, Serialize, utoipa::ToSchema)]
pub struct SeriesHistory {
    pub labels: BTreeMap<String, String>,
    /// `[time ms, average, low, high]`; raw values have all three the same.
    #[schema(value_type = Vec<Vec<f64>>)]
    pub points: Vec<[f64; 4]>,
}

/// A tier's files in a folder, as (period start, path), oldest first. Skips anything else.
fn files(dir: &Path) -> Vec<(i64, PathBuf)> {
    let mut out: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "mmh"))
        .filter_map(|p| {
            let mut h = [0; format::HEADER];
            std::io::Read::read_exact(&mut File::open(&p).ok()?, &mut h).ok()?;
            Some((format::read_header(&h)?.1, p))
        })
        .collect();
    out.sort();
    out
}

/// Appends `metric`'s values in [from, to] from a tier's files to `out`, by series key.
fn read_range(
    dir: &Path,
    tier: Tier,
    from: i64,
    to: i64,
    metric: &str,
    out: &mut BTreeMap<String, Vec<Point>>,
    desc: &mut Option<MetricDesc>,
) {
    for (start, path) in files(&dir.join(tier.dir())) {
        if tier.period_end(start) <= from || start > to {
            continue;
        }
        let Ok(bytes) = fs::read(&path) else { continue };
        // series numbers are only known as the file is read, so collect by number first
        let mut by_index: HashMap<u16, Vec<Point>> = HashMap::new();
        let Some(c) = format::parse(&bytes, |i, p| {
            // a summary retried after a failed write repeats its points: keep the first
            let v = by_index.entry(i).or_default();
            if p.ts >= from && p.ts <= to && v.last().is_none_or(|last| p.ts > last.ts) {
                v.push(p);
            }
        }) else {
            continue;
        };
        for (i, points) in by_index {
            if let Some(key) = c
                .series
                .get(i as usize)
                .filter(|k| split_key(k).0 == metric)
            {
                out.entry(key.clone()).or_default().extend(points);
            }
        }
        if desc.is_none() {
            *desc = c
                .descs
                .iter()
                .filter_map(|j| serde_json::from_str::<MetricDesc>(j).ok())
                .find(|d| d.id == metric);
        }
    }
}

/// Where summaries got to: the hour after the newest minute value. `None` if there are none.
fn summarised_until(dir: &Path) -> Option<i64> {
    let (_, path) = files(&dir.join(Tier::Minute.dir())).pop()?;
    let mut newest = None;
    format::parse(&fs::read(path).ok()?, |_, p| {
        newest = newest.max(Some(p.ts))
    })?;
    newest.map(|t| (t.div_euclid(HOUR_MS) + 1) * HOUR_MS)
}

fn first_raw(dir: &Path) -> Option<i64> {
    files(&dir.join(Tier::Raw.dir()))
        .first()
        .map(|(start, _)| *start)
}

/// Summarises raw values in [from, until), whole hours, into the minute and hour files.
fn summarise(dir: &Path, from: i64, until: i64) -> Result<()> {
    let mut day = Tier::Raw.period_start(from);
    while day < until {
        let path = dir.join(Tier::Raw.dir()).join(Tier::Raw.file_name(day));
        if let Ok(bytes) = fs::read(&path) {
            let mut by_index: HashMap<u16, Vec<(i64, f32)>> = HashMap::new();
            let c = format::parse(&bytes, |i, p| {
                if p.ts >= from && p.ts < until {
                    by_index.entry(i).or_default().push((p.ts, p.avg));
                }
            });
            if let Some(c) = c.filter(|_| !by_index.is_empty()) {
                let descs: HashMap<String, &String> = c
                    .descs
                    .iter()
                    .filter_map(|j| Some((serde_json::from_str::<MetricDesc>(j).ok()?.id, j)))
                    .collect();
                for (tier, bucket) in [(Tier::Minute, MINUTE_MS), (Tier::Hour, HOUR_MS)] {
                    // one file per day (minute) or month (hour): all of this day's values fit one
                    let start = tier.period_start(day);
                    let mut f = OpenFile::open(&dir.join(tier.dir()), tier, start)?;
                    let mut out: Vec<(String, Point)> = by_index
                        .iter()
                        .filter_map(|(i, v)| Some((c.series.get(*i as usize)?, v)))
                        .flat_map(|(key, v)| {
                            bucketed(v.iter().copied(), bucket)
                                .into_iter()
                                .map(move |p| (key.clone(), p))
                        })
                        .collect();
                    out.sort_by_key(|(_, p)| p.ts); // files read in time order
                    for (key, p) in out {
                        let metric = split_key(&key).0.to_string();
                        f.value(&key, &p, || descs.get(&metric).map(|j| j.to_string()))?;
                    }
                    f.file.flush()?;
                }
            }
        }
        day += DAY_MS;
    }
    Ok(())
}

/// Groups values into buckets of `bucket` ms (0 keeps every value as it is).
fn bucketed(values: impl Iterator<Item = (i64, f32)>, bucket: i64) -> Vec<Point> {
    if bucket == 0 {
        return values.map(|(t, v)| Point::raw(t, v)).collect();
    }
    let mut sums: BTreeMap<i64, (f64, f32, f32, u32)> = BTreeMap::new();
    for (t, v) in values.filter(|(_, v)| v.is_finite()) {
        let e = sums
            .entry(t.div_euclid(bucket) * bucket)
            .or_insert((0.0, v, v, 0));
        *e = (e.0 + v as f64, e.1.min(v), e.2.max(v), e.3 + 1);
    }
    sums.into_iter()
        .map(|(ts, (sum, min, max, n))| Point {
            ts,
            avg: (sum / n as f64) as f32,
            min,
            max,
            n: n.min(u16::MAX as u32) as u16,
        })
        .collect()
}

/// One history file open for appending, with the series and descriptions it already holds.
struct OpenFile {
    tier: Tier,
    start: i64,
    file: BufWriter<File>,
    series: HashMap<String, u16>,
    described: HashSet<String>,
}

impl OpenFile {
    /// Opens (or creates) a tier's file for the period starting at `start`. A half-written
    /// record at the end, left by a crash, is cut off first. An unreadable file is set aside.
    fn open(dir: &Path, tier: Tier, start: i64) -> Result<Self> {
        fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
        let path = dir.join(tier.file_name(start));
        let existing = fs::read(&path).ok().filter(|b| !b.is_empty());
        let contents = existing
            .as_deref()
            .and_then(|b| format::parse(b, |_, _| {}));
        if existing.is_some()
            && contents
                .as_ref()
                .is_none_or(|c| c.tier != tier || c.start != start)
        {
            let aside = path.with_extension("mmh.unreadable");
            tracing::warn!(file = %path.display(), "unreadable history file set aside");
            fs::rename(&path, aside)?;
        }
        let contents = contents.filter(|c| c.tier == tier && c.start == start);
        if let Some(c) = contents
            .as_ref()
            .filter(|c| Some(c.valid_len) != existing.as_ref().map(Vec::len))
        {
            // its own handle: Windows won't truncate through one opened only for appending
            OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_len(c.valid_len as u64)?;
        }
        let mut file = OpenOptions::new().create(true).append(true).open(&path)?;
        let (series, described) = match contents {
            Some(c) => {
                let series = c.series.into_iter().zip(0..).collect();
                let described = c
                    .descs
                    .iter()
                    .filter_map(|j| Some(serde_json::from_str::<MetricDesc>(j).ok()?.id))
                    .collect();
                (series, described)
            }
            None => {
                file.write_all(&format::header(tier, start))?;
                (HashMap::new(), HashSet::new())
            }
        };
        Ok(Self {
            tier,
            start,
            file: BufWriter::new(file),
            series,
            described,
        })
    }

    /// Appends one value, first naming its series and describing its metric if this file
    /// hasn't yet, so every file stands on its own.
    fn value(&mut self, key: &str, p: &Point, desc: impl FnOnce() -> Option<String>) -> Result<()> {
        let index = match self.series.get(key) {
            Some(i) => *i,
            None => {
                let Ok(i) = u16::try_from(self.series.len()) else {
                    return Ok(()); // 65 536 series in one file: far past any real machine
                };
                self.file.write_all(&format::series_record(i, key))?;
                self.series.insert(key.into(), i);
                i
            }
        };
        let metric = split_key(key).0;
        if !self.described.contains(metric) {
            if let Some(json) = desc() {
                self.file.write_all(&format::desc_record(&json))?;
            }
            self.described.insert(metric.into());
        }
        self.file
            .write_all(&format::value_record(self.tier, self.start, index, p))?;
        Ok(())
    }
}

/// Appends raw values as the hub receives them.
struct Writer {
    store: Arc<Store>,
    hub: Arc<Hub>,
    raw: HashMap<NodeId, OpenFile>,
    /// Machines whose `machine.json` is written this run.
    seen: HashSet<NodeId>,
    /// Per machine: summarised up to here.
    done: HashMap<NodeId, i64>,
}

impl Writer {
    fn new(store: Arc<Store>, hub: Arc<Hub>) -> Self {
        Self {
            store,
            hub,
            raw: HashMap::new(),
            seen: HashSet::new(),
            done: HashMap::new(),
        }
    }

    fn append(&mut self, u: &Update) {
        if let Err(e) = self.try_append(u) {
            tracing::warn!(machine = %u.machine.short(), "can't write history: {e:#}");
        }
    }

    fn try_append(&mut self, u: &Update) -> Result<()> {
        let dir = self.store.machine_dir(&u.machine);
        if self.seen.insert(u.machine)
            && let Some(m) = self.hub.machine(&u.machine)
        {
            fs::create_dir_all(&dir)?;
            let json = serde_json::json!({ "id": u.machine.to_string(), "name": m.summary.name, "info": m.info });
            fs::write(dir.join("machine.json"), serde_json::to_vec_pretty(&json)?)?;
        }
        let start = Tier::Raw.period_start(u.ts);
        if self.raw.get(&u.machine).is_none_or(|f| f.start != start) {
            if let Some(mut old) = self.raw.remove(&u.machine) {
                old.file.flush()?;
            }
            self.raw.insert(
                u.machine,
                OpenFile::open(&dir.join(Tier::Raw.dir()), Tier::Raw, start)?,
            );
        }
        let f = self.raw.get_mut(&u.machine).expect("opened above");
        let hub = &self.hub;
        // only numbers are kept: states and text stay in the hub's latest values
        for s in u
            .samples
            .iter()
            .filter(|s| s.text.is_none() && s.value.is_finite())
        {
            let key = series_key(&s.id, &s.labels);
            f.value(&key, &Point::raw(u.ts, s.value as f32), || {
                describe(hub, &u.machine, s)
            })?;
        }
        Ok(())
    }

    /// Lets go of a machine whose history is being deleted (its open raw file, what's known).
    fn forget(&mut self, id: &NodeId) {
        self.raw.remove(id);
        self.seen.remove(id);
        self.done.remove(id);
    }

    fn flush(&mut self) {
        for (id, f) in &mut self.raw {
            if let Err(e) = f.file.flush() {
                tracing::warn!(machine = %id.short(), "can't write history: {e}");
            }
        }
    }
}

fn describe(hub: &Hub, machine: &NodeId, s: &Sample) -> Option<String> {
    let m = hub.machine(machine)?;
    serde_json::to_string(m.metrics.iter().find(|d| d.id == s.id)?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collect::{Kind, MachineInfo};
    use crate::transport::leases::Leases;

    // 2026-11-12T00:00:00Z
    const DAY: i64 = 1_794_441_600_000;

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("mm-store-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    fn setup(name: &str) -> (Arc<Store>, Arc<Hub>, NodeId, PathBuf) {
        let data = temp_dir(name);
        let me: NodeId = "07".repeat(32).parse().unwrap();
        let desc = |id: &str, labels: &[&str]| MetricDesc {
            labels: labels.iter().map(|l| l.to_string()).collect(),
            ..MetricDesc::new(id, id, "%", Kind::Gauge, "cpu")
        };
        let hub = Hub::new(
            me,
            "test".into(),
            Leases::new().0,
            MachineInfo::default(),
            vec![desc("cpu.usage", &[]), desc("cpu.core", &["core"])],
        );
        (Store::new(&data, KEEP_DAYS_DEFAULT), hub, me, data)
    }

    fn q(metric: &str, from: i64, to: i64) -> HistoryQuery {
        HistoryQuery {
            metric: metric.into(),
            from,
            to,
        }
    }

    #[test]
    fn history_queries_are_checked() {
        let q = HistoryQuery::parse("metric=cpu.usage&from=1&to=2").unwrap();
        assert_eq!(q.to_query(), "metric=cpu.usage&from=1&to=2");
        assert!(HistoryQuery::parse("metric=cpu.usage&from=2&to=1").is_err());
        assert!(HistoryQuery::parse("metric=../x&from=1&to=2").is_err());
        assert!(HistoryQuery::parse("metric=a%26b&from=1&to=2").is_err());
        assert!(HistoryQuery::parse("from=1&to=2").is_err());
    }

    fn update(me: NodeId, ts: i64, cpu: f64, core: f64) -> Update {
        let mut c = Sample::new("cpu.core", core);
        c.labels.insert("core".into(), "3".into());
        Update {
            machine: me,
            ts,
            samples: vec![Sample::new("cpu.usage", cpu), c],
        }
    }

    #[test]
    fn values_are_written_summarised_and_read_back() {
        let (store, hub, me, data) = setup("cycle");
        let mut w = Writer::new(store.clone(), hub);
        // two hours of a value a minute: 10, 11, ... in hour one; then 50 throughout hour two
        for i in 0..120 {
            let v = if i < 60 { 10.0 + (i % 3) as f64 } else { 50.0 };
            w.append(&update(me, DAY + i * MINUTE_MS + 5_000, v, 1.0));
        }
        w.flush();
        assert!(
            data.join("history")
                .join(me.to_string())
                .join("machine.json")
                .exists()
        );

        // raw read: every value, and labels come back as labels
        let h = store.read(&me, &q("cpu.core", DAY, DAY + HOUR_MS));
        assert_eq!(h.tier, "raw");
        assert_eq!(h.series.len(), 1);
        assert_eq!(
            h.series[0].labels.get("core").map(String::as_str),
            Some("3")
        );
        assert_eq!(h.series[0].points.len(), 60);
        assert_eq!(h.desc.as_ref().map(|d| d.id.as_str()), Some("cpu.core"));

        // summarise the first hour only (the second isn't settled yet), then catch up
        let mut done = HashMap::new();
        store.summarise_all(DAY + HOUR_MS + SETTLE_MS + 1, &mut done);
        assert_eq!(done.get(&me), Some(&(DAY + HOUR_MS)));
        let minute = store
            .machine_dir(&me)
            .join("minute")
            .join(Tier::Minute.file_name(DAY));
        let len_after_first = fs::metadata(&minute).unwrap().len();
        store.summarise_all(DAY + HOUR_MS + SETTLE_MS + 1, &mut done);
        assert_eq!(
            fs::metadata(&minute).unwrap().len(),
            len_after_first,
            "never twice"
        );
        store.summarise_all(DAY + 2 * HOUR_MS + SETTLE_MS + 1, &mut done);

        // a fresh start finds where summaries got to from the files themselves
        assert_eq!(
            summarised_until(&store.machine_dir(&me)),
            Some(DAY + 2 * HOUR_MS)
        );

        // a day's range reads minute values: one per minute, from the files
        let h = store.read(&me, &q("cpu.usage", DAY, DAY + DAY_MS - 1));
        assert_eq!(h.tier, "minute");
        assert_eq!(h.series[0].points.len(), 120);
        // a week's range reads hour values: low, high and average of each hour
        let h = store.read(&me, &q("cpu.usage", DAY, DAY + 7 * DAY_MS));
        assert_eq!(h.tier, "hour");
        let p = &h.series[0].points;
        assert_eq!(p.len(), 2);
        assert_eq!(
            (p[0][0] as i64, p[0][1], p[0][2], p[0][3]),
            (DAY, 11.0, 10.0, 12.0)
        );
        assert_eq!(p[1][1], 50.0);
        let _ = fs::remove_dir_all(data);
    }

    /// A retry after a failed write repeats a day's summary: the repeat never shows twice.
    #[test]
    fn a_repeated_summary_reads_once() {
        let (store, hub, me, data) = setup("repeat");
        let mut w = Writer::new(store.clone(), hub);
        for i in 0..60 {
            w.append(&update(me, DAY + i * MINUTE_MS + 5_000, 10.0, 1.0));
        }
        w.flush();
        let dir = store.machine_dir(&me);
        summarise(&dir, DAY, DAY + HOUR_MS).unwrap();
        summarise(&dir, DAY, DAY + HOUR_MS).unwrap();
        let h = store.read(&me, &q("cpu.usage", DAY, DAY + DAY_MS - 1));
        assert_eq!(h.tier, "minute");
        assert_eq!(h.series[0].points.len(), 60);
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn the_newest_values_come_from_raw_before_they_are_summarised() {
        let (store, hub, me, data) = setup("newest");
        let mut w = Writer::new(store.clone(), hub);
        for i in 0..30 {
            w.append(&update(me, DAY + i * MINUTE_MS, 20.0, 1.0));
        }
        w.flush();
        let h = store.read(&me, &q("cpu.usage", DAY, DAY + DAY_MS - 1));
        assert_eq!(h.tier, "minute");
        assert_eq!(h.series[0].points.len(), 30, "bucketed from raw on the fly");
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn a_torn_record_is_cut_off_before_appending_again() {
        let (store, hub, me, data) = setup("torn");
        let mut w = Writer::new(store.clone(), hub.clone());
        w.append(&update(me, DAY + 1_000, 1.0, 1.0));
        w.flush();
        drop(w);
        let raw = store
            .machine_dir(&me)
            .join("raw")
            .join(Tier::Raw.file_name(DAY));
        let mut f = OpenOptions::new().append(true).open(&raw).unwrap();
        f.write_all(&[3, 0, 0, 1]).unwrap(); // half a value record, as a crash would leave
        drop(f);
        let mut w = Writer::new(store.clone(), hub);
        w.append(&update(me, DAY + 2_000, 2.0, 1.0));
        w.flush();
        let h = store.read(&me, &q("cpu.usage", DAY, DAY + HOUR_MS));
        let values: Vec<f64> = h.series[0].points.iter().map(|p| p[1]).collect();
        assert_eq!(values, [1.0, 2.0]);
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn retention_deletes_old_files_but_keeps_raw_until_summarised() {
        let (store, hub, me, data) = setup("retain");
        let mut w = Writer::new(store.clone(), hub);
        w.append(&update(me, DAY + 1_000, 1.0, 1.0));
        w.flush();
        let raw = store
            .machine_dir(&me)
            .join("raw")
            .join(Tier::Raw.file_name(DAY));
        let later = DAY + 10 * DAY_MS;
        store.retain(later, &HashMap::new());
        assert!(raw.exists(), "not summarised yet");
        let mut done = HashMap::new();
        store.summarise_all(later, &mut done);
        store.retain(later, &done);
        assert!(!raw.exists(), "summarised and past 2 days");
        let minute = store
            .machine_dir(&me)
            .join("minute")
            .join(Tier::Minute.file_name(DAY));
        assert!(minute.exists(), "minute values are kept 14 days");
        store.retain(DAY + 20 * DAY_MS, &done);
        assert!(!minute.exists());
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn a_shorter_retention_cuts_every_tier() {
        let (store, hub, me, data) = setup("keep-days");
        let mut w = Writer::new(store.clone(), hub);
        w.append(&update(me, DAY + 1_000, 1.0, 1.0));
        w.flush();
        let mut done = HashMap::new();
        let later = DAY + 3 * DAY_MS;
        store.summarise_all(later, &mut done);
        let dir = store.machine_dir(&me);
        let minute = dir.join("minute").join(Tier::Minute.file_name(DAY));
        let hour = dir.join("hour").join(Tier::Hour.file_name(DAY));
        store.retain(later, &done);
        assert!(minute.exists() && hour.exists(), "within 14 and 365 days");
        store.set_keep_days(1);
        store.retain(later, &done);
        assert!(!minute.exists(), "older than the 1 day chosen");
        assert!(
            hour.exists(),
            "this month's hour file still has values within the day"
        );
        assert_eq!(keep(Tier::Hour, 1), DAY_MS);
        assert_eq!(keep(Tier::Raw, 365), 2 * DAY_MS);
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn usage_and_delete() {
        let (store, hub, me, data) = setup("delete");
        let mut w = Writer::new(store.clone(), hub);
        w.append(&update(me, DAY + 1_000, 1.0, 1.0));
        w.flush();
        let usage = store.usage();
        assert_eq!(usage.len(), 1);
        assert_eq!(usage[0].id, me);
        assert!(usage[0].bytes > 0);
        assert_eq!(usage[0].oldest_ms, Some(DAY + 1_000));
        w.forget(&me);
        store.remove(&me).unwrap();
        assert!(store.usage().is_empty());
        store.remove(&me).unwrap(); // already gone: fine
        w.append(&update(me, DAY + 2_000, 1.0, 1.0));
        w.flush();
        assert_eq!(
            store.usage().len(),
            1,
            "a machine still reporting starts again"
        );
        let _ = fs::remove_dir_all(data);
    }

    #[test]
    fn label_text_survives_the_series_key() {
        let mut labels = BTreeMap::new();
        labels.insert("mount".into(), r#"/Volumes/My, "Drive"{1}"#.into());
        let key = series_key("disk.usage", &labels);
        assert_eq!(split_key(&key), ("disk.usage", labels));
        assert_eq!(series_key("cpu.usage", &BTreeMap::new()), "cpu.usage");
    }
}
