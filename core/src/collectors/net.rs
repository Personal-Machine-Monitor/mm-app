use std::time::Duration;

use anyhow::Result;
use sysinfo::Networks;

use crate::collect::{Collector, Kind, MetricDesc, Sample};

pub struct Net {
    nets: Result<Networks, String>,
}

impl Net {
    pub fn new() -> Self {
        Self {
            nets: Networks::new_with_refreshed_list().map_err(|e| e.to_string()),
        }
    }
}

/// Linux `lo`, macOS `lo0`, Windows "Loopback Pseudo-Interface 1".
fn is_loopback(name: &str) -> bool {
    name == "lo" || name.starts_with("lo0") || name.to_ascii_lowercase().contains("loopback")
}

impl Collector for Net {
    fn name(&self) -> &str {
        "net"
    }

    fn describe(&self) -> Vec<MetricDesc> {
        vec![
            MetricDesc::new(
                "net.bytes",
                "Network traffic",
                "By",
                Kind::Counter,
                "network",
            )
            .labels(&["iface", "direction"])
            .help("Data received (rx) and sent (tx) per second on each network interface."),
        ]
    }

    fn default_interval(&self) -> Duration {
        Duration::from_secs(30)
    }

    fn supported(&self) -> Result<(), String> {
        self.nets.as_ref().map(|_| ()).map_err(Clone::clone)
    }

    fn collect(&mut self, emit: &mut dyn FnMut(Sample)) -> Result<()> {
        let nets = self.nets.as_mut().map_err(|e| anyhow::anyhow!("{e}"))?;
        nets.refresh(true);
        for (name, data) in &*nets {
            let name = name.to_string_lossy();
            let (rx, tx) = (data.total_received(), data.total_transmitted());
            // ponytail: skips interfaces that have never carried traffic (macOS has a dozen idle
            // virtual ones); one that wakes up later simply appears as a new series
            if is_loopback(&name) || (rx == 0 && tx == 0) {
                continue;
            }
            emit(
                Sample::new("net.bytes", rx as f64)
                    .label("iface", name.as_ref())
                    .label("direction", "rx"),
            );
            emit(
                Sample::new("net.bytes", tx as f64)
                    .label("iface", name.as_ref())
                    .label("direction", "tx"),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::is_loopback;

    #[test]
    fn well_formed() {
        crate::collect::assert_well_formed(&mut super::Net::new());
    }

    #[test]
    fn loopback_names() {
        assert!(
            is_loopback("lo") && is_loopback("lo0") && is_loopback("Loopback Pseudo-Interface 1")
        );
        assert!(
            !is_loopback("Local Area Connection") && !is_loopback("en0") && !is_loopback("eth0")
        );
    }
}
