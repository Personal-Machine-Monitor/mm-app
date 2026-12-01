//! The desktop app (ADR 0011): a menu bar (tray) icon with the fleet at a glance, and a window
//! showing the dashboard served by this machine's mm-core. Like the CLI, it only uses mm-core's
//! local API, with the token from mm-core's data folder; it collects nothing itself.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tauri::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::webview::DownloadEvent;
use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder, Wry};
use tauri_plugin_autostart::{MacosLauncher, ManagerExt};
use tauri_plugin_notification::NotificationExt;

mod editor;
mod sign;
mod uninstall;

/// mm-core serves the dashboard to this User-Agent even with the browser dashboard off
/// (core/src/api/mod.rs APP_AGENT).
const USER_AGENT: &str = concat!("MachineMonitorApp/", env!("CARGO_PKG_VERSION"));
// values change every 30 s when nobody is watching (collectors' idle rate), so 15 s is fresh enough
const POLL: Duration = Duration::from_secs(15);
const DEFAULT_API_PORT: u16 = 47471;
/// Needs-a-look rows at the top of the menu; past this, "+N more…" opens the Fleet screen, so the
/// menu stays short however big the fleet is.
const LOOK_MAX: usize = 8;

// Where mm-core keeps its config and token: core/src/config.rs `default_paths`.
#[cfg(target_os = "macos")]
fn mm_paths() -> (PathBuf, PathBuf) {
    let dir = PathBuf::from(std::env::var_os("HOME").unwrap_or_default())
        .join("Library/Application Support/mm");
    (dir.join("config.toml"), dir.join("api.token"))
}
#[cfg(target_os = "linux")]
fn mm_paths() -> (PathBuf, PathBuf) {
    ("/etc/mm/config.toml".into(), "/var/lib/mm/api.token".into())
}
#[cfg(windows)]
fn mm_paths() -> (PathBuf, PathBuf) {
    let dir =
        PathBuf::from(std::env::var_os("ProgramData").unwrap_or_else(|| r"C:\ProgramData".into()))
            .join("mm");
    (dir.join("config.toml"), dir.join("api.token"))
}

/// Linux: you're in group mm but this login started before you joined (a lingering RDP session
/// keeps it going through log-outs). `sg` checks the group file, not this session, so no new
/// login is needed. ponytail: runs `sg` on every poll while this lasts; cheap enough.
#[cfg(target_os = "linux")]
fn read_as_group(path: &std::path::Path) -> Option<String> {
    let out = std::process::Command::new("sg")
        .args(["mm", "-c"])
        .arg(format!("cat '{}'", path.display()))
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    let token = String::from_utf8(out.stdout).ok()?;
    (out.status.success() && !token.trim().is_empty()).then_some(token)
}
#[cfg(not(target_os = "linux"))]
fn read_as_group(_: &std::path::Path) -> Option<String> {
    None
}

struct Local {
    agent: ureq::Agent,
    base: String,
    /// Never sent: requests are signed with it, and replies checked (ADR 0017).
    token: String,
}

