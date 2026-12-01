<script lang="ts">
  // A metric that's text or a state (kernel version, power source…), not a number to chart.
  import type { MetricDesc, Sample } from "../../lib/api";
  import { labelText, seriesKey } from "../../lib/format";
  import Tip from "../../widgets/Tip.svelte";

  let { desc, rows }: { desc: MetricDesc; rows: Sample[] } = $props();
</script>

<div class="card">
  <div class="title muted">{desc.title} {#if desc.help}<Tip text={desc.help} label={desc.title} />{/if}</div>
  {#each rows as row (seriesKey(row.id, row.labels))}
    <div>
      {#if desc.kind === "state"}<span class="badge">{row.text}</span>{:else}{row.text}{/if}
      <span class="muted">{labelText(row.labels)}</span>
    </div>
  {/each}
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
</style>
