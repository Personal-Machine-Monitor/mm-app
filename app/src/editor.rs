//! Edit config.toml in a window of its own (tray menu → Edit Config File…). Its page ships inside
//! the app (dist/editor.html) and never shows anything from other machines, so nothing from the
//! fleet can reach Save: the dashboard window, which does show other machines' names, events and
//! script output, can't call these commands (it's served by mm-core, and each command checks the
//! window too). Saving needs this machine's own permission, as editing the file by hand would:
//! it's yours on macOS; Linux and Windows ask for an administrator first. mm-core sees the new
//! file within seconds and restarts with it, or keeps its settings and says what's wrong.

use std::path::Path;

use serde::Serialize;
use tauri::{AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder};

use crate::{Local, mm_paths, read_as_group};

const LABEL: &str = "editor";
/// Far more than any real config; a page can't make the app write more.
const MAX: usize = 256 * 1024;

pub fn open(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let built = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("editor.html".into()))
        .title("config.toml · Machine Monitor")
        .inner_size(820.0, 680.0)
        .min_inner_size(520.0, 360.0)
        // the editor's own page only: no link in it can take the window anywhere else
        .on_navigation(own_page)
        .build();
    match built {
        Ok(w) => {
            let _ = w.set_focus();
        }
        Err(e) => eprintln!("can't open the config editor: {e}"),
    }
}

/// The app's bundled pages: tauri://localhost on macOS and Linux, http://tauri.localhost on
/// Windows.
fn own_page(url: &tauri::Url) -> bool {
    match url.scheme() {
        "tauri" => url.host_str() == Some("localhost"),
        "http" | "https" => url.host_str() == Some("tauri.localhost"),
        _ => false,
    }
}

/// Only the editor window, showing its own page, may use these commands.
fn editor_only(w: &WebviewWindow) -> Result<(), String> {
    match w.url() {
        Ok(url) if w.label() == LABEL && own_page(&url) => Ok(()),
        _ => Err("only the config editor can do this".into()),
    }
}

#[derive(Serialize)]
pub struct File {
    path: String,
    text: String,
    /// Saving asks for an administrator first (Linux, Windows).
    admin: bool,
}

#[tauri::command]
pub async fn config_load(window: WebviewWindow) -> Result<File, String> {
    editor_only(&window)?;
    let (path, _) = mm_paths();
    let text = tauri::async_runtime::spawn_blocking(move || read(&path))
        .await
        .map_err(|e| e.to_string())??;
    Ok(File {
        path: mm_paths().0.display().to_string(),
        text,
        admin: cfg!(any(target_os = "linux", windows)),
    })
}

/// The file as it is: read here if this login may, else from mm-core, which always can (on
/// Windows its folder is closed to everyone but administrators and mm-core itself).
fn read(path: &Path) -> Result<String, String> {
    match std::fs::read_to_string(path) {
        Ok(t) => return Ok(t),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(String::new()),
        Err(_) => {}
    }
    // Linux: readable by group mm, which this login may not have picked up yet
    if let Some(t) = read_as_group(path) {
        return Ok(t);
    }
    let fail = |why: &str| format!("can't read {}: {why}", path.display());
    let local = Local::find().map_err(|_| fail("mm-core isn't answering"))?;
    let (status, body) = local
        .call("GET", "/api/v1/self/config", None)
        .map_err(|_| fail("mm-core isn't answering"))?;
    match status {
        200 => {}
        404 => return Err(fail("update mm-core, which can then read it for the app")),
        s => return Err(fail(&format!("mm-core answered {s}"))),
    }
    let v: serde_json::Value = serde_json::from_slice(&body).map_err(|e| fail(&e.to_string()))?;
    v["text"]
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| fail("mm-core sent no text"))
}

/// What's wrong with the text as TOML, or nothing. mm-core checks the rest (names, values) when
/// it reads the saved file; `config_status` tells.
#[tauri::command]
pub fn config_check(window: WebviewWindow, text: String) -> Result<Option<String>, String> {
    editor_only(&window)?;
    Ok(problem(&text))
}

fn problem(text: &str) -> Option<String> {
    if text.len() > MAX {
        return Some(format!("that's more than {} KB", MAX / 1024));
    }
    text.parse::<toml::Table>().err().map(|e| e.to_string())
}

