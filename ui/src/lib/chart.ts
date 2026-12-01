// Shared bits for the uPlot charts (Chart, Sparkline).
import type uPlot from "uplot";

/** Fits the scale to the values with some headroom, inside the metric's own bounds (0–100 for
 *  a percentage), so a CPU moving between 5 and 15% shows as movement, not a flat line. */
export function fitRange(min?: number | null, max?: number | null): uPlot.Range.Function {
  return (_u, lo, hi) => {
    if (lo == null || hi == null || !Number.isFinite(lo)) return [min ?? 0, max ?? 1];
    const bounds = min != null && max != null ? max - min : 0;
    const span = Math.max(hi - lo, bounds * 0.1, Math.abs(hi) * 0.1) || 1;
    // values that never go negative (bytes, rates) keep a floor of 0 even without a `min`
    const floor = min ?? (lo >= 0 ? 0 : -Infinity);
    const top = max ?? Infinity;
    // a sliver past a bound, so a line sitting on it (an idle CPU at 0%) isn't clipped by the edge
    const edge = span * 0.04;
    return [Math.max(floor - edge, lo - span * 0.25), Math.min(top + edge, hi + span * 0.25)];
  };
}

/** Canvas can't read CSS variables, so resolve theme colours (light-dark() included) to values.
 *  ponytail: read once at creation; a theme switch reaches charts when the screen next opens. */
export function themeColour(el: HTMLElement, name: string): string {
  const probe = document.createElement("span");
  probe.style.color = `var(${name})`;
  el.appendChild(probe);
  const c = getComputedStyle(probe).color;
  probe.remove();
  return c;
}

/** A fill fading from `colour` at the top of the plot to nothing at the bottom. */
export function fade(colour: string) {
  return (u: uPlot) => {
    const g = u.ctx.createLinearGradient(0, u.bbox.top, 0, u.bbox.top + u.bbox.height);
    g.addColorStop(0, colour);
    g.addColorStop(1, "rgba(0, 0, 0, 0)");
    return g;
  };
}

/** A time for an axis or readout, as precise as the range shown needs: seconds for a few
 *  minutes, the time of day within a couple of days, the date beyond. */
export function timeLabel(t: number, span: number): string {
  const d = new Date(t);
  if (span <= 15 * 60_000) return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  if (span <= 2 * 86_400_000) return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });
  if (span <= 14 * 86_400_000) return d.toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" });
  return d.toLocaleDateString([], { day: "numeric", month: "short" });
}

/** The time of one point under the pointer: to the second today, with the date further back. */
export function pointTime(t: number, span: number): string {
  const d = new Date(t);
  if (span <= 2 * 86_400_000) return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
  return d.toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
}

/** How a tab's charts are drawn: the span they show, and whether live values carry on to now. */
export interface ChartView {
  timeframe?: [number, number];
  extend?: boolean;
  /** Shown over a chart with fewer than two values. */
  empty?: string;
}
