<script lang="ts">
  // A readable line chart (uPlot): a time axis, a value axis in the metric's unit, and the exact
  // value and time under the pointer. History summaries also shade each point's low to high.
  import { untrack } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import uPlot from "uplot";
  import "uplot/dist/uPlot.min.css";
  import { fade, fitRange, pointTime, themeColour, timeLabel } from "../lib/chart";
  import { fmt } from "../lib/format";
  import type { Series } from "../lib/recent";

  interface Props {
    data: Series;
    /** Bumped when `data` changes in place (live values are added to the same arrays). */
    version?: number;
    unit: string;
    min?: number | null;
    max?: number | null;
    height?: number;
    /** The time span to show, [from, to] ms: the whole range asked for, so missing time shows as
     *  empty space rather than the line being stretched to fill the chart. */
    timeframe?: [number, number];
    /** Live: draw the last value on to the timeframe's end. Agents only send a value when it moves
     *  (ADR 0004), so no news means the same value, not a gap. */
    extend?: boolean;
    /** Shown over the chart until it has two values. */
    empty?: string;
  }
  let { data, version = 0, unit, min, max, height = 120, timeframe, extend = false, empty = "Collecting values…" }: Props = $props();

  let plot: uPlot | undefined;
  let shown: [number, number] | undefined; // the x range uPlot draws; set on each redraw
  let hover = $state<{ t: number; v: number; lo: number; hi: number } | null>(null);
  const count = $derived.by(() => (void version, data.t.length));
  const span = $derived.by(() => {
    void version;
    if (timeframe) return timeframe[1] - timeframe[0];
    return data.t.length > 1 ? data.t[data.t.length - 1] - data.t[0] : 0;
  });

  // Always four columns (time, value, high, low): live values have no range, so their band is flat.
  function columns(): uPlot.AlignedData {
    const cols = [data.t.slice(), data.v.slice(), (data.hi ?? data.v).slice(), (data.lo ?? data.v).slice()];
    const last = data.t.length - 1;
    if (extend && timeframe && last >= 0 && timeframe[1] > data.t[last]) {
      cols[0].push(timeframe[1]);
      for (const c of cols.slice(1)) c.push(c[last]);
    }
    return cols as uPlot.AlignedData;
  }

  // "10%" reads better than "10.0%" on an axis
  const tick = (v: number) => fmt(v, unit).replace(/\.0(?!\d)/, "");

  function options(el: HTMLElement): uPlot.Options {
    const line = themeColour(el, "--accent");
    const soft = themeColour(el, "--accent-soft");
    const axis = {
      stroke: themeColour(el, "--muted"),
      font: `11px ${getComputedStyle(el).fontFamily}`,
      size: 28,
      gap: 4,
      grid: { stroke: themeColour(el, "--border"), width: 1 },
      ticks: { show: false },
    };
    // temperatures read in whole degrees, so fractional ticks would repeat ("1°C, 1°C, 0°C")
    const wholeTicks = unit === "Cel" ? { incrs: [1, 2, 5, 10, 20, 50, 100] } : {};
    // the low and high lines only bound the shading; uPlot skips bands between hidden series
    const bound = { stroke: "transparent", width: 0, points: { show: false } };
    return {
      width: el.clientWidth,
      height,
      ms: 1, // mm-core's timestamps are milliseconds
      legend: { show: false },
      cursor: { y: false, points: { size: 7, fill: line }, drag: { x: false, y: false } },
      select: { show: false, left: 0, top: 0, width: 0, height: 0 },
      scales: { x: { range: (_u, lo, hi) => shown ?? [lo, hi] }, y: { range: fitRange(min, max) } },
      axes: [
        { ...axis, space: 80, grid: { show: false }, values: (u, ts) => ts.map((t) => timeLabel(t, (u.scales.x.max ?? 0) - (u.scales.x.min ?? 0))) },
        { ...axis, size: 62, space: 30, ...wholeTicks, values: (_u, vs) => vs.map(tick) },
      ],
      series: [
        {},
        { stroke: line, width: 2, fill: fade(soft), paths: uPlot.paths.spline!(), points: { size: 6, fill: line } },
        bound,
        bound,
      ],
      bands: [{ series: [2, 3], fill: soft }],
      hooks: { setCursor: [(u) => (hover = pointAt(u))] },
    };
  }

  function pointAt(u: uPlot) {
    const i = u.cursor.idx;
    const v = i == null ? null : u.data[1][i];
    if (i == null || v == null) return null;
    return { t: u.data[0][i], v, hi: u.data[2][i] ?? v, lo: u.data[3][i] ?? v };
  }

  // Built once: settings are read untracked, so a parent refreshing doesn't rebuild the chart.
  const build: Attachment<HTMLDivElement> = (el) =>
    untrack(() => {
      shown = timeframe;
      plot = new uPlot(options(el), columns(), el);
      const resize = new ResizeObserver(() => plot?.setSize({ width: el.clientWidth, height }));
      resize.observe(el);
      return () => {
        resize.disconnect();
        plot?.destroy();
      };
    });

  // Redrawn whenever the values change.
  const redraw: Attachment = () => {
    void version;
    shown = timeframe;
    plot?.setData(columns());
  };
</script>

<div class="chart">
  {#if count < 2}
    <!-- temperatures are read once a minute, so their line takes a while to start -->
    <div class="waiting muted">{empty}</div>
  {/if}
  {#if hover}
    <div class="readout">
      <strong class="num">{fmt(hover.v, unit)}</strong>
      {#if hover.lo !== hover.hi}<span class="muted num">({fmt(hover.lo, unit)} – {fmt(hover.hi, unit)})</span>{/if}
      <span class="muted">{pointTime(hover.t, span)}</span>
    </div>
  {/if}
  <div {@attach build} {@attach redraw} aria-hidden="true"></div>
</div>

<style>
  .chart {
    position: relative;
    line-height: 0;
  }
  .waiting {
    position: absolute;
    inset: 0 0 28px 62px;
    display: grid;
    place-items: center;
    font-size: 12px;
    line-height: 1.4;
    pointer-events: none;
  }
  .readout {
    position: absolute;
    top: 0;
    right: 4px;
    z-index: 1;
    padding: 2px 6px;
    border-radius: 4px;
    background: var(--surface);
    font-size: 12px;
    line-height: 1.4;
    pointer-events: none;
  }
</style>
