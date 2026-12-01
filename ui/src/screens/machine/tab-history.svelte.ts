// A tab's history over a time range, from the host (ADR 0016): one request per metric, refreshed
// every minute while the tab is open. On an agent it comes through its host, like everything else.
import { api, type History } from "../../lib/api";
import { seriesKey } from "../../lib/format";
import type { Series } from "../../lib/recent";

const REFRESH_MS = 60_000;

export class TabHistory {
  /** Each metric's series, by series key. */
  private series = $state.raw<Record<string, Series>>({});
  loading = $state(true);
  error = $state("");
  /** The range last asked for, [from, to] ms. */
  timeframe = $state<[number, number]>([0, 0]);
  /** When the oldest value returned is from; null if there's none in the range at all. */
  since = $state<number | null>(null);

  constructor(
    private machine: string,
    private metrics: string[],
    private ms: number,
  ) {}

  /** Loads now and every minute; returns the function that stops it. */
  start(): () => void {
    this.load();
    const timer = setInterval(() => this.load(), REFRESH_MS);
    return () => clearInterval(timer);
  }

  /** One series' history; empty until it has loaded. */
  get(metric: string, labels: Record<string, string> = {}): Series {
    return this.series[seriesKey(metric, labels)] ?? { t: [], v: [] };
  }

  private async load() {
    const to = Date.now();
    const from = to - this.ms;
    const replies = await Promise.all(
      this.metrics.map((metric) =>
        api.GET("/api/v1/machines/{id}/history", { params: { path: { id: this.machine }, query: { metric, from, to } } }),
      ),
    );
    const failed = replies.find((r) => r.error);
    this.error = failed?.error?.error ?? "";
    const series = Object.fromEntries(replies.flatMap((r, i) => (r.data ? toSeries(this.metrics[i], r.data) : [])));
    const firsts = Object.values(series).flatMap((s) => s.t.slice(0, 1));
    this.series = series;
    this.timeframe = [from, to];
    this.since = firsts.length ? Math.min(...firsts) : null;
    this.loading = false;
  }
}

function toSeries(metric: string, h: History): [string, Series][] {
  return h.series.map((s) => [
    seriesKey(metric, s.labels),
    { t: s.points.map((p) => p[0]), v: s.points.map((p) => p[1]), lo: s.points.map((p) => p[2]), hi: s.points.map((p) => p[3]) },
  ]);
}
