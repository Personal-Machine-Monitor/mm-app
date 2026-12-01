// Recent live values per series, for the live charts: the last 5 minutes, in memory only.
// Longer ranges come from the host's history (ADR 0016).
// ponytail: a capped array per series; fine for a few hundred series.
import type { Sample } from "./api";
import { seriesKey } from "./format";

export const KEEP = 300; // 5 minutes at one value a second

/** A line to draw: times (ms) and values, plus each point's low and high for summaries. */
export interface Series {
  t: number[];
  v: number[];
  lo?: number[];
  hi?: number[];
}

export const EMPTY: Series = { t: [], v: [] };

export class Recent {
  private series = new Map<string, Series>();

  add(machine: string, ts: number, samples: Sample[]): void {
    for (const s of samples) {
      const key = `${machine}|${seriesKey(s.id, s.labels)}`;
      let line = this.series.get(key);
      if (!line) {
        line = { t: [], v: [] };
        this.series.set(key, line);
      }
      line.t.push(ts);
      line.v.push(s.value);
      if (line.t.length > KEEP) {
        line.t.splice(0, line.t.length - KEEP);
        line.v.splice(0, line.v.length - KEEP);
      }
    }
  }

  /** Puts earlier values (from the host's history) in front of what the stream has brought. */
  seed(machine: string, id: string, labels: Record<string, string>, t: number[], v: number[]): void {
    const key = `${machine}|${seriesKey(id, labels)}`;
    const line = this.series.get(key) ?? { t: [], v: [] };
    const before = line.t.length ? t.findIndex((x) => x >= line.t[0]) : -1;
    const n = before === -1 ? t.length : before;
    line.t.unshift(...t.slice(0, n));
    line.v.unshift(...v.slice(0, n));
    this.series.set(key, line);
  }

  get(machine: string, id: string, labels: Record<string, string> = {}): Series {
    return this.series.get(`${machine}|${seriesKey(id, labels)}`) ?? EMPTY;
  }
}
