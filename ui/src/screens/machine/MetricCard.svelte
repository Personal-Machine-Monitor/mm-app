<script lang="ts">
  // A metric with one value: the value now, a bar if it has a known range, and its chart.
  import type { MetricDesc, Sample } from "../../lib/api";
  import type { ChartView } from "../../lib/chart";
  import { fmt, labelText, level } from "../../lib/format";
  import type { Series } from "../../lib/recent";
  import Bar from "../../widgets/Bar.svelte";
  import Chart from "../../widgets/Chart.svelte";
  import Tip from "../../widgets/Tip.svelte";

  let { desc, sample, series, version, view }: { desc: MetricDesc; sample?: Sample; series: Series; version: number; view: ChartView } = $props();

  const ranged = $derived(desc.min != null && desc.max != null);
</script>

<div class="card">
  <div class="title muted">
    {desc.title}{#if sample && desc.labels.length} · {labelText(sample.labels)}{/if}
    {#if desc.help}<Tip text={desc.help} label={desc.title} />{/if}
  </div>
  <div class="value num level-{level(sample?.value, desc.warn, desc.crit)}">{fmt(sample?.value, desc.unit)}</div>
  {#if ranged}
    <Bar value={sample?.value} min={desc.min ?? 0} max={desc.max ?? 100} warn={desc.warn} crit={desc.crit} label={desc.title} />
  {/if}
  <Chart data={series} {version} unit={desc.unit} min={desc.min} max={desc.max} {...view} />
</div>

<style>
  .card {
    display: grid;
    gap: 6px;
    align-content: start;
    padding: 14px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    box-shadow: var(--shadow);
  }
  .title {
    font-size: 12px;
  }
  .value {
    font-size: 20px;
    font-weight: 600;
  }
</style>
