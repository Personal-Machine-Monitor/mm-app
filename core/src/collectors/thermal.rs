use std::collections::HashMap;
use std::time::Duration;

use anyhow::Result;
use sysinfo::Components;

use crate::collect::{Collector, Kind, MetricDesc, Sample};

/// Best-effort: machines that expose no sensors to this user report why instead of a fake value.
pub struct Thermal {
    comps: Result<Components, String>,
}

impl Thermal {
    pub fn new() -> Self {
        Self {
            comps: Components::new_with_refreshed_list().map_err(|e| e.to_string()),
        }
    }
}

impl Collector for Thermal {
    fn name(&self) -> &str {
        "thermal"
    }

    fn describe(&self) -> Vec<MetricDesc> {
        vec![
            MetricDesc::new("thermal.temp", "Temperature", "Cel", Kind::Gauge, "thermal")
                .labels(&["sensor"])
                .levels(85.0, 95.0)
                .help("Readings from the machine's temperature sensors. Processors often run at 60–80 °C under load; sustained readings above 90 °C mean poor cooling or a blocked fan."),
        ]
    }

    /// Reading sensors is expensive (about 30 ms for 27 IOKit sensors on an Apple Silicon Mac,
    /// WMI on Windows) and temperatures move slowly. 60 s is over the scheduler's fast-collector
    /// limit, so live mode doesn't speed this up.
    fn default_interval(&self) -> Duration {
        Duration::from_secs(60)
    }

    fn supported(&self) -> Result<(), String> {
        match &self.comps {
            Err(e) => Err(e.clone()),
            Ok(c) if c.iter().all(|c| c.temperature().is_none()) => Err(if cfg!(windows) {
                "Windows exposes temperatures only through WMI to administrators; see docs".into()
            } else {
                "this machine exposes no temperature sensors to this user".into()
            }),
            Ok(_) => Ok(()),
        }
    }

    fn collect(&mut self, emit: &mut dyn FnMut(Sample)) -> Result<()> {
        let comps = self.comps.as_mut().map_err(|e| anyhow::anyhow!("{e}"))?;
        // Refreshing each sensor is half the cost of re-listing them; sensors don't appear at runtime.
        for c in comps.iter_mut() {
            c.refresh();
        }
        // some machines report two sensors with the same label; number the repeats
        let mut seen: HashMap<&str, u32> = HashMap::new();
        for c in comps.iter() {
            let Some(t) = c.temperature().filter(|t| t.is_finite()) else {
                continue;
            };
            let n = seen.entry(c.label()).and_modify(|n| *n += 1).or_insert(1);
            let sensor = if *n == 1 {
                c.label().to_string()
            } else {
                format!("{} #{n}", c.label())
            };
            emit(Sample::new("thermal.temp", f64::from(t)).label("sensor", sensor));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn well_formed() {
        crate::collect::assert_well_formed(&mut super::Thermal::new());
    }
}
