<script lang="ts">
  // A small line of recent values (uPlot). Decorative: the number beside it carries the meaning.
  import { untrack } from "svelte";
  import type { Attachment } from "svelte/attachments";
  import uPlot from "uplot";
  import "uplot/dist/uPlot.min.css";
  import { fade, fitRange, themeColour } from "../lib/chart";
  import type { Series } from "../lib/recent";

  interface Props {
    data: Series;
    /** Bumped when `data` changes in place (live values are added to the same arrays). */
    version?: number;
    width?: number;
    height?: number;
    min?: number | null;
    max?: number | null;
    /** The span to show; the last value carries on to its end (no news means no change). */
    timeframe?: [number, number];
  }
  let { data, version = 0, width = 120, height = 28, min, max, timeframe }: Props = $props();

  function columns(): uPlot.AlignedData {
    const t = data.t.slice();
    const v = data.v.slice();
    if (timeframe && t.length && timeframe[1] > t[t.length - 1]) {
      t.push(timeframe[1]);
      v.push(v[v.length - 1]);
    }
    return [t, v];
  }

  let plot: uPlot | undefined;

  // Built once: settings are read untracked, so a parent refreshing doesn't rebuild it.
  const build: Attachment<HTMLDivElement> = (el) =>
    untrack(() => {
      const stroke = themeColour(el, "--accent");
      plot = new uPlot(
        {
          width,
          height,
          cursor: { show: false },
          legend: { show: false },
          select: { show: false, left: 0, top: 0, width: 0, height: 0 },
          axes: [{ show: false }, { show: false }],
          scales: { x: { time: false, range: (_u, lo, hi) => timeframe ?? [lo, hi] }, y: { range: fitRange(min, max) } },
          series: [{}, { stroke, fill: fade(themeColour(el, "--accent-soft")), width: 1.5, paths: uPlot.paths.spline!(), points: { size: 3, fill: stroke } }],
        },
        columns(),
        el,
      );
      return () => plot?.destroy();
    });

  // Redrawn whenever the values change.
  const redraw: Attachment = () => {
    void version;
    void timeframe;
    plot?.setData(columns());
  };
</script>

<div class="spark" {@attach build} {@attach redraw} aria-hidden="true"></div>

<style>
  .spark {
    line-height: 0;
  }
</style>
