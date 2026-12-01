<script lang="ts">
  // One tab's metrics. Live shows the last few minutes from the stream; a longer range shows the
  // host's history, with each point's low to high shaded.
  import type { MetricDesc } from "../../lib/api";
  import type { ChartView } from "../../lib/chart";
  import { duration } from "../../lib/format";
  import { LIVE_MS, type Range } from "../../lib/ranges";
  import { machineHref } from "../../lib/route";
  import Tabs from "../../widgets/Tabs.svelte";
  import { groupTitle, scriptNames, scriptOf } from "./groups";
  import { TabHistory } from "./tab-history.svelte";
  import type { LiveMachine } from "./live-machine.svelte";
  import MetricCard from "./MetricCard.svelte";
  import MetricTable from "./MetricTable.svelte";
  import RangePicker from "./RangePicker.svelte";
  import TextCard from "./TextCard.svelte";

  let {
    live,
    group,
    descs: all,
    range,
    script,
  }: { live: LiveMachine; group: string; descs: MetricDesc[]; range: Range; script?: string } = $props();

  // My scripts: one sub-tab per script, showing that script's metrics (the first if the URL names none)
  const scripts = $derived(group === "scripts" ? scriptNames(all) : []);
  const shown = $derived(scripts.includes(script ?? "") ? script : scripts[0]);
  const descs = $derived(shown ? all.filter((d) => scriptOf(d.id) === shown) : all);

  // as text, so details refreshing (every 10 s, as new objects) doesn't count as a change
  const charted = $derived(descs.filter((d) => d.kind !== "info" && d.kind !== "state").map((d) => d.id).join(","));
  const history = $derived(range.ms && charted ? new TabHistory(live.id, charted.split(","), range.ms) : null);
  // another tab or range starts its own loading (and stops the last one's); live fills its charts
  // with the last few minutes, so they don't start empty
  $effect(() => (history ? history.start() : void live.seed(charted ? charted.split(",") : [], LIVE_MS)));

  /** The line for one series: history when a range is chosen, else recent live values. */
  const seriesOf = (desc: MetricDesc, labels: Record<string, string> = {}) =>
    history ? history.get(desc.id, labels) : live.recent.get(live.id, desc.id, labels);
  // live values are added in place, so live charts need telling; history arrives as new values
  const version = $derived(history ? 0 : live.tick);

  const view = $derived<ChartView>(
    history
      ? { timeframe: history.timeframe[1] ? history.timeframe : undefined, empty: history.loading ? "Loading…" : "Nothing stored for this time" }
      : { timeframe: [live.now - LIVE_MS, live.now], extend: true },
  );

  /** Less stored than the range asks for: say so, rather than let the chart suggest otherwise. */
  const shortfall = $derived.by(() => {
    if (!history || history.loading) return "";
    const [from, to] = history.timeframe;
    if (history.since == null) return "No history is stored for this time yet.";
    const slack = Math.max(10 * 60_000, (to - from) * 0.02);
    if (history.since - from <= slack) return "";
    const since = new Date(history.since).toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
    return `Only ${duration((to - history.since) / 1000)} of history is stored so far: it starts ${since}.`;
  });
</script>

<section>
  {#if scripts.length}
    <Tabs
      label="Scripts"
      tabs={scripts.map((s) => ({ href: machineHref(live.id, group, range.key, s), label: s, current: s === shown }))}
    />
  {/if}
  <div class="title-row">
    <h2 class="sr-only">{groupTitle(group)}</h2>
    <RangePicker id={live.id} {group} current={range.key} script={shown} />
    {#if history?.loading}<span class="muted">Loading history…</span>{/if}
  </div>
  {#if history?.error}<p class="error" role="alert">{history.error}</p>{/if}
  {#if shortfall}<p class="shortfall" role="status">{shortfall}</p>{/if}

  <div class="metrics">
    {#each descs as desc (desc.id)}
      {@const rows = live.rows(desc)}
      {#if desc.kind === "info" || desc.kind === "state"}
        <TextCard {desc} {rows} />
      {:else if desc.labels.length === 0 || rows.length === 1}
        <!-- one series (also a labelled metric with a single value, like one disk): a card -->
        <MetricCard {desc} sample={rows[0]} series={seriesOf(desc, rows[0]?.labels)} {version} {view} />
      {:else}
        <MetricTable {desc} {rows} {seriesOf} {version} {view} />
      {/if}
    {/each}
  </div>
</section>

<style>
  section {
    margin-bottom: 24px;
  }
  .title-row {
    display: flex;
    align-items: center;
    gap: 12px;
    margin-bottom: 12px;
    font-size: 13px;
  }
  .shortfall {
    margin: 0 0 12px;
    padding: 8px 12px;
    border: 1px solid var(--border);
    border-left: 3px solid var(--accent);
    border-radius: 6px;
    background: var(--surface);
    font-size: 13px;
  }
  .metrics {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(272px, 1fr));
    gap: 12px;
  }
</style>