impl Local {
    /// Read fresh each time: mm-core may have been installed, or its port changed, since.
    /// `Err` says why there's nothing to show.
    fn find() -> Result<Self, Fleet> {
        let (config, token) = mm_paths();
        let port = std::fs::read_to_string(config)
            .ok()
            .and_then(|t| t.parse::<toml::Table>().ok())
            .and_then(|t| t.get("api_port")?.as_integer())
            .and_then(|p| u16::try_from(p).ok())
            .unwrap_or(DEFAULT_API_PORT);
        let token = match std::fs::read_to_string(&token) {
            Ok(t) => t,
            // Linux: the token is readable by group mm, which `install` adds you to
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                read_as_group(&token).ok_or(Fleet::NoAccess)?
            }
            Err(_) => return Err(Fleet::Down),
        };
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(3)))
            .build()
            .into();
        Ok(Self {
            agent,
            base: format!("http://127.0.0.1:{port}"),
            token: token.trim().to_string(),
        })
    }

    /// A signed request; the status and body only if mm-core signed the reply. Otherwise why
    /// not: nothing answered (`Down`), or something answered without mm-core's signature (another
    /// program on the port, which learns nothing from the request, or an mm-core too old to sign).
    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> Result<(u16, Vec<u8>), Fleet> {
        let url = format!("{}{path}", self.base);
        let bytes = body
            .map(|b| serde_json::to_vec(&b))
            .transpose()
            .map_err(|_| Fleet::Down)?;
        let (auth, mac) =
            sign::authorization(&self.token, method, path, bytes.as_deref().unwrap_or(&[]));
        let mut r = match bytes {
            Some(b) => self
                .agent
                .post(&url)
                .header("Authorization", &auth)
                .header("Content-Type", "application/json")
                .send(&b[..]),
            None => self.agent.get(&url).header("Authorization", &auth).call(),
        }
        .map_err(|_| Fleet::Down)?;
        let status = r.status().as_u16();
        let raw = r.body_mut().read_to_vec().map_err(|_| Fleet::Down)?;
        let proof = r.headers().get(sign::PROOF).and_then(|v| v.to_str().ok());
        match proof {
            Some(p) if sign::proof_ok(&self.token, &mac, status, &raw, p) => Ok((status, raw)),
            _ => Err(Fleet::Unreachable(format!(
                "something other than mm-core {} answers on {} (update mm-core)",
                env!("CARGO_PKG_VERSION"),
                self.base.trim_start_matches("http://")
            ))),
        }
    }

    /// A one-time login link for the window, opening on `to` (a dashboard route like `/`).
    fn login_url(&self, to: &str) -> Option<String> {
        #[derive(Deserialize)]
        struct Link {
            code: String,
        }
        let (status, raw) = self
            .call(
                "POST",
                "/api/v1/session/link",
                Some(serde_json::json!({ "app": true })),
            )
            .ok()?;
        let link: Link = serde_json::from_slice(&raw)
            .ok()
            .filter(|_| status == 200)?;
        // checked reply, but still only hex goes into a URL
        link.code
            .chars()
            .all(|c| c.is_ascii_hexdigit())
            .then(|| format!("{}/#login={}&to={to}", self.base, link.code))
    }

    fn fleet(&self) -> Fleet {
        match self.call("GET", "/api/v1/machines", None) {
            Ok((200, raw)) => serde_json::from_slice(&raw)
                .map(Fleet::Machines)
                .unwrap_or(Fleet::Down),
            Ok((404, _)) => Fleet::NoHost,
            // an agent whose host doesn't answer: "can't reach web1" (ADR 0015)
            Ok((503, raw)) => Fleet::Unreachable(
                serde_json::from_slice::<serde_json::Value>(&raw)
                    .ok()
                    .and_then(|v| Some(v["error"].as_str()?.to_string()))
                    .unwrap_or_else(|| "can't reach a host".into()),
            ),
            Ok(_) => Fleet::Down,
            Err(why) => why,
        }
    }

    /// The host's alerts going on now; none if there's no host or it can't be asked.
    fn alerts(&self) -> Vec<Firing> {
        #[derive(Deserialize)]
        struct Alerts {
            firing: Vec<Firing>,
            /// red values (no rule); a host from before red alerts sends none
            #[serde(default)]
            red: Vec<Firing>,
        }
        match self.call("GET", "/api/v1/alerts", None) {
            Ok((200, raw)) => serde_json::from_slice::<Alerts>(&raw)
                .map(|a| a.firing.into_iter().chain(a.red).collect())
                .unwrap_or_default(),
            _ => vec![],
        }
    }
}

/// An alert going on now (core/src/alerts.rs `Firing`, or `Red`, which has no rule).
#[derive(Deserialize)]
struct Firing {
    #[serde(default)]
    rule: Option<usize>,
    machine: String,
    name: String,
    title: String,
    severity: String,
    since_ms: i64,
}

impl Firing {
    /// The same alert from one poll to the next.
    fn key(&self) -> String {
        format!(
            "{:?}/{}/{}/{}",
            self.rule, self.machine, self.title, self.since_ms
        )
    }
}

