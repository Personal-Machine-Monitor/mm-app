//! systemd (system service) and launchd (per-user LaunchAgent) via service-manager.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use service_manager::{
    RestartPolicy, ServiceInstallCtx, ServiceLabel, ServiceManager, ServiceStartCtx, ServiceStatus,
    ServiceStatusCtx, ServiceStopCtx, ServiceUninstallCtx,
};
use tokio_util::sync::CancellationToken;

use crate::app::name::{NAME, SERVICE_APP, SERVICE_QUALIFIER, SHORT};
use crate::config::Paths;

/// launchd label `io.github.atchett.mm-core`; systemd unit `mm-core.service`.
fn label() -> ServiceLabel {
    ServiceLabel {
        qualifier: Some(SERVICE_QUALIFIER.into()),
        organization: None,
        application: SERVICE_APP.into(),
    }
}

fn manager() -> Result<Box<dyn ServiceManager>> {
    #[allow(unused_mut)]
    let mut m = <dyn ServiceManager>::native().context("no supported service manager found")?;
    #[cfg(target_os = "macos")]
    m.set_level(service_manager::ServiceLevel::User)?; // LaunchAgent (docs/architecture.md §10)
    Ok(m)
}

/// Where `install` puts the binary: on PATH on Linux; per user on macOS (LaunchAgent).
fn installed_exe() -> PathBuf {
    if cfg!(target_os = "macos") {
        PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/bin/mm-core")
    } else {
        PathBuf::from("/usr/local/bin/mm-core")
    }
}

pub fn install() -> Result<()> {
    #[cfg(target_os = "linux")]
    ensure_user()?;
    let exe = super::copy_self(&installed_exe())?;
    register(&exe)?;
    println!("Installed {} and started the service.", exe.display());
    path_hint(&exe);
    Ok(())
}

/// Replaces the installed binary with this one and restarts the service. Re-registering also
/// brings the service definition up to date (on Linux: DynamicUser → the `mm` user, ADR 0013).
pub fn update() -> Result<()> {
    let dest = installed_exe();
    anyhow::ensure!(
        !super::same_file(&std::env::current_exe()?, &dest),
        "run update from the new mm-core binary, not the installed one ({})",
        dest.display()
    );
    #[cfg(target_os = "linux")]
    ensure_user()?;
    let exe = super::copy_self(&dest)?; // an atomic rename: fine while the old one still runs
    let m = manager()?;
    let _ = m.stop(ServiceStopCtx { label: label() });
    let _ = m.uninstall(ServiceUninstallCtx { label: label() });
    register(&exe)?;
    println!("Updated {} and restarted the service.", exe.display());
    Ok(())
}

fn register(exe: &Path) -> Result<()> {
    let m = manager()?;
    m.install(ServiceInstallCtx {
        label: label(),
        program: exe.to_path_buf(),
        args: vec!["run".into(), "--service".into()],
        contents: systemd_unit(exe),
        username: None,
        working_directory: None,
        environment: None,
        autostart: true,
        restart_policy: RestartPolicy::OnFailure {
            delay_secs: Some(5),
            max_retries: None,
            reset_after_secs: None,
        },
    })
    .context(if cfg!(target_os = "linux") {
        "can't register the service (run with sudo)"
    } else {
        "can't register the service"
    })?;
    m.start(ServiceStartCtx { label: label() })?;
    Ok(())
}

