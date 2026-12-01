//! Exec collectors (docs/collectors.md): your own scripts, listed as `[[exec]]` in this machine's
//! config, run on their interval; what they print as JSON lines becomes metrics like any other.
//!
//! ```json
//! {"describe": [{"id": "battery", "title": "UPS battery", "unit": "%", "kind": "gauge"}]}
//! {"samples": [{"id": "battery", "value": 97}]}
//! ```
//!
//! - Each script runs on its own thread, so a slow one (a speed test) never holds up the scheduler;
//!   `collect` hands over only results that are new since the last call.
//! - It's killed, with anything it started, when its timeout passes.
//! - Its metric IDs become `exec.<name>.<id>`, so it can't pass itself off as a built-in metric.
//! - At startup each is run once with `MM_DESCRIBE=1`, for its `describe` line: metrics are
//!   announced to hosts when a machine connects. A script may print only that line and exit then.
//! - A script runs with mm-core's rights, so mm-core refuses one that anyone else could change: on
//!   Linux and macOS, owned by root or mm-core's own account and not writable by group or others,
//!   all the way up; on Windows, no one but SYSTEM, Administrators, TrustedInstaller and the service
//!   may write it or replace it.

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::collect::{Collector, Kind, MetricDesc, Sample, now_ms};

const NAME_MAX: usize = 32;
const INTERVAL_S: std::ops::RangeInclusive<u64> = 5..=86_400;
const TIMEOUT_S: std::ops::RangeInclusive<u64> = 1..=600;
/// The startup run, for the `describe` line, waits at most this long.
const DESCRIBE_TIMEOUT: Duration = Duration::from_secs(10);
const OUTPUT_MAX: u64 = 256 * 1024;
const ERROR_MAX: usize = 300;
const METRICS_MAX: usize = 32;
const SAMPLES_MAX: usize = 500;
const LABELS_MAX: usize = 4;
/// The group (Machine screen tab) of every script's metrics, My scripts, so they're never mixed in
/// with the built-in ones.
const GROUP: &str = "scripts";

/// One `[[exec]]` entry.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExecConfig {
    /// Lowercase letters, digits, - and _: `ups`, `internet`.
    pub name: String,
    /// The program and its arguments, run directly (no shell): `["/usr/local/bin/ups.sh"]`.
    pub command: Vec<String>,
    #[serde(default = "interval_default")]
    pub interval_s: u64,
    #[serde(default = "timeout_default")]
    pub timeout_s: u64,
}

fn interval_default() -> u64 {
    60
}

fn timeout_default() -> u64 {
    10
}

impl ExecConfig {
    fn check(&self) -> Result<(), String> {
        if self.name.is_empty()
            || self.name.len() > NAME_MAX
            || !self
                .name
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        {
            return Err("a name is 1-32 lowercase letters, digits, - or _".into());
        }
        if self.command.is_empty() || self.command[0].trim().is_empty() {
            return Err("command needs at least a program".into());
        }
        if self
            .command
            .iter()
            .any(|a| a.contains('\0') || a.len() > 4096)
        {
            return Err("a command argument is too long or has a NUL in it".into());
        }
        if !INTERVAL_S.contains(&self.interval_s) {
            return Err("interval_s is 5 to 86400".into());
        }
        if !TIMEOUT_S.contains(&self.timeout_s) || self.timeout_s > self.interval_s {
            return Err("timeout_s is 1 to 600, and no longer than interval_s".into());
        }
        Ok(())
    }
}

/// How one script is doing, for Settings → My scripts and `mm-core exec`.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct ExecStatus {
    pub name: String,
    pub command: Vec<String>,
    pub interval_s: u64,
    pub timeout_s: u64,
    /// "starting", "ok", "failing" (its last run failed), or "blocked" (it won't be run; `error`
    /// says why).
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run_ms: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_ok_ms: Option<i64>,
    /// Its metric IDs, `exec.<name>.<id>`.
    pub metrics: Vec<String>,
}

pub type Statuses = Arc<Mutex<Vec<ExecStatus>>>;