/// Notifies each alert once, the first time it's seen firing. Those already firing when the app
/// starts aren't notified: the ⚠ count beside the icon and the Fleet screen show them.
fn notify(
    app: &AppHandle,
    seen: &mut Option<std::collections::HashSet<String>>,
    firing: &[Firing],
) {
    let now: std::collections::HashSet<String> = firing.iter().map(Firing::key).collect();
    // paused: alerts that start meanwhile count as seen, so they don't all pop up on resume
    let paused = app.state::<Paused>().left().is_some();
    if let Some(before) = seen.as_ref().filter(|_| !paused) {
        for f in firing.iter().filter(|f| !before.contains(&f.key())) {
            let severity = capitalised(&f.severity);
            let _ = app
                .notification()
                .builder()
                .title(format!("{severity}: {}", f.name))
                .body(&f.title)
                .show();
        }
    }
    *seen = Some(now);
}

#[derive(Deserialize)]
struct Machine {
    id: String,
    name: String,
    online: bool,
    this_node: bool,
    headline: Headline,
    /// an older host sends none: no needs-a-look rows but offline ones
    #[serde(default)]
    attention: Attention,
}

/// Its values at amber or red (core/src/hub/headline.rs).
#[derive(Deserialize, Default)]
struct Attention {
    #[serde(default)]
    level: String,
    #[serde(default)]
    worst: Option<String>,
}

impl Machine {
    /// Where it goes among the needs-a-look rows (red, amber, offline), or `None` if it's fine.
    fn rank(&self) -> Option<u8> {
        match (self.online, self.attention.level.as_str()) {
            (false, _) => Some(2),
            (true, "bad") => Some(0),
            (true, "warn") => Some(1),
            _ => None,
        }
    }

    fn label(&self) -> String {
        let me = if self.this_node { THIS } else { "" };
        format!("{}{me}", self.name)
    }
}

/// Notifications paused until then (Pause Notifications in the menu). ponytail: in memory only,
/// so quitting the app ends a pause; a file in the app's folder if that's wanted.
#[derive(Default)]
struct Paused(Mutex<Option<Instant>>);

impl Paused {
    /// Time left, if paused.
    fn left(&self) -> Option<Duration> {
        let until = (*self.0.lock().unwrap())?;
        until.checked_duration_since(Instant::now())
    }

    fn label(&self) -> String {
        match self.left() {
            None => "Pause Notifications".into(),
            Some(d) => {
                let min = d.as_secs().div_ceil(60);
                let left = if min >= 60 {
                    format!("{} h {:02} min", min / 60, min % 60)
                } else {
                    format!("{min} min")
                };
                format!("Notifications Paused · {left} left")
            }
        }
    }
}

#[derive(Deserialize)]
struct Headline {
    cpu_pct: Option<f64>,
    mem_pct: Option<f64>,
}

enum Fleet {
    Down,
    NoAccess,
    NoHost,
    Unreachable(String),
    Machines(Vec<Machine>),
}

#[cfg(target_os = "macos")]
const THIS: &str = " (this Mac)";
#[cfg(not(target_os = "macos"))]
const THIS: &str = " (this machine)";

impl Fleet {
    /// The text beside the icon, with how many alerts are firing.
    fn title(&self, alerts: usize) -> String {
        let warn = if alerts > 0 {
            format!(" ⚠{alerts}")
        } else {
            String::new()
        };
        match self {
            Fleet::Machines(ms) => {
                format!(
                    "{}/{}{warn}",
                    ms.iter().filter(|m| m.online).count(),
                    ms.len()
                )
            }
            _ => warn.trim_start().to_string(),
        }
    }

    fn status(&self) -> String {
        match self {
            Fleet::Down => "mm-core isn't running on this machine".into(),
            Fleet::NoAccess => "Not in group mm: run sudo usermod -aG mm $USER".into(),
            Fleet::NoHost => "Not paired with a host yet".into(),
            Fleet::Unreachable(why) => capitalised(why),
            Fleet::Machines(ms) => {
                let (n, look) = (ms.len(), ms.iter().filter(|m| m.rank().is_some()).count());
                let machines = if n == 1 { "machine" } else { "machines" };
                match look {
                    0 if n == 1 => "1 machine · OK".into(),
                    0 => format!("All {n} machines OK"),
                    1 => format!("{n} {machines} · 1 needs a look"),
                    k => format!("{n} {machines} · {k} need a look"),
                }
            }
        }
    }

