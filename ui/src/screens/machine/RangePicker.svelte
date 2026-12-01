<script lang="ts">
  // Live, or how far back the charts go. Each choice is a link, so the URL keeps it.
  import { RANGES } from "../../lib/ranges";
  import { machineHref } from "../../lib/route";

  let { id, group, current, script }: { id: string; group: string; current: string; script?: string } = $props();
</script>

<nav aria-label="Time range">
  {#each RANGES as range (range.key)}
    <a href={machineHref(id, group, range.key, script)} aria-current={range.key === current ? "page" : undefined}>{range.label}</a>
  {/each}
</nav>

<style>
  nav {
    display: inline-flex;
    padding: 2px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--surface);
  }
  a {
    padding: 3px 10px;
    border-radius: 6px;
    color: var(--muted);
    text-decoration: none;
  }
  a:hover {
    color: var(--text);
  }
  a[aria-current="page"] {
    color: var(--text);
    background: var(--accent-soft);
    font-weight: 600;
  }
</style>
