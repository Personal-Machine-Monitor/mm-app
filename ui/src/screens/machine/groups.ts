// Metric groups as tabs: the known ones in a fixed order and with friendly names, then any other
// group a machine reports, alphabetically (brief: generic rendering, so new metrics just appear).
// Your own scripts' metrics (exec.<name>.<id>) all go in the last tab, My scripts, one sub-tab each,
// so they're never mixed in with the built-in ones.
import type { MetricDesc } from "../../lib/api";

const ORDER = ["cpu", "memory", "storage", "network", "thermal", "system", "scripts"];
const TITLES: Record<string, string> = {
  cpu: "CPU",
  memory: "Memory",
  storage: "Storage",
  network: "Network",
  thermal: "Temperatures",
  system: "System",
  scripts: "My scripts",
};

export function groupTitle(group: string): string {
  return TITLES[group] ?? group;
}

/** The script a metric comes from (exec.<name>.<id>); undefined for a built-in one. */
export function scriptOf(id: string): string | undefined {
  return id.startsWith("exec.") ? id.split(".")[1] : undefined;
}

/** The scripts these metrics come from, in name order. */
export function scriptNames(metrics: MetricDesc[]): string[] {
  return [...new Set(metrics.map((d) => scriptOf(d.id)).filter((s) => s !== undefined))].sort();
}

export function groupMetrics(metrics: MetricDesc[]): [string, MetricDesc[]][] {
  const byGroup = new Map<string, MetricDesc[]>();
  for (const d of metrics) {
    const group = scriptOf(d.id) ? "scripts" : d.group;
    byGroup.set(group, [...(byGroup.get(group) ?? []), d]);
  }
  const rank = (g: string) => (ORDER.includes(g) ? ORDER.indexOf(g) : ORDER.length);
  return [...byGroup.entries()].sort(([a], [b]) => rank(a) - rank(b) || a.localeCompare(b));
}
