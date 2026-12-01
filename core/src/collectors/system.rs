use std::time::Duration;

use anyhow::Result;

use crate::collect::{Collector, Kind, MetricDesc, Sample};

/// Uptime, and load average where the OS has one (not Windows).
pub struct System;

impl System {
    pub fn new() -> Self {
        Self
    }
}

impl Collector for System {
    fn name(&self) -> &str {
        "system"
    }

    fn describe(&self) -> Vec<MetricDesc> {
        let mut d = vec![
            MetricDesc::new("system.uptime", "Uptime", "s", Kind::Gauge, "system")
                .help("How long since the machine last started."),
        ];
        if cfg!(unix) {
            d.push(
                MetricDesc::new("system.load", "Load average", "1", Kind::Gauge, "system")
                    .labels(&["window"])
                    .help("The average number of tasks running or waiting over the last 1, 5 and 15 minutes. Compare it with the number of cores: a load above that means work is queueing."),
            );
        }
        d
    }

    fn default_interval(&self) -> Duration {
        Duration::from_secs(30)
    }

    fn supported(&self) -> Result<(), String> {
        Ok(())
    }

    fn collect(&mut self, emit: &mut dyn FnMut(Sample)) -> Result<()> {
        emit(Sample::new(
            "system.uptime",
            sysinfo::System::uptime()? as f64,
        ));
        #[cfg(unix)]
        {
            let l = sysinfo::System::load_average()?;
            for (window, v) in [("1m", l.one), ("5m", l.five), ("15m", l.fifteen)] {
                emit(Sample::new("system.load", v).label("window", window));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn well_formed() {
        crate::collect::assert_well_formed(&mut super::System::new());
    }
}