    /// The machines that need a look, worst first: (machine ID, menu text).
    fn look(&self) -> Vec<(String, String)> {
        let Fleet::Machines(ms) = self else {
            return vec![];
        };
        let mut ms: Vec<_> = ms.iter().filter_map(|m| Some((m.rank()?, m))).collect();
        ms.sort_by_key(|(rank, m)| (*rank, m.name.to_lowercase()));
        ms.into_iter()
            .map(|(rank, m)| {
                let text = match rank {
                    2 => format!("○ {}   offline", m.label()),
                    _ => {
                        let dot = if rank == 0 { "🔴" } else { "🟠" };
                        let what = m.attention.worst.as_deref().unwrap_or("needs a look");
                        format!("{dot} {}   {what}", m.label())
                    }
                };
                (m.id.clone(), text)
            })
            .collect()
    }

    /// (machine ID, menu text), sorted by name.
    fn rows(&self) -> Vec<(String, String)> {
        let Fleet::Machines(ms) = self else {
            return vec![];
        };
        let mut ms: Vec<_> = ms.iter().collect();
        ms.sort_by_key(|m| m.name.to_lowercase());
        ms.into_iter()
            .map(|m| {
                let pct = |v: Option<f64>| v.map_or("–".into(), |v| format!("{v:.0}%"));
                let text = if m.online {
                    format!(
                        "● {}   CPU {}  ·  Mem {}",
                        m.label(),
                        pct(m.headline.cpu_pct),
                        pct(m.headline.mem_pct)
                    )
                } else {
                    format!("○ {}   offline", m.label())
                };
                (m.id.clone(), text)
            })
            .collect()
    }
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

/// The menu items that change. Refreshes change them in place, even rows coming and going:
/// replacing the whole menu would close it under the pointer if it's open.
struct Items {
    look_ids: String,
    menu: Menu<Wry>,
    status: MenuItem<Wry>,
    look: Vec<MenuItem<Wry>>,
    more: Option<MenuItem<Wry>>,
    all: Submenu<Wry>,
    /// (machine ID, row), in the order shown
    machines: Vec<(String, MenuItem<Wry>)>,
    pause: Submenu<Wry>,
    resume: MenuItem<Wry>,
}

/// Which needs-a-look rows the menu has; a change means swapping them.
fn look_ids(look: &[(String, String)]) -> String {
    let ids: Vec<_> = look.iter().take(LOOK_MAX).map(|r| r.0.as_str()).collect();
    format!("{}|{}", ids.join(","), look.len() > LOOK_MAX)
}

fn item(app: &AppHandle, id: &str, text: &str, enabled: bool) -> tauri::Result<MenuItem<Wry>> {
    MenuItem::with_id(app, id, text, enabled, None::<&str>)
}

/// `want` is `have` with rows added, in the same order, so inserting them is enough.
fn only_added(have: &[&str], want: &[&str]) -> bool {
    let mut want = want.iter();
    have.iter().all(|h| want.any(|w| w == h))
}

fn more_text(look: usize) -> String {
    format!("+{} more…", look.saturating_sub(LOOK_MAX))
}

impl Items {
    /// Swaps the machine rows (needs a look, and the All Machines submenu) for `look` and `rows`.
    fn set_rows(
        &mut self,
        app: &AppHandle,
        look: &[(String, String)],
        rows: &[(String, String)],
    ) -> tauri::Result<()> {
        if self.look_ids != look_ids(look) {
            for row in self.look.drain(..).chain(self.more.take()) {
                self.menu.remove(&row)?;
            }
            // just below the status line
            for (i, (id, text)) in look.iter().take(LOOK_MAX).enumerate() {
                let row = item(app, &format!("l:{id}"), text, true)?;
                self.menu.insert(&row, 1 + i)?;
                self.look.push(row);
            }
            if look.len() > LOOK_MAX {
                let row = item(app, "more", &more_text(look.len()), true)?;
                self.menu.insert(&row, 1 + LOOK_MAX)?;
                self.more = Some(row);
            }
            self.look_ids = look_ids(look);
        }
        // All Machines. Machines only added: their rows are inserted, which leaves an open menu
        // open. Anything else (one gone, or moved by a rename): every row is taken out first, then
        // put back in order. Never insert-then-remove: muda's Submenu::remove takes out every row
        // with that ID, so a moved machine's new row would go too, and the next insert past the
        // menu's end aborts the app. ponytail: removing closes an open menu on macOS (muda 0.20's
        // Submenu::remove drops a copy of the submenu's handle, which cancels tracking); only when
        // the fleet changes like that, so left until muda fixes it.
        let have: Vec<&str> = self.machines.iter().map(|(id, _)| id.as_str()).collect();
        let want: Vec<&str> = rows.iter().map(|(id, _)| id.as_str()).collect();
        if !only_added(&have, &want) {
            for (_, row) in self.machines.drain(..) {
                self.all.remove(&row)?;
            }
        }
        for (i, (id, text)) in rows.iter().enumerate() {
            if self.machines.get(i).is_some_and(|(have, _)| have == id) {
                continue;
            }
            let row = item(app, &format!("m:{id}"), text, true)?;
            self.all.insert(&row, i)?;
            self.machines.insert(i, (id.clone(), row));
        }
        self.all.set_enabled(!rows.is_empty())?;
        Ok(())
    }

