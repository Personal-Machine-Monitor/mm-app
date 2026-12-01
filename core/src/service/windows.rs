//! Windows Service: registration through the SCM API, and the run side the SCM calls into.
//! (service-manager's Windows backend can't set the account or restart actions; ADR 0002.)

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{Context, Result};
use tokio_util::sync::CancellationToken;
use windows_service::service::{
    ServiceAccess, ServiceAction, ServiceActionType, ServiceControl, ServiceControlAccept,
    ServiceErrorControl, ServiceExitCode, ServiceFailureActions, ServiceFailureResetPeriod,
    ServiceInfo, ServiceStartType, ServiceState, ServiceStatus, ServiceType,
};
use windows_service::service_control_handler::{self, ServiceControlHandlerResult};
use windows_service::service_manager::{ServiceManager, ServiceManagerAccess};
use windows_service::{define_windows_service, service_dispatcher};

use crate::app::name::{NAME, SERVICE_ID, SHORT};
use crate::config::Paths;

const ERROR_SERVICE_DOES_NOT_EXIST: i32 = 1060;

fn manager(access: ServiceManagerAccess) -> Result<ServiceManager> {
    ServiceManager::local_computer(None::<&str>, access)
        .context("can't open the service manager (run as Administrator)")
}

/// Where `install` puts the binary.
fn installed_exe() -> PathBuf {
    let pf = std::env::var_os("ProgramFiles").unwrap_or_else(|| r"C:\Program Files".into());
    PathBuf::from(pf).join(SHORT).join("mm-core.exe")
}

pub fn install() -> Result<()> {
    let paths = Paths::resolve(None);
    let exe = super::copy_self(&installed_exe())?;
    secure(&paths, &exe)?;
    let info = ServiceInfo {
        name: SERVICE_ID.into(),
        display_name: format!("{NAME} core").into(),
        service_type: ServiceType::OWN_PROCESS,
        start_type: ServiceStartType::AutoStart,
        error_control: ServiceErrorControl::Normal,
        executable_path: exe.clone(),
        launch_arguments: vec!["run".into(), "--service".into()],
        dependencies: vec![],
        account_name: Some(r"NT AUTHORITY\LocalService".into()),
        account_password: None,
    };
    let m = manager(ServiceManagerAccess::CONNECT | ServiceManagerAccess::CREATE_SERVICE)?;
    let svc = m
        .create_service(&info, ServiceAccess::CHANGE_CONFIG | ServiceAccess::START)
        .context("can't create the service (already installed? use `mm-core update` instead)")?;
    let restart = ServiceAction {
        action_type: ServiceActionType::Restart,
        delay: Duration::from_secs(5),
    };
    svc.update_failure_actions(ServiceFailureActions {
        reset_period: ServiceFailureResetPeriod::After(Duration::from_secs(24 * 3600)),
        reboot_msg: None,
        command: None,
        actions: Some(vec![restart.clone(), restart.clone(), restart]),
    })
    .context("can't set the service's restart-on-failure actions")?;
    svc.start::<&str>(&[])
        .context("the service was installed but won't start; see C:\\ProgramData\\mm\\logs")?;
    on_path(true);
    println!("Installed {} and started the service.", exe.display());
    Ok(())
}

/// Replaces the installed binary with this one and restarts the service.
pub fn update() -> Result<()> {
    let dest = installed_exe();
    anyhow::ensure!(
        !super::same_file(&std::env::current_exe()?, &dest),
        "run update from the new mm-core.exe (for example from Downloads), not the installed one"
    );
    // before stopping anything: a folder that fails the check leaves the service running
    trusted_owners(&Paths::resolve(None).data_dir)?;
    let m = manager(ServiceManagerAccess::CONNECT)?;
    let svc = m
        .open_service(
            SERVICE_ID,
            ServiceAccess::STOP | ServiceAccess::START | ServiceAccess::QUERY_STATUS,
        )
        .context("mm-core isn't installed; use `mm-core install`")?;
    println!(
        "Updating to mm-core {}: stopping the service...",
        env!("MM_VERSION")
    );
    stop(&svc)?; // the old exe stays locked until the process has really exited
    println!("Copying the new mm-core.exe into place...");
    let exe = super::copy_self(&dest)?;
    secure(&Paths::resolve(None), &exe)?;
    println!("Starting the service...");
    svc.start::<&str>(&[])
        .context("updated, but the service won't start; see C:\\ProgramData\\mm\\logs")?;
    on_path(true); // older installs weren't on PATH
    println!("Updated {} and restarted the service.", exe.display());
    Ok(())
}

