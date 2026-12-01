//! The registry: adding a collector means one module and one line in `all()`.

mod cpu;
mod disk;
pub mod exec;
mod mem;
mod net;
mod system;
mod thermal;

use tracing::info;

use crate::collect::Collector;
use crate::config::Config;

pub use disk::{Volume, volumes};

fn all(cfg: &Config) -> Vec<Box<dyn Collector>> {
    vec![
        Box::new(cpu::Cpu::new()),
        Box::new(mem::Mem::new()),
        Box::new(disk::Disk::new(cfg.ignore_disks.clone())),
        Box::new(net::Net::new()),
        Box::new(system::System::new()),
        Box::new(thermal::Thermal::new()),
    ]
}

/// Collectors that are enabled in config and can run on this machine; the rest are logged with why.
pub fn enabled(cfg: &Config) -> Vec<Box<dyn Collector>> {
    all(cfg)
        .into_iter()
        .filter(|c| {
            if !cfg.collector(c.name()).enabled {
                info!(collector = c.name(), "disabled in config");
                return false;
            }
            match c.supported() {
                Ok(()) => true,
                Err(why) => {
                    info!(collector = c.name(), "not available: {why}");
                    false
                }
            }
        })
        .collect()
}

/// Read once at startup for `Hello`.
pub fn machine_info() -> crate::collect::MachineInfo {
    let mut sys = sysinfo::System::new().ok();
    if let Some(s) = sys.as_mut() {
        #[cfg(not(target_os = "macos"))]
        s.refresh_memory();
        s.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
    }
    crate::collect::MachineInfo {
        // macOS reports "office-mac.local"; the .local is mDNS plumbing, not part of the name
        hostname: sysinfo::System::host_name()
            .map(|h| h.strip_suffix(".local").map(String::from).unwrap_or(h))
            .unwrap_or_default(),
        os: std::env::consts::OS.into(),
        os_version: sysinfo::System::long_os_version().unwrap_or_default(),
        arch: sysinfo::System::cpu_arch(),
        cpu_model: sys
            .as_ref()
            .and_then(|s| s.cpus().first())
            .map(|c| c.brand().trim().to_string())
            .unwrap_or_default(),
        cores: sys.as_ref().map_or(0, |s| s.cpus().len() as u32),
        #[cfg(not(target_os = "macos"))]
        ram_bytes: sys.as_ref().map_or(0, |s| s.total_memory()),
        #[cfg(target_os = "macos")]
        ram_bytes: mem::mac::total().unwrap_or(0), // see mem::mac for why not sysinfo
        agent_version: env!("MM_VERSION").into(),
        role: String::new(),        // the app fills this in from config
        name: String::new(),        // and this
        config_path: String::new(), // and this
    }
}

fn pct(part: u64, whole: u64) -> f64 {
    if whole == 0 {
        0.0
    } else {
        part as f64 * 100.0 / whole as f64
    }
}