/// Starts every `[[exec]]` entry that passes its checks; the rest are `blocked` in `statuses`,
/// with why. Blocks for the startup runs (at most `DESCRIBE_TIMEOUT`, all at once).
pub fn start(list: &[ExecConfig], data_dir: &Path, statuses: &Statuses) -> Vec<Box<dyn Collector>> {
    let mut seen = std::collections::HashSet::new();
    let mut ready = vec![];
    let mut all = vec![];
    for cfg in list {
        let mut status = ExecStatus {
            name: cfg.name.clone(),
            command: cfg.command.clone(),
            interval_s: cfg.interval_s,
            timeout_s: cfg.timeout_s,
            state: "starting".into(),
            error: None,
            last_run_ms: None,
            last_ok_ms: None,
            metrics: vec![],
        };
        let checked = cfg
            .check()
            .and_then(|()| {
                if seen.insert(cfg.name.clone()) {
                    Ok(())
                } else {
                    Err(format!("another [[exec]] is called {} too", cfg.name))
                }
            })
            .and_then(|()| resolve(&cfg.command));
        match checked {
            Ok(program) => ready.push((cfg.clone(), program, all.len())),
            Err(why) => {
                status.state = "blocked".into();
                status.error = Some(why);
            }
        }
        all.push(status);
    }
    // the file checks, all together (one PowerShell run on Windows)
    let files: Vec<Vec<PathBuf>> = ready
        .iter()
        .map(|(cfg, program, _)| files_of(program, &cfg.command))
        .collect();
    let problems = untrusted(&files.concat(), data_dir);
    let ready: Vec<_> = ready
        .into_iter()
        .zip(files)
        .filter_map(|((cfg, program, i), files)| {
            let found: Vec<&String> = files.iter().filter_map(|f| problems.get(f)).collect();
            if let Some(why) = found.first() {
                all[i].state = "blocked".into();
                all[i].error = Some((*why).clone());
                None
            } else {
                Some((cfg, program, i))
            }
        })
        .collect();
    // the startup runs, for each one's metrics
    let probes: Vec<_> = ready
        .into_iter()
        .map(|(cfg, program, i)| {
            let wait = DESCRIBE_TIMEOUT.min(Duration::from_secs(cfg.timeout_s));
            let args = cfg.command[1..].to_vec();
            let p = program.clone();
            let probe = std::thread::spawn(move || run(&p, &args, wait, true));
            (cfg, program, i, probe)
        })
        .collect();
    let mut out: Vec<Box<dyn Collector>> = vec![];
    for (cfg, program, i, probe) in probes {
        let described = probe
            .join()
            .unwrap_or_else(|_| Err("panicked".into()))
            .and_then(|stdout| describe(&stdout, &cfg.name))
            .map_err(|e| {
                format!("its startup run (MM_DESCRIBE=1) didn't describe its metrics: {e}")
            });
        match described {
            Ok(descs) => {
                all[i].metrics = descs.iter().map(|d| d.id.clone()).collect();
                out.push(Box::new(Exec::spawn(
                    cfg,
                    program,
                    descs,
                    i,
                    statuses.clone(),
                )));
            }
            Err(why) => {
                all[i].state = "blocked".into();
                all[i].error = Some(why);
            }
        }
    }
    for s in all.iter().filter(|s| s.state == "blocked") {
        tracing::warn!(script = %s.name, "not run: {}", s.error.as_deref().unwrap_or(""));
    }
    *statuses.lock().unwrap() = all;
    out
}

/// A run's samples, or why it failed; `None` until the next run finishes.
type Latest = Arc<Mutex<Option<Result<Vec<Sample>, String>>>>;

/// A script on its own thread; `collect` takes what it found since the last call.
struct Exec {
    name: String,
    descs: Vec<MetricDesc>,
    interval: Duration,
    latest: Latest,
    /// Dropped with the collector, which ends the thread after its current run.
    _stop: mpsc::Sender<()>,
}

impl Exec {
    fn spawn(
        cfg: ExecConfig,
        program: PathBuf,
        descs: Vec<MetricDesc>,
        slot: usize,
        statuses: Statuses,
    ) -> Self {
        let latest: Latest = Arc::default();
        let (stop, stopped) = mpsc::channel::<()>();
        let (interval, timeout) = (
            Duration::from_secs(cfg.interval_s),
            Duration::from_secs(cfg.timeout_s),
        );
        let (to, d, name) = (latest.clone(), descs.clone(), cfg.name.clone());
        std::thread::spawn(move || {
            loop {
                let found = run(&program, &cfg.command[1..], timeout, false)
                    .and_then(|out| samples(&out, &name, &d));
                let now = now_ms();
                if let Some(s) = statuses.lock().unwrap().get_mut(slot) {
                    s.last_run_ms = Some(now);
                    match &found {
                        Ok(_) => {
                            s.state = "ok".into();
                            s.error = None;
                            s.last_ok_ms = Some(now);
                        }
                        Err(e) => {
                            s.state = "failing".into();
                            s.error = Some(e.clone());
                        }
                    }
                }
                *to.lock().unwrap() = Some(found);
                match stopped.recv_timeout(interval) {
                    Err(RecvTimeoutError::Timeout) => {}
                    _ => return,
                }
            }
        });
        Self {
            name: format!("exec.{}", cfg.name),
            descs,
            interval,
            latest,
            _stop: stop,
        }
    }
}

