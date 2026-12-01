<script lang="ts">
  // Make a whole config.toml for any machine, and paste it there with the commands below. Nothing
  // here changes a machine. It can start from this machine's settings; kept in this browser.
  import { untrack } from "svelte";
  import { api, type SelfInfo } from "../../lib/api";
  import {
    COLLECTORS,
    COLLECTOR_LABEL,
    OS_LABEL,
    configPath,
    configProblem,
    configToml,
    draftProblem,
    execOf,
    installConfig,
    keep,
    load,
    newConfig,
    saveFile,
    type ConfigForm,
    type Draft,
    type Os,
  } from "../../lib/setup";
  import CopyBlock from "../../widgets/CopyBlock.svelte";

  let { me }: { me: SelfInfo } = $props();

  const myOs = $derived((["macos", "linux", "windows"].includes(me.os) ? me.os : "linux") as Os);
  const KEY = "mm.config";

  // the OS of the machine it's made for starts as this one's
  let f = $state<ConfigForm>(load(KEY, untrack(() => newConfig(myOs))));
  let drafts = $state<Draft[]>(load("mm.scripts", []));
  let adding = $state(0);
  let status = $state("");
  let error = $state("");
  $effect(() => keep(KEY, f));

  /** What this machine has now, as far as the API tells (not discovery or collector overrides). */
  async function fromThisMachine() {
    error = status = "";
    const hosts = me.role !== "agent";
    const [os, sl, ex, al, hi, dk] = await Promise.all([
      api.GET("/api/v1/self/os-events"),
      api.GET("/api/v1/self/syslog"),
      api.GET("/api/v1/self/exec"),
      hosts ? api.GET("/api/v1/alerts") : Promise.resolve({ data: undefined }),
      hosts ? api.GET("/api/v1/history") : Promise.resolve({ data: undefined }),
      api.GET("/api/v1/self/disks"),
    ]);
    if (!os.data || !sl.data || !ex.data) {
      error = "Couldn't read this machine's settings.";
      return;
    }
    const next = newConfig(myOs);
    // a Mac's user name, from its own scripts' paths
    next.user = ex.data.map((s) => s.command.join(" ").match(/^\/Users\/([^/]+)\//)?.[1]).find(Boolean) ?? f.user;
    next.role = me.role;
    next.name = me.name;
    next.dashboard = me.dashboard;
    next.os_events = os.data.enabled;
    next.os_event_processes = os.data.processes.join(", ");
    next.syslog = sl.data.enabled;
    next.ignore_disks = (dk.data?.ignored ?? []).join("\n");
    next.exec = ex.data.map((s) => ({ name: s.name, command: s.command, interval_s: s.interval_s, timeout_s: s.timeout_s }));
    if (al.data) next.alerts = al.data.rules;
    if (hi.data) next.history_days = hi.data.keep_days;
    f = next;
    status = `Started from ${me.name}. Discovery and per-collector settings aren't shown by mm-core, so they start at their defaults.`;
  }

  function fresh() {
    f = newConfig(f.os);
    status = error = "";
  }

  function addScript() {
    const d = ready[adding];
    if (!d) return;
    f.exec = [...f.exec.filter((e) => e.name !== d.name), execOf({ ...d, os: f.os }, f.user)];
  }

  const hosts = $derived(f.role !== "agent");
  const problem = $derived(configProblem(f));
  // only scripts mm-core would take
  const ready = $derived(drafts.filter((d) => !draftProblem(d)));
  const text = $derived(configToml(f));
  const needsUser = $derived(f.os === "macos" && !f.user.trim() && f.exec.some((e) => e.command.some((c) => c.includes("YOUR-NAME"))));
</script>

<section class="panel">
  <h2 class="sr-only">Make a config</h2>
  <p class="hint muted">
    Make a whole <code>config.toml</code> for any machine, then paste the commands below on that machine. Nothing here
    changes a machine. The commands keep the old file as <code>config.toml.bak</code>; anything not on this page goes back
    to its default. Kept in this browser. To change this machine's own file, choose <strong>Edit Config File…</strong>
    from the menu bar icon's menu.
  </p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if status}<p class="success" role="status">{status}</p>{/if}
  <div class="row">
    <button onclick={fromThisMachine}>Start from {me.name}</button>
    <button onclick={fresh}>Start from defaults</button>
  </div>
</section>

<section class="panel">
  <h2>The machine</h2>
  <div class="fields">
    <label for="c-os">For</label>
    <select id="c-os" bind:value={f.os}>
      {#each Object.entries(OS_LABEL) as [k, v] (k)}<option value={k}>{v}</option>{/each}
    </select>
    {#if f.os === "macos"}
      <label for="c-user">Mac user name</label>
      <input id="c-user" placeholder="the output of whoami" bind:value={f.user} />
    {/if}
    <label for="c-name">Name</label>
    <input id="c-name" placeholder="its hostname if empty" maxlength="64" bind:value={f.name} />
    <label for="c-role">Role</label>
    <select id="c-role" bind:value={f.role}>
      <option value="agent">Agent: reports to its hosts</option>
      <option value="host">Host: keeps the fleet view</option>
      <option value="both">Both: a host that also reports</option>
    </select>
    {#if hosts}
      <label for="c-days">Keep history for</label>
      <span><input id="c-days" class="num" type="number" min="1" max="3650" bind:value={f.history_days} /> days</span>
    {/if}
  </div>
  <label class="choice"><input type="checkbox" bind:checked={f.discovery} /> Find and be found on the network (mDNS)</label>
  <label class="choice"><input type="checkbox" bind:checked={f.dashboard} /> Let browsers open the dashboard (the desktop app always can)</label>
  <label class="choice"><input type="checkbox" bind:checked={f.os_events} /> Send OS log errors as events</label>
  {#if f.os === "macos"}
    <div class="fields indent">
      <label for="c-procs">macOS processes</label>
      <input id="c-procs" placeholder="backupd" bind:value={f.os_event_processes} />
    </div>
  {/if}
  <label class="choice"><input type="checkbox" bind:checked={f.syslog} /> Accept syslog from programs on that machine</label>
  <div class="fields">
    <label for="c-disks">Disks to ignore</label>
    <textarea id="c-disks" rows="2" placeholder={f.os === "windows" ? "D:\\" : "/Volumes/Backup"} bind:value={f.ignore_disks}></textarea>
  </div>
  <p class="hint muted">One per line, where each is mounted. Not reported at all: for a backup disk that's meant to be nearly full.</p>
  {#if hosts}
    <p class="hint muted">
      Alert rules: {f.alerts ? `${f.alerts.length} carried over from ${me.name}` : "mm-core's defaults"}. Change them in
      that machine's Settings → Alerts afterwards.
    </p>
  {/if}
</section>

<section class="panel">
  <h2>What it collects</h2>
  <p class="hint muted">Leave "every" empty for the usual rate.</p>
  <div class="collectors">
    {#each COLLECTORS as c (c)}
      <label class="choice"><input type="checkbox" bind:checked={f.collectors[c].enabled} /> {COLLECTOR_LABEL[c]}</label>
      <span>
        <label for="c-{c}" class="muted small">every</label>
        <input id="c-{c}" class="num" type="number" min="1" placeholder="usual" disabled={!f.collectors[c].enabled} bind:value={f.collectors[c].interval_s} />
        <span class="muted small">s</span>
      </span>
    {/each}
  </div>
</section>

<section class="panel">
  <h2>Scripts</h2>
  {#if f.exec.length}
    <ul class="scripts">
      {#each f.exec as e (e.name)}
        <li>
          <div><strong>{e.name}</strong> <span class="muted small">every {e.interval_s} s</span></div>
          <code class="cmd">{e.command.join(" ")}</code>
          <button class="danger" onclick={() => (f.exec = f.exec.filter((x) => x !== e))}>Remove</button>
        </li>
      {/each}
    </ul>
  {:else}
    <p class="muted">None.</p>
  {/if}
  {#if ready.length}
    <div class="row">
      <label for="c-add">From the script editor</label>
      <select id="c-add" bind:value={adding}>
        {#each ready as d, i (i)}<option value={i}>{d.name}</option>{/each}
      </select>
      <button onclick={addScript}>Add</button>
    </div>
    <p class="hint muted">Put the script itself on the machine first: the <a href="#/settings/script-editor">Script editor</a> gives the command.</p>
  {:else}
    <p class="hint muted">Write one in the <a href="#/settings/script-editor">Script editor</a> to add it here.</p>
  {/if}
</section>

<section class="panel">
  <h2>{configPath(f.os, f.user)}</h2>
  {#if needsUser}<p class="error">Fill in the Mac user name: the scripts need their full path.</p>{/if}
  {#if problem}
    <p class="error" role="alert">{problem} mm-core wouldn't start with this file, so there's nothing to copy yet.</p>
  {:else}
  <CopyBlock label="config.toml" text={text} />
  <div class="row">
    <button onclick={() => saveFile("config.toml", text)}>Save config.toml</button>
    <span class="muted small">to this computer's Downloads folder</span>
  </div>
  <h3>Put it on the {OS_LABEL[f.os]} machine</h3>
  <p>
    Paste this in a terminal there{f.os === "windows" ? " (an Administrator PowerShell)" : ""}. It keeps the old file as
    <code>config.toml.bak</code> and writes the new one. mm-core picks it up within a few seconds:
  </p>
  <CopyBlock label="Install command" text={installConfig(f)} />
  {/if}
</section>

<style>
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    align-items: center;
    gap: 8px 12px;
    margin-bottom: 12px;
  }
  .indent {
    margin: 6px 0 6px 24px;
  }
  .choice {
    margin: 6px 0;
  }
  .collectors {
    display: grid;
    grid-template-columns: max-content max-content;
    align-items: center;
    gap: 6px 24px;
  }
  .collectors .choice {
    margin: 0;
  }
  .num {
    width: 9ch;
  }
  .scripts {
    list-style: none;
    margin: 0 0 12px;
    padding: 0;
  }
  .scripts li {
    display: grid;
    grid-template-columns: minmax(0, 1fr) max-content;
    gap: 4px 12px;
    padding: 8px 0;
    border-top: 1px solid var(--border);
  }
  .scripts .cmd {
    grid-column: 1;
    overflow-wrap: anywhere;
  }
  .scripts button {
    grid-column: 2;
    grid-row: 1 / span 2;
    align-self: center;
  }
  .small {
    font-size: 12px;
  }
  h3 {
    margin: 16px 0 4px;
    font-size: 14px;
  }
</style>
