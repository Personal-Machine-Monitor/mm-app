# 0003 — CPU usage is computed on the agent and sent as a gauge

Status: Accepted · 2026-11-03

**Context.** The brief's rule is that counters travel raw and hosts compute rates. Raw CPU time is a counter for every core and every mode (user, system, idle, …). That's about 8 series per core, or 128 on a 16-core machine, which would use up most of the live-mode network budget.

**Decision.** The `cpu` collector emits `cpu.usage` and `cpu.core.usage` as 0–100 % gauges.

- **Source:** `sysinfo` computes them from CPU-time deltas between refreshes. The collector refreshes once per run, so each value is the average since the previous run. A 30 s idle sample is a true 30 s average, not a snapshot.
- **First run:** sysinfo has no previous refresh to compare against, so the first run after startup emits nothing.
- **Other counters** (disk I/O, network) stay raw.

**Alternatives.**

- Send busy and total seconds per core as two counters and let the host divide. This keeps the rule, but doubles the series count and adds host logic for a single metric.
- Send every mode raw: too big for the network budget.

**Consequences.** The `cpu` collector keeps about 1 KB of state inside sysinfo. A missed sample loses nothing, because the next one covers the whole gap. A per-mode breakdown (iowait, steal) can be added later as its own metric.
