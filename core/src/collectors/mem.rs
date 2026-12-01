use std::time::Duration;

use anyhow::Result;

use super::pct;
use crate::collect::{Collector, Kind, MetricDesc, Sample};

pub struct Mem {
    sys: Result<sysinfo::System, String>,
    #[cfg(target_os = "macos")]
    total: Option<u64>,
}

impl Mem {
    pub fn new() -> Self {
        Self {
            sys: sysinfo::System::new().map_err(|e| e.to_string()),
            #[cfg(target_os = "macos")]
            total: mac::total(),
        }
    }
}

impl Collector for Mem {
    fn name(&self) -> &str {
        "mem"
    }

    fn describe(&self) -> Vec<MetricDesc> {
        vec![
            MetricDesc::new("mem.used", "Memory used", "By", Kind::Gauge, "memory")
                .help("RAM in use by programs and the system. Operating systems also use spare RAM as a disk cache, which isn't counted here."),
            MetricDesc::new("mem.usage", "Memory usage", "%", Kind::Gauge, "memory")
                .range(0.0, 100.0)
                .levels(85.0, 95.0)
                .help("The share of RAM in use. Near 100%, the machine starts moving memory to disk (swap) and slows down."),
            MetricDesc::new("swap.used", "Swap used", "By", Kind::Gauge, "memory")
                .help("Memory moved out to disk because RAM was full. A little is normal; a lot, or growing, means the machine needs more RAM or is running too much."),
            MetricDesc::new("swap.usage", "Swap usage", "%", Kind::Gauge, "memory")
                .range(0.0, 100.0)
                .levels(60.0, 85.0)
                .help("The share of the swap space in use. When it fills up, programs can be stopped for lack of memory."),
        ]
    }

    fn default_interval(&self) -> Duration {
        Duration::from_secs(30)
    }

    fn supported(&self) -> Result<(), String> {
        self.sys.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    fn collect(&mut self, emit: &mut dyn FnMut(Sample)) -> Result<()> {
        let sys = self.sys.as_mut().map_err(|e| anyhow::anyhow!("{e}"))?;
        #[cfg(target_os = "macos")]
        let (used, total) = {
            sys.refresh_memory_specifics(sysinfo::MemoryRefreshKind::nothing().with_swap());
            let total = self
                .total
                .ok_or_else(|| anyhow::anyhow!("hw.memsize unreadable"))?;
            (mac::used()?, total)
        };
        #[cfg(not(target_os = "macos"))]
        let (used, total) = {
            sys.refresh_memory();
            (sys.used_memory(), sys.total_memory())
        };
        let (swap_used, swap_total) = (sys.used_swap(), sys.total_swap());
        emit(Sample::new("mem.used", used as f64));
        emit(Sample::new("mem.usage", pct(used, total)));
        emit(Sample::new("swap.used", swap_used as f64));
        emit(Sample::new("swap.usage", pct(swap_used, swap_total)));
        Ok(())
    }
}

/// RAM on macOS without sysinfo's: with libc 0.2.191 it passes `host_statistics64` a count of 104,
/// the kernel (macOS 26) expects at most 62, and logs a "most likely a bug" warning on every call.
/// `vm_stat` and `sysctl` read the same counters with the right sizes, and need no `unsafe`.
/// ponytail: a process every collection (about 2 ms); drop this once sysinfo/libc agree with the
/// kernel again.
#[cfg(target_os = "macos")]
pub(super) mod mac {
    use std::process::Command;

    use anyhow::{Context, Result};

    pub fn total() -> Option<u64> {
        let out = Command::new("/usr/sbin/sysctl")
            .args(["-n", "hw.memsize"])
            .output()
            .ok()?;
        String::from_utf8_lossy(&out.stdout).trim().parse().ok()
    }

    pub fn used() -> Result<u64> {
        let out = Command::new("/usr/bin/vm_stat")
            .output()
            .context("running vm_stat")?;
        parse_used(&String::from_utf8_lossy(&out.stdout)).context("unexpected vm_stat output")
    }

    /// sysinfo's formula: anonymous - purgeable + wired + compressor pages.
    pub(super) fn parse_used(text: &str) -> Option<u64> {
        let page: u64 = text
            .lines()
            .next()?
            .split("page size of ")
            .nth(1)?
            .split_whitespace()
            .next()?
            .parse()
            .ok()?;
        let pages = |name: &str| -> Option<u64> {
            let line = text.lines().find(|l| l.starts_with(name))?;
            line.rsplit(':')
                .next()?
                .trim()
                .trim_end_matches('.')
                .parse()
                .ok()
        };
        Some(
            pages("Anonymous pages")?
                .saturating_sub(pages("Pages purgeable")?)
                .saturating_add(pages("Pages wired down")?)
                .saturating_add(pages("Pages occupied by compressor")?)
                .saturating_mul(page),
        )
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn well_formed() {
        crate::collect::assert_well_formed(&mut super::Mem::new());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn vm_stat_is_parsed() {
        let text = "Mach Virtual Memory Statistics: (page size of 16384 bytes)
Pages free:                                    63539.
Pages wired down:                             252328.
Pages purgeable:                               66184.
Anonymous pages:                             2323855.
Pages occupied by compressor:                  47261.
";
        let pages = 2323855 - 66184 + 252328 + 47261;
        assert_eq!(super::mac::parse_used(text), Some(pages * 16384));
        assert_eq!(super::mac::parse_used("garbage"), None);
    }
}