impl Collector for Exec {
    fn name(&self) -> &str {
        &self.name
    }
    fn describe(&self) -> Vec<MetricDesc> {
        self.descs.clone()
    }
    fn default_interval(&self) -> Duration {
        self.interval
    }
    fn supported(&self) -> Result<(), String> {
        Ok(())
    }
    fn collect(&mut self, emit: &mut dyn FnMut(Sample)) -> anyhow::Result<()> {
        match self.latest.lock().unwrap().take() {
            Some(Ok(samples)) => samples.into_iter().for_each(emit),
            Some(Err(e)) => anyhow::bail!(e),
            None => {}
        }
        Ok(())
    }
}

/// An entry's own checks, then its program's full path (for `mm-core exec test`).
pub fn check_and_resolve(cfg: &ExecConfig) -> Result<PathBuf, String> {
    cfg.check().and_then(|()| resolve(&cfg.command))
}

/// Why the service would refuse to run this, if it would (for `mm-core exec test`). Run by a
/// person rather than the service, "mm-core's own account" is read from the data folder's owner.
pub fn refused(program: &Path, command: &[String], data_dir: &Path) -> Option<String> {
    let files = files_of(program, command);
    let problems = untrusted(&files, data_dir);
    files.iter().find_map(|f| problems.get(f).cloned())
}

/// The program's full path: as given if it has a directory in it, otherwise found on PATH.
fn resolve(command: &[String]) -> Result<PathBuf, String> {
    let program = Path::new(&command[0]);
    if program.components().count() > 1 {
        return program
            .canonicalize()
            .map_err(|e| format!("can't find {}: {e}", program.display()));
    }
    let exts: Vec<String> = if cfg!(windows) && program.extension().is_none() {
        std::env::var("PATHEXT")
            .unwrap_or_else(|_| ".EXE;.CMD;.BAT".into())
            .split(';')
            .map(str::to_string)
            .collect()
    } else {
        vec![String::new()]
    };
    std::env::var_os("PATH")
        .iter()
        .flat_map(std::env::split_paths)
        .flat_map(|dir| {
            exts.iter()
                .map(move |e| dir.join(format!("{}{e}", command[0])))
        })
        .find(|p| p.is_file())
        .and_then(|p| p.canonicalize().ok())
        .ok_or_else(|| format!("can't find {} on PATH; give its full path", command[0]))
}

/// The files a run depends on: the program, and every argument that names a file (a script given
/// to an interpreter, say), each fully resolved.
fn files_of(program: &Path, command: &[String]) -> Vec<PathBuf> {
    let mut files = vec![program.to_path_buf()];
    files.extend(
        command[1..]
            .iter()
            .map(Path::new)
            .filter(|p| p.is_file())
            .filter_map(|p| p.canonicalize().ok()),
    );
    files
}

/// Why each file that anyone but root (or an administrator) and mm-core's own account could
/// change can't be run, keyed by the file.
#[cfg(unix)]
fn untrusted(files: &[PathBuf], data_dir: &Path) -> BTreeMap<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    // mm-core's own account owns its data folder
    let me = std::fs::metadata(data_dir).map(|m| m.uid()).ok();
    let mut out = BTreeMap::new();
    for file in files {
        for (i, p) in file.ancestors().enumerate() {
            let Ok(meta) = std::fs::metadata(p) else {
                out.insert(file.clone(), format!("can't check {}", p.display()));
                break;
            };
            let mode = meta.mode();
            // a sticky folder (/tmp) lets no one replace another's file in it
            let shared_ok = i > 0 && meta.is_dir() && mode & 0o1000 != 0;
            let owner_ok = meta.uid() == 0 || Some(meta.uid()) == me;
            if !owner_ok || (mode & 0o022 != 0 && !shared_ok) {
                out.insert(
                    file.clone(),
                    format!(
                        "{} can be changed by someone other than root or mm-core's account \
                         (owner uid {}, mode {:o}), so it could be used to run anything as \
                         mm-core; make root its owner and take away group and other write access",
                        p.display(),
                        meta.uid(),
                        mode & 0o7777
                    ),
                );
                break;
            }
        }
    }
    out
}

