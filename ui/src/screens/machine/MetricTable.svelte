<script lang="ts">
  // A metric with many values (per core, per disk, per sensor): a row each, with a small line.
  // Clicking a row's name opens its full chart underneath.
  import type { MetricDesc, Sample } from "../../lib/api";
  import type { ChartView } from "../../lib/chart";
  import { fmt, labelText, level, seriesKey } from "../../lib/format";
  import type { Series } from "../../lib/recent";
  import Bar from "../../widgets/Bar.svelte";
  import Chart from "../../widgets/Chart.svelte";
  import Sparkline from "../../widgets/Sparkline.svelte";
  import Tip from "../../widgets/Tip.svelte";

  interface Props {
    desc: MetricDesc;
    rows: Sample[];
    seriesOf: (desc: MetricDesc, labels: Record<string, string>) => Series;
    version: number;
    view: ChartView;
  }
  let { desc, rows, seriesOf, version, view }: Props = $props();

  let open = $state(""); // the series key of the row showing its full chart
  const ranged = $derived(desc.min != null && desc.max != null);
  const toggle = (key: string) => (open = open === key ? "" : key);
</script>

<div class="card">
  <div class="title muted">{desc.title} {#if desc.help}<Tip text={desc.help} label={desc.title} />{/if}</div>
  <table>
    <tbody>
      {#each rows as row (seriesKey(row.id, row.labels))}
        {@const key = seriesKey(row.id, row.labels)}
        {@const label = labelText(row.labels)}
        <tr>
          <td class="label">
            <button aria-expanded={open === key} onclick={() => toggle(key)}>
              <span class="chevron" aria-hidden="true">{open === key ? "▾" : "▸"}</span>{label}
            </button>
          </td>
          <td class="value num level-{level(row.value, desc.warn, desc.crit)}">{fmt(row.value, desc.unit)}</td>
          <td class="bar">
            {#if ranged}
              <Bar value={row.value} min={desc.min ?? 0} max={desc.max ?? 100} warn={desc.warn} crit={desc.crit} label="{desc.title} {label}" />
            {/if}
          </td>
          <td class="spark"><Sparkline data={seriesOf(desc, row.labels)} {version} min={desc.min} max={desc.max} width={140} height={22} /></td>
        </tr>
        {#if open === key}
          <tr class="expanded">
            <td colspan="4"><Chart data={seriesOf(desc, row.labels)} {version} unit={desc.unit} min={desc.min} max={desc.max} height={160} {...view} /></td>
          </tr>
        {/if}
      {:else}
        <tr><td class="muted">waiting for values…</td></tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .card {
    grid-column: 1 / -1;
    display: grid;
    gap: 6px;
    padding: 14px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    box-shadow: var(--shadow);
  }
  .title {
    font-size: 12px;
  }
  table {
    width: 100%;
    border-collapse: collapse;
  }
  td {
    padding: 4px 8px 4px 0;
    vertical-align: middle;
    border-top: 1px solid var(--border);
  }
  tr:first-child td {
    border-top: 0;
  }
  .label {
    width: 40%;
    overflow-wrap: anywhere;
  }
  button {
    display: inline-flex;
    gap: 6px;
    padding: 0;
    border: 0;
    background: none;
    text-align: left;
  }
  button:hover {
    color: var(--accent);
  }
  .chevron {
    width: 1em;
    color: var(--muted);
  }
  .value {
    width: 14%;
    font-weight: 600;
    white-space: nowrap;
  }
  .bar {
    width: 22%;
  }
  .spark {
    width: 140px;
  }
  .expanded td {
    border-top: 0;
    padding: 4px 0 12px;
  }
</style>
