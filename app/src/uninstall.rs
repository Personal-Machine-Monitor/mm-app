//! Uninstall Machine Monitor → Uninstall Now, in the tray menu only: never in the dashboard,
//! which mm-core also serves to browsers and over remote access. It removes this app and its own
//! settings, never mm-core, its service, history or config.

use std::path::{Path, PathBuf};
use std::process::Command;

use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_notification::NotificationExt;

pub fn run(app: &AppHandle) {
    let _ = app.autolaunch().disable();
    match remove_app() {
        Ok(()) => {
            remove_own_data(app);
            app.exit(0);
        }
        Err(why) => {
            let _ = app
                .notification()
                .builder()
                .title("Machine Monitor wasn't uninstalled")
                .body(why)
                .show();
        }
    }
}

/// macOS: moves the app to the Trash, so it can be put back.
#[cfg(target_os = "macos")]
fn remove_app() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // …/Machine Monitor.app/Contents/MacOS/<exe>
    let bundle = exe
        .ancestors()
        .nth(3)
        .filter(|b| b.extension().is_some_and(|e| e == "app"))
        .ok_or("this copy isn't an installed app: delete it yourself")?;
    let ok = |c: &mut Command| c.status().is_ok_and(|s| s.success());
    // `trash` comes with macOS 15 and later; before that, Finder does it
    if ok(Command::new("/usr/bin/trash").arg(bundle))
        || ok(Command::new("osascript")
            .args(["-e", "on run argv"])
            .args([
                "-e",
                r#"tell application "Finder" to delete (POSIX file (item 1 of argv) as alias)"#,
            ])
            .args(["-e", "end run"])
            .arg(bundle))
    {
        Ok(())
    } else {
        Err(format!("Drag {} to the Trash.", bundle.display()))
    }
}

/// Linux: removes the package, through the system's own password prompt (pkexec).
#[cfg(target_os = "linux")]
fn remove_app() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // "machine-monitor: /usr/bin/machine-monitor"
    let pkg = Command::new("dpkg")
        .arg("-S")
        .arg(&exe)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| {
            Some(
                String::from_utf8(o.stdout)
                    .ok()?
                    .split(':')
                    .next()?
                    .trim()
                    .to_string(),
            )
        })
        .filter(|p| {
            !p.is_empty()
                && p.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"+-.".contains(&b))
        })
        .ok_or("It wasn't installed from a .deb: remove it with your package manager.")?;
    let removed = Command::new("pkexec")
        .args(["apt-get", "remove", "-y", &pkg])
        .status()
        .is_ok_and(|s| s.success());
    if removed {
        Ok(())
    } else {
        Err(format!("Run this in a terminal: sudo apt remove {pkg}"))
    }
}

/// Windows: hands over to the installer's own uninstaller (a per-user install: no admin rights).
#[cfg(windows)]
fn remove_app() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let uninstaller = exe.with_file_name("uninstall.exe");
    if !uninstaller.is_file() {
        return Err("Uninstall it from Settings → Apps → Installed apps.".into());
    }
    Command::new(uninstaller)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Uninstall it from Settings → Apps → Installed apps ({e})."))
}

/// The app's own folders: its settings, caches and the window's web data. Windows: the
/// uninstaller offers to, as the window's web data is in use until the app has quit.
fn remove_own_data(app: &AppHandle) {
    if cfg!(windows) {
        return;
    }
    let id = app.config().identifier.clone();
    let p = app.path();
    let mut dirs: Vec<PathBuf> = [
        p.app_config_dir(),
        p.app_data_dir(),
        p.app_local_data_dir(),
        p.app_cache_dir(),
        p.app_log_dir(),
    ]
    .into_iter()
    .flatten()
    .collect();
    if cfg!(target_os = "macos")
        && let Some(home) = std::env::var_os("HOME")
    {
        let lib = Path::new(&home).join("Library");
        dirs.extend(["WebKit", "HTTPStorages", "Caches"].map(|d| lib.join(d).join(&id)));
    }
    // only folders named for this app: never mm-core's (…/mm)
    for d in dirs.iter().filter(|d| d.to_string_lossy().contains(&id)) {
        let _ = std::fs::remove_dir_all(d);
    }
}
