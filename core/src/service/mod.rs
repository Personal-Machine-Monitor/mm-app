//! `install`, `update`, `uninstall`, `status`, and starting under the OS service manager
//! (ADR 0002). `install` and `update` copy the running binary to the standard place first, so
//! they work from wherever the new binary was downloaded to.

#[cfg(not(windows))]
mod unix;
#[cfg(windows)]
mod windows;

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
#[cfg(not(windows))]
use unix::{install as install_service, update as update_service};
#[cfg(not(windows))]
pub use unix::{run_as_service, state, uninstall};

/// Removes one of our own folders. Refuses anything that isn't an absolute path ending in our
/// folder name, so a strange environment (no HOME, say) can never point it somewhere else.
fn remove_our_dir(dir: &std::path::Path) -> anyhow::Result<()> {
    use crate::app::name::SHORT;
    anyhow::ensure!(
        dir.is_absolute() && dir.file_name().is_some_and(|n| n == SHORT),
        "refusing to remove {}: not an mm folder",
        dir.display()
    );
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            Err(anyhow::Error::from(e).context(format!("can't remove {}", dir.display())))
        }
        _ => Ok(()),
    }
}

fn purged() {
    println!(
        "Removed mm-core: the service, the program, and this machine's identity, pairings, config and logs."
    );
    println!(
        "Other machines still list it as offline: revoke it there (Pairing screen, or `mm-core revoke <name>`)."
    );
}
#[cfg(windows)]
use windows::{install as install_service, update as update_service};
#[cfg(windows)]
pub use windows::{run_as_service, state, uninstall};

use crate::config::{Paths, Role};

#[derive(Default)]
pub struct InstallOptions {
    pub role: Option<Role>,
    /// Host (name or address) and pairing code.
    pub pair: Option<(String, String)>,
}

/// Installs and starts the service, then sets the role and pairs, as asked: one command to
/// join a machine to the fleet.
pub fn install(opts: &InstallOptions) -> Result<()> {
    install_service()?;
    let paths = Paths::resolve(None);
    if let Some(role) = opts.role {
        crate::cli::run("role", &[role.as_str().to_string()], &paths)?;
    }
    if let Some((host, code)) = &opts.pair {
        crate::cli::run("pair", &[host.clone(), code.clone()], &paths)?;
    }
    Ok(())
}

pub fn update() -> Result<()> {
    update_service()?;
    crate::cli::run("version", &[], &Paths::resolve(None))
}

pub fn status(paths: &Paths) -> Result<()> {
    println!("service: {}", state()?);
    println!("config:  {}", paths.config_file.display());
    println!("data:    {}", paths.data_dir.display());
    Ok(())
}

/// Copies this binary to `dest` (unless it already is `dest`). A copy, not a move: on Windows a
/// moved file keeps its old folder's permissions and the service account can't run it. The copy
/// lands beside `dest` and is renamed over it, which on Unix works even while the old binary is
/// still running.
fn copy_self(dest: &Path) -> Result<PathBuf> {
    let me = std::env::current_exe()?;
    if same_file(&me, dest) {
        return Ok(dest.to_path_buf());
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("can't create {}", dir.display()))?;
    }
    let tmp = dest.with_extension("new");
    std::fs::copy(&me, &tmp).with_context(|| format!("can't copy to {}", tmp.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o755))?;
    }
    std::fs::rename(&tmp, dest).with_context(|| format!("can't replace {}", dest.display()))?;
    Ok(dest.to_path_buf())
}

fn same_file(a: &Path, b: &Path) -> bool {
    matches!((a.canonicalize(), b.canonicalize()), (Ok(x), Ok(y)) if x == y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_self_replaces_an_existing_file_and_skips_itself() {
        let dir = std::env::temp_dir().join(format!("mm-copy-self-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let dest = dir.join("bin").join("mm-core");
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(&dest, b"old").unwrap();
        copy_self(&dest).unwrap();
        assert_eq!(
            std::fs::read(&dest).unwrap(),
            std::fs::read(std::env::current_exe().unwrap()).unwrap()
        );
        assert!(!dest.with_extension("new").exists());
        let me = std::env::current_exe().unwrap();
        assert_eq!(
            copy_self(&me).unwrap(),
            me,
            "a binary never copies onto itself"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}

#[cfg(test)]
mod purge_tests {
    use super::remove_our_dir;

    #[test]
    fn purge_only_removes_our_own_folders() {
        assert!(
            remove_our_dir(std::path::Path::new("mm")).is_err(),
            "relative"
        );
        let base = std::env::temp_dir().join(format!("mm-purge-{}", std::process::id()));
        std::fs::create_dir_all(base.join("mm/logs")).unwrap();
        assert!(remove_our_dir(&base).is_err(), "not named mm");
        assert!(base.exists());
        remove_our_dir(&base.join("mm")).unwrap();
        assert!(!base.join("mm").exists());
        remove_our_dir(&base.join("mm")).unwrap(); // already gone is fine
        std::fs::remove_dir_all(&base).unwrap();
    }
}