    /// Rewrites the text of every row that's there.
    fn set_text(&self, fleet: &Fleet, look: &[(String, String)], rows: &[(String, String)]) {
        let _ = self.status.set_text(fleet.status());
        for (item, (_, text)) in self.look.iter().zip(look) {
            let _ = item.set_text(text);
        }
        if let Some(more) = &self.more {
            let _ = more.set_text(more_text(look.len()));
        }
        let _ = self.all.set_text(format!("All Machines ({})", rows.len()));
        for ((_, item), (_, text)) in self.machines.iter().zip(rows) {
            let _ = item.set_text(text);
        }
    }
}

fn build_menu(app: &AppHandle, fleet: &Fleet) -> tauri::Result<(Menu<Wry>, Items)> {
    let menu = Menu::new(app)?;
    let status = item(app, "status", &fleet.status(), false)?;
    menu.append(&status)?;
    // the machines that need a look go here (set_rows), then all of them in a submenu
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    let all = Submenu::with_id(app, "all", "All Machines", false)?;
    menu.append(&all)?;
    menu.append(&item(app, "open", "Open Machine Monitor", true)?)?;
    menu.append(&item(app, "events", "Events", true)?)?;
    menu.append(&item(app, "settings", "Settings", true)?)?;
    menu.append(&item(app, "edit-config", "Edit Config File…", true)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    let paused = app.state::<Paused>();
    let pause = Submenu::with_id(app, "pause", paused.label(), true)?;
    pause.append(&item(app, "pause:1", "For 1 Hour", true)?)?;
    pause.append(&item(app, "pause:8", "For 8 Hours", true)?)?;
    pause.append(&item(app, "pause:24", "For 24 Hours", true)?)?;
    pause.append(&PredefinedMenuItem::separator(app)?)?;
    let resume = item(
        app,
        "resume",
        "Resume Notifications",
        paused.left().is_some(),
    )?;
    pause.append(&resume)?;
    menu.append(&pause)?;
    let at_login = app.autolaunch().is_enabled().unwrap_or(false);
    menu.append(&CheckMenuItem::with_id(
        app,
        "autostart",
        "Start at Login",
        true,
        at_login,
        None::<&str>,
    )?)?;
    // a submenu, so uninstalling takes a second, deliberate click
    let uninstall = Submenu::with_id(app, "uninstall-menu", "Uninstall Machine Monitor", true)?;
    uninstall.append(&item(
        app,
        "uninstall-note",
        "Removes this app only: mm-core keeps running",
        false,
    )?)?;
    uninstall.append(&item(app, "uninstall", "Uninstall Now", true)?)?;
    menu.append(&uninstall)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&item(app, "quit", "Quit Machine Monitor", true)?)?;
    let mut items = Items {
        look_ids: String::new(),
        menu: menu.clone(),
        status,
        look: vec![],
        more: None,
        all,
        machines: vec![],
        pause,
        resume,
    };
    let (look, rows) = (fleet.look(), fleet.rows());
    items.set_rows(app, &look, &rows)?;
    items.set_text(fleet, &look, &rows);
    Ok((menu, items))
}

fn refresh(app: &AppHandle, fleet: Fleet, alerts: usize) {
    let Some(tray) = app.tray_by_id("main") else {
        return;
    };
    let _ = tray.set_title(Some(fleet.title(alerts)));
    let items = app.state::<Mutex<Option<Items>>>();
    let mut items = items.lock().unwrap();
    let (look, rows) = (fleet.look(), fleet.rows());
    // set up with the tray; never replaced after that
    let Some(it) = items.as_mut() else {
        return;
    };
    let _ = it.set_rows(app, &look, &rows);
    it.set_text(&fleet, &look, &rows);
    show_pause(app, it);
}

/// The pause submenu's title (time left) and whether Resume can be clicked.
fn show_pause(app: &AppHandle, it: &Items) {
    let paused = app.state::<Paused>();
    let _ = it.pause.set_text(paused.label());
    let _ = it.resume.set_enabled(paused.left().is_some());
}

/// Shows the dashboard window on `to`, logging it in afresh (mm-core may have restarted since).
/// The dashboard's Save buttons (a script or config file it made itself, a `blob:` URL) save to
/// Downloads, under a plain file name and never over an existing file. Nothing else downloads.
fn save_to(url: &tauri::Url, destination: &mut PathBuf, downloads: Option<PathBuf>) -> bool {
    let name = destination
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(plain_name);
    let (Some(dir), Some(name), "blob") = (downloads, name, url.scheme()) else {
        return false;
    };
    let path = std::path::Path::new(&name);
    let (stem, ext) = (
        path.file_stem().and_then(|s| s.to_str()).unwrap_or(&name),
        path.extension().and_then(|e| e.to_str()),
    );
    let Some(free) = (0..100)
        .map(|n| match (n, ext) {
            (0, _) => name.clone(),
            (n, Some(ext)) => format!("{stem} ({n}).{ext}"),
            (n, None) => format!("{stem} ({n})"),
        })
        .map(|n| dir.join(n))
        .find(|p| !p.exists())
    else {
        return false;
    };
    *destination = free;
    true
}

/// Letters, digits, `.` `-` `_` only, not starting with a dot: no folders, no hidden files.
fn plain_name(name: &str) -> Option<String> {
    let ok = !name.is_empty()
        && name.len() <= 100
        && !name.starts_with('.')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b));
    ok.then(|| name.to_string())
}