/// As above, from each file's and folder's access list, read by PowerShell by SID (names differ
/// by language).
#[cfg(windows)]
fn untrusted(files: &[PathBuf], _data_dir: &Path) -> BTreeMap<PathBuf, String> {
    let mut out = BTreeMap::new();
    if files.is_empty() {
        return out;
    }
    let mut paths: Vec<PathBuf> = vec![];
    for f in files {
        // the drive's root lets users make folders in it, which can't replace anything here
        for p in f
            .ancestors()
            .filter(|p| p.parent().is_some_and(|q| q.parent().is_some()))
        {
            if !paths.contains(&p.to_path_buf()) {
                paths.push(p.to_path_buf());
            }
        }
    }
    let shown = |p: &Path| {
        p.display()
            .to_string()
            .trim_start_matches(r"\\?\")
            .to_string()
    };
    let list: Vec<String> = paths.iter().map(|p| shown(p)).collect();
    const SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
foreach ($p in ($env:MM_PATHS -split "`n")) {
  $a = Get-Acl -LiteralPath $p
  "O`t$p`t" + $a.GetOwner([System.Security.Principal.SecurityIdentifier]).Value
  foreach ($r in $a.GetAccessRules($true, $true, [System.Security.Principal.SecurityIdentifier])) {
    "A`t$p`t" + $r.IdentityReference.Value + "`t" + [int64]$r.FileSystemRights + "`t" + $r.AccessControlType + "`t" + $r.PropagationFlags
  }
}"#;
    let ran = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("MM_PATHS", list.join("\n"))
        .stdin(Stdio::null())
        .output();
    let text = match ran {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        Ok(o) => {
            let why = format!(
                "can't check who may change it: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            );
            files
                .iter()
                .for_each(|f| drop(out.insert(f.clone(), why.clone())));
            return out;
        }
        Err(e) => {
            files.iter().for_each(|f| {
                drop(out.insert(f.clone(), format!("can't run PowerShell to check it: {e}")))
            });
            return out;
        }
    };
    let bad = windows_problems(&text, &files.iter().map(|f| shown(f)).collect::<Vec<_>>());
    for f in files {
        let mine: Vec<&String> = f
            .ancestors()
            .filter_map(|p| bad.get(&shown(p).to_lowercase()))
            .collect();
        if let Some(why) = mine.first() {
            out.insert(f.clone(), (*why).clone());
        }
    }
    out
}

/// Reads the PowerShell lines above: who can write each file or replace each folder's contents.
/// Keyed by lowercased path. `leaves` are the files themselves (the rest are folders).
#[cfg(any(windows, test))]
fn windows_problems(text: &str, leaves: &[String]) -> BTreeMap<String, String> {
    // SYSTEM, Administrators, LocalService (mm-core), TrustedInstaller
    const TRUSTED: [&str; 4] = [
        "S-1-5-18",
        "S-1-5-32-544",
        "S-1-5-19",
        "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464",
    ];
    // write data, append, delete, change permissions, take ownership, generic all/write
    const FILE_BITS: u32 = 0x2 | 0x4 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000 | 0x4000_0000;
    // delete what's in it, delete or rename it, change permissions, take ownership, generic all
    const FOLDER_BITS: u32 = 0x40 | 0x1_0000 | 0x4_0000 | 0x8_0000 | 0x1000_0000;
    let leaves: Vec<String> = leaves.iter().map(|l| l.to_lowercase()).collect();
    let mut out = BTreeMap::new();
    for line in text.lines() {
        let f: Vec<&str> = line.trim_end().split('\t').collect();
        let why = match f.as_slice() {
            ["O", path, sid] if leaves.contains(&path.to_lowercase()) && !TRUSTED.contains(sid) => {
                Some((
                    path,
                    format!("{path} is owned by {sid}, who can change who may write it"),
                ))
            }
            ["A", path, sid, rights, "Allow", propagation]
                if !propagation.contains("InheritOnly") && !TRUSTED.contains(sid) =>
            {
                let mask = rights.parse::<i64>().unwrap_or(-1) as u32;
                let bits = if leaves.contains(&path.to_lowercase()) {
                    FILE_BITS
                } else {
                    FOLDER_BITS
                };
                (mask & bits != 0).then(|| (path, format!("{path} can be changed by {sid}")))
            }
            _ => None,
        };
        if let Some((path, why)) = why {
            out.entry(path.to_lowercase()).or_insert(format!(
                "{why}, so it could be used to run anything as mm-core; keep scripts where only \
                 administrators can change them, such as C:\\ProgramData\\mm\\scripts"
            ));
        }
    }
    out
}

/// Runs the program once: its standard output, or why it failed. Killed, with whatever it started,
/// once `timeout` passes.
pub fn run(
    program: &Path,
    args: &[String],
    timeout: Duration,
    describe_only: bool,
) -> Result<String, String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if describe_only {
        cmd.env("MM_DESCRIBE", "1");
    } else {
        cmd.env_remove("MM_DESCRIBE");
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0); // its own group, so a timeout can stop everything it started
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd.spawn().map_err(|e| format!("can't start it: {e}"))?;
    let deadline = Instant::now() + timeout;
    let (tx, rx) = mpsc::channel();
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let to = tx.clone();
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let got = (&mut stdout).take(OUTPUT_MAX + 1).read_to_end(&mut out);
        let _ = std::io::copy(&mut stdout, &mut std::io::sink()); // never block it on a full pipe
        let _ = to.send((true, got.map(|_| out)));
    });
    std::thread::spawn(move || {
        // only the end is kept: the error is usually last
        let mut tail = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(n) = stderr.read(&mut buf) {
            if n == 0 {
                break;
            }
            tail.extend_from_slice(&buf[..n]);
            if tail.len() > 8192 {
                tail.drain(..tail.len() - 4096);
            }
        }
        let _ = tx.send((false, Ok(tail)));
    });
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                stop(&mut child);
                return Err(format!(
                    "took longer than its {}s timeout, so it was stopped",
                    timeout.as_secs()
                ));
            }
            Err(e) => return Err(format!("can't wait for it: {e}")),
        }
    };
    let (mut out, mut err) = (None, Vec::new());
    for _ in 0..2 {
        // something it started may still hold the pipes open
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .max(Duration::from_secs(1));
        match rx.recv_timeout(wait) {
            Ok((true, got)) => out = Some(got.map_err(|e| format!("can't read its output: {e}"))?),
            Ok((false, got)) => err = got.unwrap_or_default(),
            Err(_) => {
                stop(&mut child);
                return Err("it left something running that kept its output open".into());
            }
        }
    }
    let out = out.unwrap_or_default();
    if !status.success() {
        let text = String::from_utf8_lossy(&err);
        let last = text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("")
            .trim();
        return Err(cut(&if last.is_empty() {
            format!("exited with {status}")
        } else {
            format!("exited with {status}: {last}")
        }));
    }
    if out.len() as u64 > OUTPUT_MAX {
        return Err(format!("printed more than {} KB", OUTPUT_MAX / 1024));
    }
    String::from_utf8(out).map_err(|_| "printed something that isn't UTF-8 text".into())
}

