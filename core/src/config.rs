use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;

use crate::app::name::{AGENT_PORT, API_PORT, REMOTE_PORT, SHORT};

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub role: Role,
    /// Display name for this machine; its hostname if unset.
    pub name: Option<String>,
    /// Hosts accept agents here.
    pub port: u16,
    /// The local API (loopback only).
    pub api_port: u16,
    /// mDNS advertise/browse. Turn off on networks that block multicast; pair by address then.
    pub discovery: bool,
    /// Serve the dashboard to browsers (`mm-core dashboard on|off`). The desktop app works either way.
    pub dashboard: bool,
    /// The dashboard over HTTPS from other computers, behind a password (`mm-core set-password`).
    pub remote: bool,
    pub remote_port: u16,
    /// Hosts: how many days of history to keep (Settings → History).
    pub history_days: u32,
    /// Disks this machine doesn't report, by where they're mounted (`/Volumes/Backup`, `D:\`): a
    /// backup disk that's meant to be nearly full, say. Settings → This machine → Disks.
    pub ignore_disks: Vec<String>,
    /// Per-collector overrides, keyed by collector name: `[collectors.thermal]`.
    pub collectors: BTreeMap<String, CollectorConfig>,
    /// OS log errors as events: journald (priority err and worse), the Event Log (System and
    /// Application, Error and Critical), and on macOS the processes listed below.
    pub os_events: bool,
    /// macOS: processes whose unified-log errors and faults become events, such as "backupd"
    /// (Time Machine). None by default: the rest of macOS logs about 100,000 errors an hour.
    pub os_event_processes: Vec<String>,
    /// A syslog listener on 127.0.0.1 (UDP and TCP) for programs on this machine; off by default.
    pub syslog: bool,
    pub syslog_port: u16,
    /// Your own scripts as collectors (`[[exec]]`, docs/collectors.md). Only in this file, by hand:
    /// nothing else (no API, no host) can add one, because they run with mm-core's rights.
    pub exec: Vec<crate::collectors::exec::ExecConfig>,
    /// Hosts: alert rules (Settings → Alerts, `mm-core alerts`). Out of the box: disks over 90%,
    /// memory over 95%, and machines offline, each for 10 minutes.
    pub alerts: Vec<crate::alerts::Rule>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            role: Role::default(),
            name: None,
            port: AGENT_PORT,
            api_port: API_PORT,
            discovery: true,
            dashboard: true,
            remote: false,
            remote_port: REMOTE_PORT,
            history_days: crate::store::KEEP_DAYS_DEFAULT,
            ignore_disks: Vec::new(),
            collectors: BTreeMap::new(),
            os_events: true,
            os_event_processes: Vec::new(),
            syslog: false,
            syslog_port: crate::events::syslog::PORT,
            exec: Vec::new(),
            alerts: crate::alerts::defaults(),
        }
    }
}

#[derive(
    Debug, Default, Clone, Copy, PartialEq, Deserialize, serde::Serialize, utoipa::ToSchema,
)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    #[default]
    Agent,
    Host,
    Both,
}

impl Role {
    pub fn as_str(self) -> &'static str {
        match self {
            Role::Agent => "agent",
            Role::Host => "host",
            Role::Both => "both",
        }
    }

    /// Receives agents and keeps the fleet view.
    pub fn hosts(self) -> bool {
        matches!(self, Role::Host | Role::Both)
    }

    /// Reports to paired hosts.
    pub fn reports(self) -> bool {
        matches!(self, Role::Agent | Role::Both)
    }
}

impl std::str::FromStr for Role {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self> {
        match s {
            "agent" => Ok(Role::Agent),
            "host" => Ok(Role::Host),
            "both" => Ok(Role::Both),
            _ => anyhow::bail!("role must be agent, host or both"),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct CollectorConfig {
    pub enabled: bool,
    pub interval_s: Option<u64>,
}

impl Default for CollectorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_s: None,
        }
    }
}