/// Stops the service and waits until its process has gone. One that hasn't stopped after 30 s
/// is stuck (a stuck old version is just what an update is for), so its process is ended.
fn stop(svc: &windows_service::service::Service) -> Result<()> {
    if svc.query_status()?.current_state != ServiceState::Stopped {
        let _ = svc.stop(); // fails if it's already stopping, which the wait below covers
    }
    let wait = |secs| -> Result<bool> {
        let deadline = std::time::Instant::now() + Duration::from_secs(secs);
        while svc.query_status()?.current_state != ServiceState::Stopped {
            if std::time::Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        Ok(true)
    };
    if wait(30)? {
        return Ok(());
    }
    // the crate gives the process ID only while running, so find the process by its service
    eprintln!("The service didn't stop within 30 s; ending its process...");
    let ended = std::process::Command::new("taskkill")
        .args(["/F", "/FI", &format!("SERVICES eq {SERVICE_ID}")])
        .status()
        .is_ok_and(|s| s.success());
    anyhow::ensure!(
        ended && wait(10)?,
        "the service didn't stop, and its process couldn't be ended ({:?})",
        svc.query_status()?.current_state
    );
    Ok(())
}

/// Adds the program folder to (or removes it from) the system PATH, so `mm-core send` works from
/// any new terminal. Through PowerShell, like icacls below: no registry crate for one value. A
/// failure only warns: the service works either way.
fn on_path(add: bool) {
    let Some(dir) = installed_exe().parent().map(Path::to_path_buf) else {
        return;
    };
    // The raw value keeps entries like %SystemRoot% unexpanded; setting (clearing) any machine
    // variable through .NET then tells Explorer, so new terminals see the change without a logoff.
    const SCRIPT: &str = r#"
$k = 'HKLM:\SYSTEM\CurrentControlSet\Control\Session Manager\Environment'
$d = $env:MM_DIR.TrimEnd('\')
$p = (Get-Item $k).GetValue('Path', '', 'DoNotExpandEnvironmentNames')
# never write a PATH that lost Windows itself: a misread value would break every terminal
if ($p -notmatch '(?i)system32') { throw "PATH looks wrong, left alone: $p" }
$parts = @($p -split ';' | Where-Object { $_ -and $_.TrimEnd('\') -ne $d })
if ($env:MM_ADD) { $parts += $d }
$new = $parts -join ';'
if ($new -ne $p) {
  Set-ItemProperty $k -Name Path -Value $new -Type ExpandString
  [Environment]::SetEnvironmentVariable('MM_PATH_CHANGED', $null, 'Machine')
}
"#;
    let ok = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("MM_DIR", &dir)
        .env("MM_ADD", if add { "1" } else { "" })
        .status()
        .is_ok_and(|s| s.success());
    match (ok, add) {
        (true, true) => println!(
            "Added {} to PATH: `mm-core` works in any new terminal window.",
            dir.display()
        ),
        (true, false) => {}
        (false, true) => eprintln!(
            "warning: couldn't add {} to PATH; use the full path to mm-core.exe",
            dir.display()
        ),
        (false, false) => eprintln!("warning: couldn't remove {} from PATH", dir.display()),
    }
}

/// Well-known SIDs, so this works whatever language Windows is in.
const SYSTEM: &str = "*S-1-5-18";
const ADMINISTRATORS: &str = "*S-1-5-32-544";
const LOCAL_SERVICE: &str = "*S-1-5-19";

/// ProgramData lets every local user read new folders, which would expose node.key. Lock the
/// data folder to SYSTEM, Administrators and the service account, then let the installing user
/// read the API token only (ADR 0013), and let the service run its binary.
fn secure(paths: &Paths, exe: &Path) -> Result<()> {
    trusted_owners(&paths.data_dir)?;
    std::fs::create_dir_all(&paths.data_dir)?;
    // what's inside drops any rights of its own and takes only the folder's, set next
    if std::fs::read_dir(&paths.data_dir)?.next().is_some() {
        icacls(&paths.data_dir.join("*"), &["/reset", "/T"])?;
    }
    icacls(
        &paths.data_dir,
        &[
            "/inheritance:r",
            "/grant:r",
            &format!("{SYSTEM}:(OI)(CI)F"),
            &format!("{ADMINISTRATORS}:(OI)(CI)F"),
            &format!("{LOCAL_SERVICE}:(OI)(CI)M"),
        ],
    )?;
    icacls(exe, &["/grant", &format!("{LOCAL_SERVICE}:(RX)")])?;
    crate::api::load_or_create_token(&paths.data_dir)?;
    if let (Ok(domain), Ok(user)) = (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        icacls(
            &paths.data_dir.join(crate::api::TOKEN_FILE),
            &["/grant", &format!(r"{domain}\{user}:(R)")],
        )?;
    }
    Ok(())
}

/// Any local user may create folders in ProgramData, and owns what they create: an owner can
/// always grant itself access again, and anything planted there (a known API token, a peer, a
/// config turning remote access on) would be trusted. So the folder and everything in it must
/// be owned by SYSTEM, Administrators or the service account, or the install stops.
fn trusted_owners(dir: &Path) -> Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    const SCRIPT: &str = r#"
$ok = 'S-1-5-18', 'S-1-5-32-544', 'S-1-5-19'
$bad = @()
$items = @(Get-Item -LiteralPath $env:MM_DIR -Force)
$items += @(Get-ChildItem -LiteralPath $env:MM_DIR -Recurse -Force -ErrorAction SilentlyContinue -ErrorVariable listErr)
foreach ($e in $listErr) { $bad += "can't read: $($e.TargetObject)" }
foreach ($i in $items) {
  try {
    $o = (Get-Acl -LiteralPath $i.FullName -ErrorAction Stop).GetOwner([Security.Principal.SecurityIdentifier]).Value
    if ($ok -notcontains $o) { $bad += "$($i.FullName) (owner $o)" }
  } catch { $bad += "can't read: $($i.FullName)" }
}
$bad
"#;
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .env("MM_DIR", dir)
        .output()
        .context("can't run PowerShell to check the data folder")?;
    anyhow::ensure!(
        out.status.success(),
        "can't check who owns {}: {}",
        dir.display(),
        String::from_utf8_lossy(&out.stderr).trim()
    );
    let found = String::from_utf8_lossy(&out.stdout);
    let found: Vec<&str> = found
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    anyhow::ensure!(
        found.is_empty(),
        "{} has files that another account created or can't be read, so they can't be trusted:\n  {}\n\
         Check them, delete the folder (or move it aside), and install again",
        dir.display(),
        found
            .iter()
            .take(10)
            .copied()
            .collect::<Vec<_>>()
            .join("\n  ")
    );
    Ok(())
}

fn icacls(path: &Path, args: &[&str]) -> Result<()> {
    let ok = std::process::Command::new("icacls")
        .arg(path)
        .args(args)
        .arg("/q")
        .status()?
        .success();
    anyhow::ensure!(ok, "icacls {args:?} failed on {}", path.display());
    Ok(())
}

pub fn uninstall(purge: bool) -> Result<()> {
    let m = manager(ServiceManagerAccess::CONNECT)?;
    let opened = m.open_service(
        SERVICE_ID,
        ServiceAccess::STOP | ServiceAccess::DELETE | ServiceAccess::QUERY_STATUS,
    );
    match opened {
        Ok(svc) => {
            stop(&svc)?; // files stay locked until the process has really exited
            svc.delete()?;
        }
        // purging also tidies up after a half-removed install
        Err(_) if purge => {}
        Err(e) => return Err(e.into()),
    }
    on_path(false);
    if !purge {
        println!(
            "Uninstalled the service; config and data are left in place (`uninstall --purge` removes them too)."
        );
        return Ok(());
    }
    super::remove_our_dir(&Paths::resolve(None).data_dir)?;
    let exe = installed_exe();
    if let Some(dir) = exe.parent().filter(|d| d.exists()) {
        let running_from_it = std::env::current_exe().is_ok_and(|me| super::same_file(&me, &exe));
        if running_from_it {
            // a running exe can't delete itself: a detached shell removes the folder once we exit
            use std::os::windows::process::CommandExt;
            const DETACHED: u32 = 0x0000_0008;
            std::process::Command::new("cmd")
                .args(["/C", "timeout /t 2 /nobreak >nul & rmdir /s /q"])
                .arg(dir)
                .creation_flags(DETACHED)
                .spawn()
                .context("can't schedule removing the program folder")?;
        } else {
            super::remove_our_dir(dir)?;
        }
    }
    super::purged();
    Ok(())
}

pub fn state() -> Result<String> {
    let m = manager(ServiceManagerAccess::CONNECT)?;
    let svc = match m.open_service(SERVICE_ID, ServiceAccess::QUERY_STATUS) {
        Ok(svc) => svc,
        Err(windows_service::Error::Winapi(e))
            if e.raw_os_error() == Some(ERROR_SERVICE_DOES_NOT_EXIST) =>
        {
            return Ok("not installed".into());
        }
        Err(e) => return Err(e.into()),
    };
    Ok(format!("{:?}", svc.query_status()?.current_state).to_lowercase())
}

static PATHS: OnceLock<Paths> = OnceLock::new();

define_windows_service!(ffi_service_main, service_main);

/// Called by the SCM through `mm-core run --service`; blocks until the service stops.
pub fn run_as_service(paths: Paths) -> Result<()> {
    let _ = PATHS.set(paths);
    service_dispatcher::start(SERVICE_ID, ffi_service_main)
        .context("not started by the service manager")?;
    Ok(())
}

fn service_main(_args: Vec<OsString>) {
    if let Err(e) = run_service() {
        tracing::error!("service failed: {e:#}");
    }
}

fn run_service() -> Result<()> {
    let paths = PATHS.get().context("paths not set")?.clone();
    crate::logging::init_service(&paths);

    let cancel = CancellationToken::new();
    let on_stop = cancel.clone();
    let handle = service_control_handler::register(SERVICE_ID, move |control| match control {
        ServiceControl::Stop | ServiceControl::Shutdown => {
            on_stop.cancel();
            ServiceControlHandlerResult::NoError
        }
        ServiceControl::Interrogate => ServiceControlHandlerResult::NoError,
        _ => ServiceControlHandlerResult::NotImplemented,
    })?;
    let status = |state, accept| ServiceStatus {
        service_type: ServiceType::OWN_PROCESS,
        current_state: state,
        controls_accepted: accept,
        exit_code: ServiceExitCode::Win32(0),
        checkpoint: 0,
        wait_hint: Duration::default(),
        process_id: None,
    };
    handle.set_service_status(status(
        ServiceState::Running,
        ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN,
    ))?;
    if let Err(e) = crate::app::run_blocking(&paths, cancel) {
        // not a clean stop: exiting without reporting one makes the SCM run its restart actions
        tracing::error!("service failed: {e:#}");
        std::process::exit(1);
    }
    handle.set_service_status(status(ServiceState::Stopped, ServiceControlAccept::empty()))?;
    Ok(())
}