/// Stops a run and everything it started.
fn stop(child: &mut std::process::Child) {
    let pid = child.id().to_string();
    #[cfg(unix)]
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let _ = child.kill();
    let _ = child.wait();
}

fn cut(s: &str) -> String {
    if s.chars().count() <= ERROR_MAX {
        s.to_string()
    } else {
        format!("{}…", s.chars().take(ERROR_MAX).collect::<String>())
    }
}

#[derive(Deserialize)]
struct Line {
    describe: Option<Vec<DescIn>>,
    samples: Option<Vec<SampleIn>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DescIn {
    id: String,
    title: String,
    #[serde(default)]
    unit: String,
    kind: Kind,
    #[serde(default)]
    labels: Vec<String>,
    min: Option<f64>,
    max: Option<f64>,
    /// Accepted for scripts written for 0.1.61 and earlier, and ignored: see GROUP.
    #[serde(default, rename = "group")]
    _group: Option<serde::de::IgnoredAny>,
    help: Option<String>,
    warn: Option<f64>,
    crit: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SampleIn {
    id: String,
    #[serde(default)]
    labels: BTreeMap<String, String>,
    value: Option<f64>,
    text: Option<String>,
}

/// Each output line as JSON; a line that isn't is an error, so a script's mistakes show.
fn lines(out: &str) -> Result<Vec<Line>, String> {
    out.lines()
        .filter(|l| !l.trim().is_empty())
        .enumerate()
        .map(|(i, l)| serde_json::from_str(l).map_err(|e| format!("line {}: {e}", i + 1)))
        .collect()
}

fn plain(s: &str, max: usize) -> bool {
    !s.is_empty() && s.chars().count() <= max && !s.chars().any(char::is_control)
}

fn word(s: &str, max: usize, extra: &[u8]) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.as_bytes()[0].is_ascii_alphanumeric()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || extra.contains(&b))
}

