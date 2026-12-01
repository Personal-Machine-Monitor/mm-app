// One machine's live state: its details (polled for online state), its latest values and recent
// values (from the stream), and what's at a warning level. While it runs, the machine is live.
import { api, type MachineDetail, type MetricDesc, type Sample } from "../../lib/api";
import { labelText, level, seriesKey } from "../../lib/format";
import { Recent } from "../../lib/recent";
import { openStream } from "../../lib/stream";
import { groupMetrics } from "./groups";

export interface Issue {
  group: string;
  desc: MetricDesc;
  sample: Sample;
  level: "warn" | "bad";
}

export class LiveMachine {
  detail = $state<MachineDetail | null>(null);
  /** This host doesn't know the machine (404). */
  missing = $state(false);
  /** "can't reach web1", on an agent viewing through its host. */
  problem = $state("");
  /** Bumped as values arrive, so live charts redraw. */
  tick = $state(0);
  /** The time, every second: live charts keep moving even when no values arrive. */
  now = $state(Date.now());
  recent = new Recent();
  private latest = $state<Record<string, Sample>>({});
  private seeded = new Set<string>();

  /** The metrics in tab order: [group, its metrics]. */
  groups = $derived(groupMetrics(this.detail?.metrics ?? []));

  /** Everything at a warning or problem level right now, worst first. */
  issues = $derived(
    this.groups
      .flatMap(([group, descs]) =>
        descs.flatMap((desc) => this.rows(desc).map((sample) => ({ group, desc, sample, level: level(sample.value, desc.warn, desc.crit) }))),
      )
      .filter((i): i is Issue => i.level !== "ok")
      .sort((a, b) => (a.level === b.level ? 0 : a.level === "bad" ? -1 : 1)),
  );

  constructor(readonly id: string) {}

  /** Starts polling and streaming; returns the function that stops both. */
  start(): () => void {
    this.load();
    const poll = setInterval(() => this.load(), 10_000); // online state
    const clock = setInterval(() => (this.now = Date.now()), 1000);
    const stop = openStream([this.id], (updates) => {
      for (const u of updates) {
        this.recent.add(u.machine, u.ts, u.samples);
        for (const s of u.samples) this.latest[seriesKey(s.id, s.labels)] = s;
      }
      this.tick++;
    });
    return () => {
      clearInterval(poll);
      clearInterval(clock);
      stop();
    };
  }

  /** Fills the live charts of these metrics with the last few minutes from the host's history,
   *  so a tab opens with a line instead of an empty chart. Once per metric. */
  async seed(metrics: string[], ms: number) {
    const to = Date.now();
    const fresh = metrics.filter((m) => !this.seeded.has(m));
    fresh.forEach((m) => this.seeded.add(m));
    const replies = await Promise.all(
      fresh.map((metric) => api.GET("/api/v1/machines/{id}/history", { params: { path: { id: this.id }, query: { metric, from: to - ms, to } } })),
    );
    replies.forEach((r, i) => {
      for (const s of r.data?.series ?? []) {
        this.recent.seed(this.id, fresh[i], s.labels, s.points.map((p) => p[0]), s.points.map((p) => p[1]));
      }
    });
    this.tick++;
  }

  /** A metric's current values, one per series (one per core, per disk…), in a natural order. */
  rows(desc: MetricDesc): Sample[] {
    return Object.values(this.latest)
      .filter((s) => s.id === desc.id)
      .sort((a, b) => labelText(a.labels).localeCompare(labelText(b.labels), undefined, { numeric: true }));
  }

  /** The worst level in a group, for its tab. */
  worst(group: string): "ok" | "warn" | "bad" {
    const mine = this.issues.filter((i) => i.group === group);
    return mine.some((i) => i.level === "bad") ? "bad" : mine.length ? "warn" : "ok";
  }

  private async load() {
    const { data, error, response } = await api.GET("/api/v1/machines/{id}", { params: { path: { id: this.id } } });
    this.missing = response.status === 404;
    this.problem = this.missing ? "" : (error?.error ?? "");
    if (!data) return;
    this.detail = data;
    if (!Object.keys(this.latest).length) this.latest = Object.fromEntries(data.latest.map((s) => [seriesKey(s.id, s.labels), s]));
  }
}