#[tauri::command]
pub async fn config_save(window: WebviewWindow, text: String) -> Result<(), String> {
    editor_only(&window)?;
    if let Some(p) = problem(&text) {
        return Err(p);
    }
    let (path, _) = mm_paths();
    tauri::async_runtime::spawn_blocking(move || {
        write(&path, &text)?;
        // the file as it now is: a cancelled password prompt, or a failed copy, leaves the old one
        match read(&path) {
            Ok(now) if now == text => Ok(()),
            _ => Err("not saved: the file is as it was".to_string()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// macOS: the file is yours. Written beside it, then moved into place, so mm-core never sees
/// half of it.
#[cfg(target_os = "macos")]
fn write(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension("toml.new");
    std::fs::write(&tmp, text).map_err(|e| format!("can't save: {e}"))?;
    if let Ok(meta) = std::fs::metadata(path) {
        let _ = std::fs::set_permissions(&tmp, meta.permissions());
    }
    std::fs::rename(&tmp, path).map_err(|e| format!("can't save: {e}"))
}

/// Linux: the file belongs to mm-core's account (so it can save settings changes into it).
/// pkexec asks for an administrator's password, then `tee` writes the text into the file, which
/// keeps its owner and permissions. The path is fixed; the text goes in on stdin.
#[cfg(target_os = "linux")]
fn write(path: &Path, text: &str) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("pkexec")
        .arg("tee")
        .arg(path)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("can't ask for an administrator (pkexec): {e}"))?;
    let sent = child
        .stdin
        .take()
        .map(|mut s| s.write_all(text.as_bytes()))
        .transpose();
    let status = child.wait().map_err(|e| e.to_string())?;
    match (status.success(), sent) {
        (true, Ok(_)) => Ok(()),
        // 126: the password prompt was cancelled or refused
        _ => Err("not saved: no administrator approved it".into()),
    }
}

/// Windows: the file is in ProgramData, which only administrators can change. The text goes to a
/// file in your temp folder; Windows asks (UAC) before an elevated PowerShell copies its bytes
/// into config.toml, which keeps the file's permissions. The script is passed encoded, so no path
/// can break out of its quotes.
#[cfg(windows)]
fn write(path: &Path, text: &str) -> Result<(), String> {
    use std::os::windows::process::CommandExt;
    let tmp = std::env::temp_dir().join(format!("mm-config-{}.toml", std::process::id()));
    std::fs::write(&tmp, text).map_err(|e| format!("can't save: {e}"))?;
    let q = |p: &Path| p.display().to_string().replace('\'', "''");
    let copy = format!(
        "[IO.File]::WriteAllBytes('{}', [IO.File]::ReadAllBytes('{}'))",
        q(path),
        q(&tmp)
    );
    let ask = format!(
        "Start-Process powershell.exe -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList \
         '-NoProfile','-NonInteractive','-EncodedCommand','{}'",
        encoded(&copy)
    );
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let status = std::process::Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-EncodedCommand",
            &encoded(&ask),
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .status();
    let _ = std::fs::remove_file(&tmp);
    match status {
        Ok(s) if s.success() => Ok(()),
        _ => Err("not saved: no administrator approved it".into()),
    }
}

/// PowerShell's -EncodedCommand: base64 of UTF-16LE.
#[cfg(any(windows, test))]
fn encoded(script: &str) -> String {
    const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | (*b as u32) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                B64[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

/// After a save: what mm-core says about the file, once it's had time to read it. `Ok(None)`: it's
/// running with it.
#[tauri::command]
pub async fn config_status(window: WebviewWindow) -> Result<Option<String>, String> {
    editor_only(&window)?;
    tauri::async_runtime::spawn_blocking(|| {
        let local = Local::find().map_err(|_| "mm-core isn't answering".to_string())?;
        let (status, body) = local
            .call("GET", "/api/v1/self", None)
            .map_err(|_| "mm-core isn't answering".to_string())?;
        if status != 200 {
            return Err(format!("mm-core answered {status}"));
        }
        let me: serde_json::Value = serde_json::from_slice(&body).map_err(|e| e.to_string())?;
        Ok(me["config_problem"].as_str().map(str::to_string))
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_apps_own_pages() {
        for ok in [
            "tauri://localhost/editor.html",
            "http://tauri.localhost/editor.html",
        ] {
            assert!(own_page(&ok.parse().unwrap()), "{ok}");
        }
        for bad in [
            "http://127.0.0.1:47471/",
            "https://example.com/",
            "tauri://evil/",
            "http://tauri.localhost.example.com/",
            "file:///etc/passwd",
        ] {
            assert!(!own_page(&bad.parse().unwrap()), "{bad}");
        }
    }

    #[test]
    fn checks_before_saving() {
        assert_eq!(problem("role = \"agent\"\n[[exec]]\nname = \"x\"\n"), None);
        assert!(problem("role = agent").is_some());
        assert!(problem(&"#".repeat(MAX + 1)).is_some());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_saves_in_one_step_keeping_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mm-editor-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        write(&path, "role = \"agent\"\n").unwrap();
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "role = \"agent\"\n"
        );
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        assert!(!path.with_extension("toml.new").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn powershell_encoding() {
        // [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes('ab'))
        assert_eq!(encoded("ab"), "YQBiAA==");
        assert_eq!(encoded("a"), "YQA=");
        assert_eq!(encoded("abc"), "YQBiAGMA");
    }
}
