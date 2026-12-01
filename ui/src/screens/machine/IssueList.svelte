<script lang="ts">
  // Everything at a warning or problem level, worst first; each opens its tab.
  import { fmt, labelText, seriesKey } from "../../lib/format";
  import { machineHref } from "../../lib/route";
  import { scriptOf } from "./groups";
  import type { Issue } from "./live-machine.svelte";

  let { id, issues }: { id: string; issues: Issue[] } = $props();
</script>

{#if issues.length}
  <section aria-label="Needs attention">
    {#each issues as i (i.group + seriesKey(i.sample.id, i.sample.labels))}
      <a class="level-{i.level}" href={machineHref(id, i.group, undefined, scriptOf(i.desc.id))}>
        <span class="dot {i.level}"></span>
        {i.desc.title}{#if i.desc.labels.length} · {labelText(i.sample.labels)}{/if}:
        <strong class="num">{fmt(i.sample.value, i.desc.unit)}</strong>
      </a>
    {/each}
  </section>
{/if}

<style>
  section {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-bottom: 16px;
  }
  a {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 4px 10px;
    border: 1px solid currentColor;
    border-radius: 999px;
    font-size: 13px;
    text-decoration: none;
  }
  .dot.warn {
    background: var(--warn);
  }
  .dot.bad {
    background: var(--bad);
  }
</style>
