use std::time::Duration;

use anyhow::Result;

use crate::collect::{Collector, Kind, MetricDesc, Sample};

/// Usage as a gauge, averaged since the previous run (ADR 0003).
pub struct Cpu {
    sys: Result<sysinfo::System, String>,
    primed: bool,
}

impl Cpu {
    pub fn new() -> Self {
        Self {
            sys: sysinfo::System::new().map_err(|e| e.to_string()),
            primed: false,
        }
    }
}

impl Collector for Cpu {
    fn name(&self) -> &str {
        "cpu"
    }

    fn describe(&self) -> Vec<MetricDesc> {
        vec![
            MetricDesc::new("cpu.usage", "CPU usage", "%", Kind::Gauge, "cpu")
                .range(0.0, 100.0)
                .levels(80.0, 95.0)
                .help("How busy the processor is, across all its cores. Short spikes are normal; staying above 80% for minutes means something is working hard or stuck."),
            MetricDesc::new(
                "cpu.core.usage",
                "CPU usage per core",
                "%",
                Kind::Gauge,
                "cpu",
            )
            .labels(&["core"])
            .range(0.0, 100.0)
            .help("How busy each core is. One core near 100% while the others idle usually means one program doing a single heavy task."),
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
        sys.refresh_cpu_usage();
        // the first refresh has no earlier one to measure against
        if !std::mem::replace(&mut self.primed, true) {
            return Ok(());
        }
        emit(Sample::new("cpu.usage", f64::from(sys.global_cpu_usage())));
        for (i, core) in sys.cpus().iter().enumerate() {
            emit(
                Sample::new("cpu.core.usage", f64::from(core.usage())).label("core", i.to_string()),
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn well_formed() {
        crate::collect::assert_well_formed(&mut super::Cpu::new());
    }
}
