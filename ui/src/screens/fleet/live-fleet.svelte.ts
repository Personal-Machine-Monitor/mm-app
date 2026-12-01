// The fleet's live state: the machines (polled for online state and newcomers), their latest
// values and recent CPU (from the stream), and each machine's warning levels. While it runs,
// every machine is in live mode.
import { api, type MachineSummary, type Sample } from "../../lib/api";
import { level, seriesKey } from "../../lib/format";
import { LIVE_MS } from "../../lib/ranges";
import { Recent } from "../../lib/recent";
import { openStream } from "../../lib/stream";

type Levels = Record<string, [warn: number | null | undefined, crit: number | null | undefined]>;

export class LiveFleet {
  machines = $state<MachineSummary[]>([]);
  /** On an agent the fleet comes through its host: "can't reach web1", not stale numbers. */
  problem = $state("");
  /** Bumped as values arrive, so charts and counts redraw. */
  tick = $state(0);
  /** Ticks every second, so the small CPU lines move with the clock on quiet machines. */
  now = $state(Date.now());
  recent = new Recent();
  /** Each machine's warning levels, from its metric descriptions (higher is worse). */
  private levels = $state<Record<string, Levels>>({});
  private latest = new Map<string, Map<string, Sample>>();
  private seeded = new Set<string>();

  /** Starts polling and streaming; returns the function that stops both. */
  start(): () => void {
    this.load();
    const poll = setInterval(() => this.load(), 10_000);
    const clock = setInterval(() => (this.now = Date.now()), 1000);
    const stop = openStream(null, (updates) => {
      for (const u of updates) this.receive(u.machine, u.ts, u.samples);
      this.tick++;
    });
    return () => {
      clearInterval(poll);
      clearInterval(clock);
      stop();
    };
  }

  /** The level ("ok", "warn", "bad") of one of a machine's values. */
  level(machine: string, metric: string, value: number | null | undefined) {
    return level(value, ...(this.levels[machine]?.[metric] ?? [null, null]));
  }

  /** A metric's warning and problem levels on a machine, for its bar. */
  levelsOf(machine: string, metric: string) {
    const [warn, crit] = this.levels[machine]?.[metric] ?? [null, null];
    return { warn, crit };
  }

  /** How many of a machine's values are at a warning or problem level (a full disk counts too). */
  issues(machine: string) {
    void this.tick; // re-counted as values arrive
    const levels = [...(this.latest.get(machine)?.values() ?? [])].map((s) => this.level(machine, s.id, s.value));
    return { bad: levels.filter((l) => l === "bad").length, warn: levels.filter((l) => l === "warn").length };
  }

  private async load() {
    const { data, error } = await api.GET("/api/v1/machines");
    this.problem = error?.error ?? "";
    if (!data) return;
    this.machines = data;
    for (const m of data.filter((m) => m.online && !this.seeded.has(m.id))) await this.seed(m.id);
  }

  /** The stream only carries values that changed, so fetch each machine's full set once; else its
   *  numbers stay blank until each happens to change. One with nothing yet is tried next time. */
  private async seed(id: string) {
    const { data } = await api.GET("/api/v1/machines/{id}", { params: { path: { id } } });
    if (!data?.latest.length) return;
    void this.seedCpu(id);
    const values = this.valuesOf(id);
    // values that arrived on the stream meanwhile are newer: keep them
    for (const s of data.latest) if (!values.has(seriesKey(s.id, s.labels))) values.set(seriesKey(s.id, s.labels), s);
    this.levels[id] = Object.fromEntries(data.metrics.map((d) => [d.id, [d.warn, d.crit]]));
    this.seeded.add(id);
    this.refreshCard(id, values);
  }

  /** Fills a card's CPU line with the last few minutes from the host's history. */
  private async seedCpu(id: string) {
    const to = Date.now();
    const query = { metric: "cpu.usage", from: to - LIVE_MS, to };
    const { data } = await api.GET("/api/v1/machines/{id}/history", { params: { path: { id }, query } });
    const s = data?.series.find((s) => !Object.keys(s.labels).length);
    if (!s) return;
    this.recent.seed(id, "cpu.usage", {}, s.points.map((p) => p[0]), s.points.map((p) => p[1]));
    this.tick++;
  }

  private receive(machine: string, ts: number, samples: Sample[]) {
    this.recent.add(machine, ts, samples);
    const values = this.valuesOf(machine);
    for (const s of samples) values.set(seriesKey(s.id, s.labels), s);
    this.refreshCard(machine, values, true);
  }

  private valuesOf(machine: string) {
    let values = this.latest.get(machine);
    if (!values) this.latest.set(machine, (values = new Map()));
    return values;
  }

  private refreshCard(id: string, values: Map<string, Sample>, online = false) {
    const card = this.machines.find((m) => m.id === id);
    if (!card) return;
    card.headline = headline(values);
    if (online) card.online = true;
  }
}

/** The same headline numbers the host computes (core/src/hub/headline.rs). */
function headline(values: Map<string, Sample>): MachineSummary["headline"] {
  const h: MachineSummary["headline"] = { cpu_pct: null, mem_pct: null, hottest_c: null, net_rx: null, net_tx: null };
  for (const s of values.values()) {
    if (s.id === "cpu.usage") h.cpu_pct = s.value;
    else if (s.id === "mem.usage") h.mem_pct = s.value;
    else if (s.id === "thermal.temp") h.hottest_c = Math.max(h.hottest_c ?? -Infinity, s.value);
    else if (s.id === "net.bytes" && s.labels.direction === "tx") h.net_tx = (h.net_tx ?? 0) + s.value;
    else if (s.id === "net.bytes") h.net_rx = (h.net_rx ?? 0) + s.value;
  }
  return h;
}