fn show(app: &AppHandle, to: &str) {
    let Some(url) = Local::find().ok().and_then(|l| l.login_url(to)) else {
        eprintln!("can't reach mm-core's local API");
        return;
    };
    let Ok(url) = url.parse() else { return };
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.navigate(url);
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, "main", WebviewUrl::External(url))
        .title("Machine Monitor")
        .inner_size(1200.0, 820.0)
        .min_inner_size(640.0, 480.0)
        .user_agent(USER_AGENT)
        .on_download(|w, event| match event {
            DownloadEvent::Requested { url, destination } => {
                save_to(&url, destination, w.path().download_dir().ok())
            }
            DownloadEvent::Finished { .. } => true,
            _ => false,
        })
        .build();
    match built {
        Ok(w) => {
            let _ = w.set_focus();
        }
        Err(e) => eprintln!("can't open the window: {e}"),
    }
}

fn on_menu(app: &AppHandle, id: &str) {
    match id {
        "open" | "more" => show(app, "/"),
        "events" => show(app, "/events"),
        "settings" => show(app, "/settings"),
        "edit-config" => editor::open(app),
        "quit" => app.exit(0),
        "resume" | "pause:1" | "pause:8" | "pause:24" => {
            let hours = id
                .strip_prefix("pause:")
                .and_then(|h| h.parse::<u64>().ok());
            *app.state::<Paused>().0.lock().unwrap() =
                hours.map(|h| Instant::now() + Duration::from_secs(h * 3600));
            if let Some(it) = app.state::<Mutex<Option<Items>>>().lock().unwrap().as_ref() {
                show_pause(app, it);
            }
        }
        "uninstall" => uninstall::run(app),
        "autostart" => {
            let auto = app.autolaunch();
            let _ = if auto.is_enabled().unwrap_or(false) {
                auto.disable()
            } else {
                auto.enable()
            };
        }
        // IDs are 64 hex digits (they come from mm-core), so they're safe in the URL
        m => {
            if let Some(machine) = m
                .strip_prefix("m:")
                .or_else(|| m.strip_prefix("l:"))
                .filter(|id| id.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                show(app, &format!("/machine/{machine}"));
            }
        }
    }
}