/// The metrics a script describes, with IDs made `exec.<name>.<id>`.
pub fn describe(out: &str, name: &str) -> Result<Vec<MetricDesc>, String> {
    let list = lines(out)?
        .into_iter()
        .find_map(|l| l.describe)
        .ok_or("no {\"describe\": […]} line")?;
    if list.is_empty() || list.len() > METRICS_MAX {
        return Err(format!("describe 1 to {METRICS_MAX} metrics"));
    }
    let mut out: Vec<MetricDesc> = vec![];
    for d in list {
        let bad = |what: &str| Err(format!("{}: {what}", d.id));
        if !word(&d.id, 48, b"._-") {
            return Err(format!(
                "{:?} isn't a metric id (lowercase letters, digits, . _ -)",
                d.id
            ));
        }
        if !plain(&d.title, 80) {
            return bad("title is 1-80 characters");
        }
        if d.unit.chars().count() > 16 || d.unit.chars().any(char::is_control) {
            return bad("unit is at most 16 characters");
        }
        if d.labels.len() > LABELS_MAX || d.labels.iter().any(|l| !word(l, 32, b"_")) {
            return bad("at most 4 labels, each lowercase letters, digits and _");
        }
        let numbers = [d.min, d.max, d.warn, d.crit];
        if numbers.iter().flatten().any(|v| !v.is_finite()) {
            return bad("min, max, warn and crit are numbers");
        }
        if let (Some(lo), Some(hi)) = (d.min, d.max)
            && lo >= hi
        {
            return bad("min is below max");
        }
        if d.help.as_deref().is_some_and(|h| h.chars().count() > 500) {
            return bad("help is at most 500 characters");
        }
        let id = format!("exec.{name}.{}", d.id);
        if out.iter().any(|m| m.id == id) {
            return bad("described twice");
        }
        let mut m = MetricDesc::new(&id, &d.title, &d.unit, d.kind, GROUP);
        m.labels = d.labels;
        (m.min, m.max, m.warn, m.crit, m.help) = (d.min, d.max, d.warn, d.crit, d.help);
        out.push(m);
    }
    Ok(out)
}

