<script lang="ts">
  // This machine's own scripts ([[exec]] in config.toml) and how each is doing. Read-only on
  // purpose: scripts run with mm-core's rights, so they're only added by editing the config file
  // on the machine (docs/collectors.md). Refreshed every 15 s.
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import type { components } from "../../lib/api.d";

  type Script = components["schemas"]["ExecStatus"];

  let scripts = $state<Script[]>([]);
  let loaded = $state(false);
  let error = $state("");

  async function load() {
    const { data } = await api.GET("/api/v1/self/exec");
    if (data) {
      scripts = data;
      error = "";
    } else error = "Couldn't read this machine's scripts.";
    loaded = true;
  }

  onMount(() => {
    void load();
    const timer = setInterval(load, 15_000);
    return () => clearInterval(timer);
  });

  function ago(ms?: number | null) {
    if (ms == null) return "never";
    const s = Math.max(0, Math.round((Date.now() - ms) / 1000));
    return s < 90 ? `${s} s ago` : s < 5400 ? `${Math.round(s / 60)} min ago` : `${Math.round(s / 3600)} h ago`;
  }

  const STATE: Record<string, string> = { ok: "Working", failing: "Last run failed", blocked: "Not run", starting: "Starting" };
</script>

<section class="panel">
  <h2 class="sr-only">My scripts</h2>
  <p class="hint muted">
    Your own scripts, run on a timer, whose results show on this machine's My scripts tab, one sub-tab each. They're
    added in this machine's <code>config.toml</code> as <code>[[exec]]</code>, by hand, because they run with mm-core's rights: see
    <code>docs/collectors.md</code> and the examples in <code>examples/exec</code>. Same as <code>mm-core exec</code>; try one first with
    <code>mm-core exec test &lt;script&gt;</code>. The <a href="#/settings/script-editor">Script editor</a> helps write one and gives
    the commands to put it on a machine.
  </p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if loaded && !scripts.length && !error}
    <p class="muted">No scripts on this machine.</p>
  {/if}
  <ul class="scripts">
    {#each scripts as s (s.name)}
      <li>
        <div class="top">
          <strong>{s.name}</strong>
          <span class="state state-{s.state}">{STATE[s.state] ?? s.state}</span>
        </div>
        <code class="cmd">{s.command.join(" ")}</code>
        <div class="muted small">
          Every {s.interval_s} s, stopped after {s.timeout_s} s · last run {ago(s.last_run_ms)} · last good run {ago(s.last_ok_ms)}
        </div>
        {#if s.error}<p class="error small">{s.error}</p>{/if}
        {#if s.metrics.length}<div class="muted small">Metrics: {s.metrics.join(", ")}</div>{/if}
      </li>
    {/each}
  </ul>
</section>

<style>
  .scripts {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .scripts li {
    padding: 10px 0;
    border-top: 1px solid var(--border);
  }
  .top {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .cmd {
    display: block;
    margin: 4px 0;
    overflow-wrap: anywhere;
  }
  .small {
    font-size: 12px;
    margin: 2px 0;
  }
  .state {
    font-size: 12px;
  }
  .state-ok {
    color: var(--good);
  }
  .state-failing,
  .state-blocked {
    color: var(--bad);
  }
</style>