/// The tray icon: a template on macOS (the menu bar tints it), the coloured app icon elsewhere,
/// where a black template would vanish on a dark taskbar.
#[cfg(target_os = "macos")]
const TRAY_ICON: &[u8] = include_bytes!("../icons/tray.png");
#[cfg(not(target_os = "macos"))]
const TRAY_ICON: &[u8] = include_bytes!("../icons/32x32.png");

fn main() {
    // No screen, no app (ADR 0015): on a server, mm-core alone is the install
    #[cfg(target_os = "linux")]
    if std::env::var_os("DISPLAY").is_none() && std::env::var_os("WAYLAND_DISPLAY").is_none() {
        eprintln!(
            "Machine Monitor needs a desktop. On a machine without one, use mm-core: \
             `mm-core machines`, or remote access (`mm-core set-password`)."
        );
        std::process::exit(1);
    }
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_autostart::init(
            MacosLauncher::LaunchAgent,
            None,
        ))
        .invoke_handler(tauri::generate_handler![
            editor::config_load,
            editor::config_check,
            editor::config_save,
            editor::config_status
        ])
        .manage(Mutex::new(None::<Items>))
        .manage(Paused::default())
        .setup(|app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let handle = app.handle();
            let (menu, items) = build_menu(handle, &Fleet::Down)?;
            *app.state::<Mutex<Option<Items>>>().lock().unwrap() = Some(items);
            TrayIconBuilder::with_id("main")
                .icon(tauri::image::Image::from_bytes(TRAY_ICON)?)
                .icon_as_template(cfg!(target_os = "macos"))
                .tooltip("Machine Monitor")
                .menu(&menu)
                .show_menu_on_left_click(true)
                .on_menu_event(|app, e| on_menu(app, e.id().as_ref()))
                .build(app)?;
            let handle = handle.clone();
            std::thread::spawn(move || {
                let mut seen = None; // alerts already notified
                loop {
                    let (fleet, firing) = match Local::find() {
                        Ok(l) => (l.fleet(), l.alerts()),
                        Err(why) => (why, vec![]),
                    };
                    notify(&handle, &mut seen, &firing);
                    let (h, n) = (handle.clone(), firing.len());
                    let _ = handle.run_on_main_thread(move || refresh(&h, fleet, n));
                    std::thread::sleep(POLL);
                }
            });
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("can't start the app");
    // closing the window leaves the menu bar icon running; Quit (exit code 0) really quits
    app.run(|_, e| {
        if let RunEvent::ExitRequested {
            code: None, api, ..
        } = e
        {
            api.prevent_exit();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_only_inserted_when_nothing_moved_or_left() {
        assert!(only_added(&[], &["a"]));
        assert!(only_added(&["a", "c"], &["a", "b", "c", "d"]));
        assert!(only_added(&["a", "b"], &["a", "b"]));
        // a rename that moves a machine up, and one that's gone
        assert!(!only_added(&["a", "b", "c"], &["c", "a", "b"]));
        assert!(!only_added(&["a", "b"], &["a"]));
    }

    #[test]
    fn downloads_only_plain_names_from_the_page() {
        let dir = std::env::temp_dir().join(format!("mm-dl-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let blob: tauri::Url = "blob:http://127.0.0.1:47471/x".parse().unwrap();
        let mut dest = PathBuf::from("ping.sh");
        assert!(save_to(&blob, &mut dest, Some(dir.clone())));
        assert_eq!(dest, dir.join("ping.sh"));
        std::fs::write(&dest, "").unwrap();
        let mut dest = PathBuf::from("ping.sh");
        assert!(save_to(&blob, &mut dest, Some(dir.clone())));
        assert_eq!(dest, dir.join("ping (1).sh"));
        // a folder in the name is dropped: it still lands in Downloads
        let mut dest = PathBuf::from("../../x.sh");
        assert!(save_to(&blob, &mut dest, Some(dir.clone())));
        assert_eq!(dest, dir.join("x.sh"));
        for bad in [".bashrc", "", "x;y.sh", ".."] {
            assert!(
                !save_to(&blob, &mut PathBuf::from(bad), Some(dir.clone())),
                "{bad}"
            );
        }
        let web: tauri::Url = "https://example.com/x.sh".parse().unwrap();
        assert!(!save_to(
            &web,
            &mut PathBuf::from("x.sh"),
            Some(dir.clone())
        ));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