/// Every sample a run printed, checked against what the script described.
pub fn samples(out: &str, name: &str, descs: &[MetricDesc]) -> Result<Vec<Sample>, String> {
    let mut found: Vec<Sample> = vec![];
    for s in lines(out)?.into_iter().filter_map(|l| l.samples).flatten() {
        let id = format!("exec.{name}.{}", s.id);
        let d = descs
            .iter()
            .find(|d| d.id == id)
            .ok_or_else(|| format!("{}: not in its describe line", s.id))?;
        let mut keys: Vec<&String> = s.labels.keys().collect();
        let mut want: Vec<&String> = d.labels.iter().collect();
        keys.sort();
        want.sort();
        if keys != want {
            return Err(format!("{}: labels must be exactly {:?}", s.id, d.labels));
        }
        if s.labels.values().any(|v| !plain(v, 200)) {
            return Err(format!("{}: a label value is 1-200 characters", s.id));
        }
        let text = matches!(d.kind, Kind::State | Kind::Info);
        let sample = Sample {
            id,
            labels: s.labels,
            value: match (s.value, text) {
                (Some(v), _) if v.is_finite() => v,
                (None, true) => 0.0,
                _ => return Err(format!("{}: value must be a number", s.id)),
            },
            text: match (s.text, text) {
                (Some(t), true) if plain(&t, 200) => Some(t),
                (None, false) => None,
                (_, true) => {
                    return Err(format!(
                        "{}: a {:?} needs text, 1-200 characters",
                        s.id, d.kind
                    ));
                }
                (Some(_), false) => {
                    return Err(format!("{}: only state and info metrics take text", s.id));
                }
            },
        };
        if found.iter().any(|f| f.key() == sample.key()) {
            return Err(format!("{}: the same series twice in one run", s.id));
        }
        found.push(sample);
        if found.len() > SAMPLES_MAX {
            return Err(format!("more than {SAMPLES_MAX} samples in one run"));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UPS: &str = r#"{"describe": [{"id": "battery", "title": "UPS battery", "unit": "%", "kind": "gauge", "min": 0, "max": 100, "group": "system"}, {"id": "status", "title": "UPS status", "kind": "state"}, {"id": "ping", "title": "Ping", "unit": "ms", "kind": "gauge", "labels": ["host"], "warn": 50, "crit": 200}]}"#;

    #[test]
    fn describes_and_samples() {
        let d = describe(UPS, "ups").unwrap();
        let ids: Vec<&str> = d.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(
            ids,
            ["exec.ups.battery", "exec.ups.status", "exec.ups.ping"]
        );
        assert!(
            d.iter().all(|m| m.group == GROUP),
            "a script's group is ignored"
        );
        assert_eq!((d[2].warn, d[2].crit), (Some(50.0), Some(200.0)));

        let out = format!(
            "{UPS}\n\n{}\n{}\n",
            r#"{"samples": [{"id": "battery", "value": 97}, {"id": "status", "text": "on mains"}]}"#,
            r#"{"samples": [{"id": "ping", "labels": {"host": "1.1.1.1"}, "value": 12.5}]}"#
        );
        let s = samples(&out, "ups", &d).unwrap();
        assert_eq!(s.len(), 3);
        assert_eq!((s[0].id.as_str(), s[0].value), ("exec.ups.battery", 97.0));
        assert_eq!(s[1].text.as_deref(), Some("on mains"));
        assert_eq!(s[2].labels["host"], "1.1.1.1");
    }

    #[test]
    fn mistakes_are_named() {
        let d = describe(UPS, "ups").unwrap();
        let err = |line: &str| samples(line, "ups", &d).unwrap_err();
        assert!(
            err(r#"{"samples": [{"id": "nope", "value": 1}]}"#).contains("not in its describe")
        );
        assert!(err(r#"{"samples": [{"id": "ping", "value": 1}]}"#).contains("labels"));
        assert!(err(r#"{"samples": [{"id": "battery"}]}"#).contains("number"));
        assert!(err(r#"{"samples": [{"id": "status", "value": 1}]}"#).contains("needs text"));
        assert!(
            err(r#"{"samples": [{"id": "battery", "value": 1, "text": "x"}]}"#)
                .contains("only state")
        );
        assert!(
            err(r#"{"samples": [{"id": "battery", "value": 1}, {"id": "battery", "value": 2}]}"#)
                .contains("twice")
        );
        assert!(err("battery=97").contains("line 1"));

        let bad = |json: &str| describe(json, "x").is_err();
        assert!(bad(r#"{"samples": []}"#), "no describe line");
        assert!(bad(r#"{"describe": []}"#));
        assert!(bad(
            r#"{"describe": [{"id": "Bad ID", "title": "t", "kind": "gauge"}]}"#
        ));
        assert!(bad(
            r#"{"describe": [{"id": "a", "title": "", "kind": "gauge"}]}"#
        ));
        assert!(bad(
            r#"{"describe": [{"id": "a", "title": "t", "kind": "gauge", "min": 5, "max": 1}]}"#
        ));
        assert!(bad(
            r#"{"describe": [{"id": "a", "title": "t", "kind": "speed"}]}"#
        ));
        assert!(bad(
            r#"{"describe": [{"id": "a", "title": "t", "kind": "gauge", "extra": 1}]}"#
        ));
        assert!(bad(
            r#"{"describe": [{"id": "a", "title": "t", "kind": "gauge"}, {"id": "a", "title": "t", "kind": "gauge"}]}"#
        ));
    }

    #[test]
    fn config_is_checked() {
        let ok = ExecConfig {
            name: "ups".into(),
            command: vec!["/bin/true".into()],
            interval_s: 60,
            timeout_s: 10,
        };
        assert!(ok.check().is_ok());
        let bad = |f: fn(&mut ExecConfig)| {
            let mut c = ok.clone();
            f(&mut c);
            c.check().is_err()
        };
        assert!(bad(|c| c.name = "UPS".into()));
        assert!(bad(|c| c.name = String::new()));
        assert!(bad(|c| c.command = vec![]));
        assert!(bad(|c| c.interval_s = 1));
        assert!(bad(|c| c.timeout_s = 0));
        assert!(bad(|c| c.timeout_s = 61));
        let cfg: crate::config::Config = toml::from_str(
            "[[exec]]\nname = \"ups\"\ncommand = [\"/usr/local/bin/ups.sh\", \"--json\"]\ninterval_s = 30\n",
        )
        .unwrap();
        assert_eq!((cfg.exec[0].interval_s, cfg.exec[0].timeout_s), (30, 10));
    }

    #[test]
    fn windows_access_lists() {
        let leaf = r"C:\ProgramData\mm\scripts\ups.ps1";
        let text = [
            format!("O\t{leaf}\tS-1-5-32-544"),
            format!("A\t{leaf}\tS-1-5-18\t2032127\tAllow\tNone"),
            format!("A\t{leaf}\tS-1-5-32-545\t1179817\tAllow\tNone"), // Users: read and run
            "A\tC:\\ProgramData\tS-1-5-32-545\t278\tAllow\tNone".into(), // Users: make files in it
            "A\tC:\\ProgramData\tS-1-3-0\t268435456\tAllow\tInheritOnly".into(),
        ]
        .join("\n");
        assert!(windows_problems(&text, &[leaf.into()]).is_empty());

        let modify = format!("{text}\nA\t{leaf}\tS-1-5-21-1-2-3-1001\t1245631\tAllow\tNone");
        let found = windows_problems(&modify, &[leaf.into()]);
        assert!(found[&leaf.to_lowercase()].contains("S-1-5-21-1-2-3-1001"));
        let owned = format!("O\t{leaf}\tS-1-5-21-1-2-3-1001");
        assert!(
            windows_problems(&owned, &[leaf.into()])[&leaf.to_lowercase()].contains("owned by")
        );
        let folder = "A\tC:\\Users\\bob\tS-1-5-21-1-2-3-1001\t2032127\tAllow\tNone";
        assert!(windows_problems(folder, &[leaf.into()]).contains_key(r"c:\users\bob"));
    }

    #[cfg(unix)]
    mod unix {
        use super::super::*;
        use std::os::unix::fs::PermissionsExt;

        fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
            let p = dir.join(name);
            std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        }

        fn tmp(name: &str) -> PathBuf {
            let d = std::env::temp_dir().join(format!("mm-exec-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
            d.canonicalize().unwrap()
        }

        #[test]
        fn runs_and_stops() {
            let d = tmp("run");
            let ok = script(
                &d,
                "ok.sh",
                r#"[ "$MM_DESCRIBE" = 1 ] && echo described; echo out; echo oops >&2"#,
            );
            assert_eq!(
                run(&ok, &[], Duration::from_secs(5), false).unwrap(),
                "out\n"
            );
            assert_eq!(
                run(&ok, &[], Duration::from_secs(5), true).unwrap(),
                "described\nout\n"
            );
            let fail = script(
                &d,
                "fail.sh",
                "echo first >&2; echo why it failed >&2; exit 3",
            );
            let e = run(&fail, &[], Duration::from_secs(5), false).unwrap_err();
            assert!(e.contains("why it failed") && e.contains('3'), "{e}");
            // a child that outlives the script is stopped too
            let slow = script(&d, "slow.sh", "sleep 30 & sleep 30");
            let started = Instant::now();
            let e = run(&slow, &[], Duration::from_secs(1), false).unwrap_err();
            assert!(e.contains("timeout"), "{e}");
            assert!(started.elapsed() < Duration::from_secs(5));
            let _ = std::fs::remove_dir_all(&d);
        }

        #[test]
        fn only_trusted_files_run() {
            let d = tmp("trust");
            let ok = script(&d, "ok.sh", "true");
            // this test's own account stands in for mm-core's
            assert!(untrusted(std::slice::from_ref(&ok), &d).is_empty());
            std::fs::set_permissions(&ok, std::fs::Permissions::from_mode(0o775)).unwrap();
            let found = untrusted(std::slice::from_ref(&ok), &d);
            assert!(found[&ok].contains("changed by someone other"), "{found:?}");
            std::fs::set_permissions(&ok, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o777)).unwrap();
            assert!(
                !untrusted(std::slice::from_ref(&ok), &d).is_empty(),
                "a folder anyone can write"
            );
            std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
            let _ = std::fs::remove_dir_all(&d);
        }

        #[test]
        fn starts_end_to_end() {
            let d = tmp("start");
            let s = script(
                &d,
                "t.sh",
                r#"echo '{"describe": [{"id": "n", "title": "N", "kind": "gauge"}]}'
[ "$MM_DESCRIBE" = 1 ] && exit 0
echo '{"samples": [{"id": "n", "value": 7}]}'"#,
            );
            let cfg = |name: &str, cmd: Vec<String>| ExecConfig {
                name: name.into(),
                command: cmd,
                interval_s: 60,
                timeout_s: 5,
            };
            let statuses: Statuses = Arc::default();
            let list = [
                cfg("good", vec![s.display().to_string()]),
                cfg("good", vec![s.display().to_string()]),
                cfg("missing", vec!["/no/such/thing".into()]),
            ];
            let mut started = start(&list, &d, &statuses);
            assert_eq!(started.len(), 1);
            assert_eq!(started[0].describe()[0].id, "exec.good.n");
            let st = statuses.lock().unwrap().clone();
            assert_eq!(st[1].state, "blocked");
            assert!(st[1].error.as_deref().unwrap().contains("another"));
            assert!(st[2].error.as_deref().unwrap().contains("can't find"));
            // the first full run, on its own thread
            let mut got = vec![];
            for _ in 0..100 {
                started[0].collect(&mut |s| got.push(s)).unwrap();
                if !got.is_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!((got[0].id.as_str(), got[0].value), ("exec.good.n", 7.0));
            assert_eq!(statuses.lock().unwrap()[0].state, "ok");
            let _ = std::fs::remove_dir_all(&d);
        }
    }
}