/// The service's own user and group (ADR 0013); the person who ran sudo joins the group, so
/// their mm-core commands and the app can read the API token.
#[cfg(target_os = "linux")]
fn ensure_user() -> Result<()> {
    use std::process::Command;
    let run = |cmd: &str, args: &[&str]| -> Result<()> {
        let ok = Command::new(cmd)
            .args(args)
            .status()
            .with_context(|| format!("can't run {cmd}"))?
            .success();
        anyhow::ensure!(ok, "{cmd} {} failed (run with sudo)", args.join(" "));
        Ok(())
    };
    if !Command::new("id")
        .args(["-u", SHORT])
        .output()?
        .status
        .success()
    {
        // the group can outlive the user (userdel keeps a group that still has members, such as
        // the person who installed): reuse it rather than fail
        let group_exists = Command::new("getent")
            .args(["group", SHORT])
            .output()?
            .status
            .success();
        let mut args = vec!["--system"];
        args.extend(if group_exists {
            ["--gid", SHORT].as_slice()
        } else {
            ["--user-group"].as_slice()
        });
        args.extend([
            "--home-dir",
            "/var/lib/mm",
            "--no-create-home",
            "--shell",
            "/usr/sbin/nologin",
            SHORT,
        ]);
        run("useradd", &args)?;
    }
    // systemd re-owns the state directory when the service's user changes, but not the config
    // directory: without this, a service moved off DynamicUser couldn't save role changes
    let config_dir = format!("/etc/{SHORT}");
    if std::path::Path::new(&config_dir).exists() {
        run("chown", &["-R", &format!("{SHORT}:{SHORT}"), &config_dir])?;
    }
    if let Ok(user) = std::env::var("SUDO_USER").map(|u| u.trim().to_string())
        && !user.is_empty()
        && user != "root"
    {
        run("usermod", &["-aG", SHORT, &user])?;
        println!(
            "Added {user} to group {SHORT}: from your next login, mm-core commands work without sudo."
        );
    }
    Ok(())
}

fn path_hint(exe: &Path) {
    let dir = exe.parent().unwrap_or(Path::new(""));
    let on_path =
        std::env::var_os("PATH").is_some_and(|p| std::env::split_paths(&p).any(|d| d == dir));
    if !on_path {
        println!(
            "Tip: {} isn't on your PATH. Add it to run plain `mm-core`, e.g. in ~/.zshrc:",
            dir.display()
        );
        println!("  export PATH=\"{}:$PATH\"", dir.display());
    }
}

pub fn uninstall(purge: bool) -> Result<()> {
    let m = manager()?;
    let _ = m.stop(ServiceStopCtx { label: label() }); // may already be stopped
    let removed = m.uninstall(ServiceUninstallCtx { label: label() });
    if !purge {
        removed?;
        println!(
            "Uninstalled the service; config and data are left in place (`uninstall --purge` removes them too)."
        );
        return Ok(());
    }
    // purging also tidies up after a half-removed install, so a missing service isn't an error
    let paths = Paths::resolve(None);
    let config_dir = paths.config_file.parent().map(Path::to_path_buf);
    for dir in [Some(paths.data_dir.clone()), config_dir]
        .into_iter()
        .flatten()
    {
        super::remove_our_dir(&dir)?;
    }
    let exe = installed_exe();
    if exe.exists() {
        std::fs::remove_file(&exe).with_context(|| format!("can't remove {}", exe.display()))?;
    }
    #[cfg(target_os = "linux")]
    {
        let _ = std::process::Command::new("userdel").arg(SHORT).status();
        // userdel keeps the group while people are still in it (whoever installed)
        let _ = std::process::Command::new("groupdel").arg(SHORT).status();
    }
    super::purged();
    Ok(())
}

pub fn state() -> Result<String> {
    Ok(
        match manager()?.status(ServiceStatusCtx { label: label() })? {
            ServiceStatus::NotInstalled => "not installed".into(),
            ServiceStatus::Running => "running".into(),
            ServiceStatus::Stopped(Some(why)) => format!("stopped ({why})"),
            ServiceStatus::Stopped(None) => "stopped".into(),
        },
    )
}

pub fn run_as_service(paths: Paths) -> Result<()> {
    crate::logging::init_service(&paths);
    crate::app::run_blocking(&paths, CancellationToken::new())
}

/// Runs as the `mm` system user. Its group can read the API token (ADR 0013); the hardening
/// lines keep it to its own state and config directories.
#[cfg(target_os = "linux")]
fn systemd_unit(exe: &Path) -> Option<String> {
    Some(format!(
        "[Unit]
Description={NAME} core service
After=network-online.target
Wants=network-online.target

[Service]
ExecStart={exe} run --service
User={SHORT}
Group={SHORT}
# reads the system journal for OS log events (journalctl)
SupplementaryGroups=systemd-journal
StateDirectory={SHORT}
StateDirectoryMode=0750
ConfigurationDirectory={SHORT}
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=yes
PrivateTmp=yes
Restart=on-failure
RestartSec=5

[Install]
WantedBy=multi-user.target
",
        exe = exe.display()
    ))
}

#[cfg(not(target_os = "linux"))]
fn systemd_unit(_exe: &Path) -> Option<String> {
    let _ = (NAME, SHORT);
    None
}
