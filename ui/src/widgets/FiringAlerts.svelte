<script lang="ts">
  // The alerts going on now (the host's rules), then values shown red now or in the last hour,
  // with how often they went red; checked every 15 s. Nothing shows when there are none, or no
  // host to ask. A closed alert stays hidden, in this browser, until it ends and starts again (a
  // new start is a new key): for a red value, until it has stayed clear for an hour.
  import { onMount } from "svelte";
  import { api, type Firing, type Red } from "../lib/api";
  import { machineHref } from "../lib/route";

  type Item = { key: string; machine: string; name: string; title: string; severity: string; note: string };

  const STORE = "mm.closedAlerts";
  let items = $state<Item[]>([]);
  let closed = $state<string[]>(read());
  const shown = $derived(items.filter((i) => !closed.includes(i.key)));

  const ofRule = (f: Firing): Item => ({ ...f, key: `${f.rule}/${f.machine}/${f.since_ms}`, note: `for ${ago(f.since_ms)}` });
  const ofRed = (r: Red): Item => ({
    ...r,
    key: `red/${r.machine}/${r.title}/${r.since_ms}`,
    note: `${r.count}× in the last hour · ${r.now ? "red now" : `last red ${ago(r.last_ms)} ago`}`,
  });

  function read(): string[] {
    try {
      const v = JSON.parse(localStorage.getItem(STORE) ?? "[]");
      return Array.isArray(v) ? v.filter((k) => typeof k === "string") : [];
    } catch {
      return [];
    }
  }

  function remember(keys: string[]) {
    closed = keys;
    try {
      localStorage.setItem(STORE, JSON.stringify(keys));
    } catch {
      // private window or storage blocked: closed until the page reloads
    }
  }

  async function load() {
    const { data } = await api.GET("/api/v1/alerts");
    if (!data) return;
    items = [...data.firing.map(ofRule), ...(data.red ?? []).map(ofRed)];
    // forget alerts that have ended, so the list doesn't grow
    const live = new Set(items.map((i) => i.key));
    if (closed.some((k) => !live.has(k))) remember(closed.filter((k) => live.has(k)));
  }

  onMount(() => {
    void load();
    const timer = setInterval(load, 15_000);
    return () => clearInterval(timer);
  });

  function ago(ms: number) {
    const min = Math.max(1, Math.round((Date.now() - ms) / 60_000));
    return min < 90 ? `${min} min` : `${Math.round(min / 60)} h`;
  }
</script>

{#if shown.length}
  <section class="panel alerts" aria-label="Alerts">
    <div class="head">
      <h2>{shown.length} alert{shown.length === 1 ? "" : "s"}</h2>
      <button class="x" title="Close all" aria-label="Close all alerts" onclick={() => remember([...closed, ...shown.map((i) => i.key)])}>✕</button>
    </div>
    <ul>
      {#each shown as i (i.key)}
        <li class="sev-{i.severity}">
          <span><a href={machineHref(i.machine)}>{i.name}</a>: {i.title} <span class="muted">· {i.note}</span></span>
          <button class="x" title="Close" aria-label="Close alert: {i.name}, {i.title}" onclick={() => remember([...closed, i.key])}>✕</button>
        </li>
      {/each}
    </ul>
  </section>
{/if}

<style>
  .alerts {
    margin-bottom: 16px;
    border-left: 3px solid var(--warn);
  }
  .head,
  li {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  h2 {
    margin: 0 0 6px;
    font-size: 14px;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    padding: 2px 0;
  }
  .x {
    flex: none;
    border: none;
    background: none;
    color: var(--muted);
    padding: 2px 6px;
    cursor: pointer;
    line-height: 1;
  }
  .x:hover {
    color: inherit;
  }
  .sev-error,
  .sev-critical {
    color: var(--bad);
  }
</style>