impl Config {
    /// A missing file means defaults; a malformed one is an error.
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                toml::from_str(&text).with_context(|| format!("invalid config {}", path.display()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e).with_context(|| format!("can't read {}", path.display())),
        }
    }

    /// Changes the role in the file, keeping everything else (comments included) as it was.
    pub fn save_role(path: &Path, role: Role) -> Result<()> {
        Self::save_setting(path, "role", role.as_str())
    }

    /// The display name (`name = …`); this machine's hostname is used while it's unset.
    pub fn save_name(path: &Path, name: &str) -> Result<()> {
        Self::save_setting(path, "name", name)
    }

    /// Sets one top-level key, keeping everything else (comments included) as it was.
    pub fn save_setting(path: &Path, key: &str, value: impl Into<toml_edit::Value>) -> Result<()> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e).with_context(|| format!("can't read {}", path.display())),
        };
        let mut doc: toml_edit::DocumentMut = text
            .parse()
            .with_context(|| format!("invalid config {}", path.display()))?;
        doc[key] = toml_edit::value(value);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        // beside and renamed: a crash or full disk mid-write must not leave a torn config,
        // which would stop mm-core starting. In place only if the folder itself isn't writable.
        let text = doc.to_string();
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, &text)
            .and_then(|()| std::fs::rename(&tmp, path))
            .or_else(|_| std::fs::write(path, &text))
            .with_context(|| format!("can't write {}", path.display()))
    }

    /// Saves the alert rules as `alerts = [{ metric = "disk.usage", above = 90, minutes = 10 }, …]`.
    pub fn save_alerts(path: &Path, rules: &[crate::alerts::Rule]) -> Result<()> {
        let mut list = toml_edit::Array::new();
        for r in rules {
            let mut t = toml_edit::InlineTable::new();
            t.insert("metric", r.metric.as_str().into());
            if let Some(a) = r.above {
                t.insert("above", a.into());
            }
            if let Some(b) = r.below {
                t.insert("below", b.into());
            }
            t.insert("minutes", i64::from(r.minutes).into());
            if !r.machines.is_empty() {
                let ids: toml_edit::Array = r.machines.iter().map(String::as_str).collect();
                t.insert("machines", ids.into());
            }
            let severity = serde_json::to_value(r.severity)?;
            t.insert("severity", severity.as_str().unwrap_or("warning").into());
            list.push(t);
        }
        Self::save_setting(path, "alerts", list)
    }

    pub fn collector(&self, name: &str) -> CollectorConfig {
        self.collectors.get(name).cloned().unwrap_or_default()
    }

    pub fn interval_override(&self, name: &str) -> Option<Duration> {
        self.collector(name)
            .interval_s
            .map(|s| Duration::from_secs(s.max(1)))
    }
}

#[derive(Debug, Clone)]
pub struct Paths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
}

impl Paths {
    /// `--config` puts everything next to that file (tests, the benchmark, portable installs).
    pub fn resolve(config_file: Option<PathBuf>) -> Self {
        match config_file {
            Some(file) => Self {
                data_dir: file.parent().map(Path::to_path_buf).unwrap_or_default(),
                config_file: file,
            },
            None => default_paths(),
        }
    }

    #[cfg_attr(target_os = "linux", allow(dead_code))] // Linux logs to journald
    pub fn log_dir(&self) -> PathBuf {
        self.data_dir.join("logs")
    }
}

#[cfg(target_os = "linux")]
fn default_paths() -> Paths {
    Paths {
        config_file: format!("/etc/{SHORT}/config.toml").into(),
        data_dir: format!("/var/lib/{SHORT}").into(),
    }
}

/// LaunchAgent, so per-user (docs/architecture.md §10).
#[cfg(target_os = "macos")]
fn default_paths() -> Paths {
    let home = std::env::var_os("HOME").unwrap_or_default();
    let base = PathBuf::from(home)
        .join("Library/Application Support")
        .join(SHORT);
    Paths {
        config_file: base.join("config.toml"),
        data_dir: base,
    }
}

#[cfg(windows)]
fn default_paths() -> Paths {
    let program_data = std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into());
    let base = PathBuf::from(program_data).join(SHORT);
    Paths {
        config_file: base.join("config.toml"),
        data_dir: base,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_overrides_and_ignores_unknown_keys() {
        let cfg: Config = toml::from_str(
            r#"
            role = "both"
            future_setting = 1
            [collectors.thermal]
            enabled = false
            [collectors.cpu]
            interval_s = 0
            "#,
        )
        .unwrap();
        assert_eq!(cfg.role, Role::Both);
        assert!(!cfg.collector("thermal").enabled);
        assert!(cfg.collector("mem").enabled);
        assert_eq!(cfg.interval_override("cpu"), Some(Duration::from_secs(1)));
        assert_eq!(cfg.interval_override("mem"), None);
    }

    #[test]
    fn saving_the_role_keeps_comments_and_other_settings() {
        let dir = std::env::temp_dir().join(format!("mm-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("config.toml");
        Config::save_role(&path, Role::Host).unwrap();
        assert_eq!(Config::load(&path).unwrap().role, Role::Host);
        std::fs::write(
            &path,
            "# my notes\nrole = \"host\"\n[collectors.thermal]\nenabled = false\n",
        )
        .unwrap();
        Config::save_role(&path, Role::Both).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("# my notes") && text.contains("enabled = false"),
            "{text}"
        );
        assert_eq!(Config::load(&path).unwrap().role, Role::Both);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_file_is_defaults() {
        let cfg = Config::load(Path::new("/definitely/not/here.toml")).unwrap();
        assert_eq!(cfg.role, Role::Agent);
    }
}
