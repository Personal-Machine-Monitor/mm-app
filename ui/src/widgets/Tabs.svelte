<script lang="ts">
  // A row of tabs. Each is a link, so the URL keeps the open tab and Back works.
  export interface Tab {
    href: string;
    label: string;
    current: boolean;
    /** A dot when something in the tab needs a look. */
    mark?: "warn" | "bad";
  }

  let { tabs, label }: { tabs: Tab[]; label: string } = $props();
</script>

<nav aria-label={label}>
  {#each tabs as tab (tab.href)}
    <a href={tab.href} aria-current={tab.current ? "page" : undefined}>
      {tab.label}
      {#if tab.mark}<span class="dot {tab.mark}" title={tab.mark === "bad" ? "problem" : "warning"}></span>{/if}
    </a>
  {/each}
</nav>

<style>
  nav {
    display: flex;
    flex-wrap: wrap;
    gap: 2px;
    margin-bottom: 16px;
    border-bottom: 1px solid var(--border);
  }
  a {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 8px 14px;
    margin-bottom: -1px;
    border-bottom: 2px solid transparent;
    color: var(--muted);
    text-decoration: none;
  }
  a:hover {
    color: var(--text);
  }
  a[aria-current="page"] {
    color: var(--text);
    border-bottom-color: var(--accent);
    font-weight: 600;
  }
  .dot.warn {
    background: var(--warn);
  }
  .dot.bad {
    background: var(--bad);
  }
</style>
