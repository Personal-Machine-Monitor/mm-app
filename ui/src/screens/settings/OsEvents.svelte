<script lang="ts">
  // Which errors this machine reads from its own OS log and sends as events, and its syslog listener.
  // Saving restarts mm-core in-process for a moment. Other machines choose on themselves (Help lists
  // the commands).
  import { onMount } from "svelte";
  import { api, type SelfInfo } from "../../lib/api";

  let { me }: { me: SelfInfo } = $props();

  let enabled = $state(true);
  let processes = $state<string[]>([]);
  let adding = $state("");
  let syslog = $state({ enabled: false, port: 5514 });
  let port = $state("5514");
  let loaded = $state(false);
  let error = $state("");
  let saved = $state("");

  const LOG = $derived({ linux: "journald (the system journal)", windows: "the Event Log (System and Application)", macos: "the unified log" }[me.os] ?? "the OS log");

  onMount(async () => {
    const [os, sl] = await Promise.all([api.GET("/api/v1/self/os-events"), api.GET("/api/v1/self/syslog")]);
    if (os.data) ({ enabled, processes } = os.data);
    if (sl.data) {
      syslog = sl.data;
      port = String(sl.data.port);
    }
    if (!os.data || !sl.data) error = "Couldn't read this machine's event settings.";
    loaded = true;
  });

  async function save(next: { enabled: boolean; processes: string[] }) {
    error = saved = "";
    const { data, error: e } = await api.PUT("/api/v1/self/os-events", { body: next });
    if (e) {
      error = e.error;
      return;
    }
    ({ enabled, processes } = data);
    saved = "Saved. mm-core is restarting with it…";
    setTimeout(() => (saved = "Saved."), 2500);
  }

  async function saveSyslog(next: { enabled: boolean; port: number }) {
    error = saved = "";
    const { data, error: e } = await api.PUT("/api/v1/self/syslog", { body: next });
    if (e) {
      error = e.error;
      port = String(syslog.port);
      return;
    }
    syslog = data;
    port = String(data.port);
    saved = "Saved. mm-core is restarting with it…";
    setTimeout(() => (saved = "Saved."), 2500);
  }

  function setPort(e: SubmitEvent) {
    e.preventDefault();
    const n = Number(port);
    if (!Number.isInteger(n) || n < 1 || n > 65535) {
      error = "A port is a whole number from 1 to 65535.";
      return;
    }
    void saveSyslog({ enabled: syslog.enabled, port: n });
  }

  function add(e: SubmitEvent) {
    e.preventDefault();
    const name = adding.trim();
    if (!name) return;
    adding = "";
    void save({ enabled, processes: [...processes, name] });
  }
</script>

<section class="panel">
  <h2 class="sr-only">OS log events</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if saved}<p class="success" role="status">{saved}</p>{/if}
  {#if loaded}
    <label class="choice">
      <input type="checkbox" checked={enabled} onchange={(e) => save({ enabled: e.currentTarget.checked, processes })} />
      Send errors from {LOG} as events
    </label>
    <p class="hint muted">
      Only errors and worse, from now on. Same as <code>mm-core os-events on|off</code>.
    </p>

    {#if me.os === "macos"}
      <h3>macOS processes</h3>
      <p class="hint muted">
        macOS logs over a hundred thousand harmless errors an hour, so only the processes listed here are read; with
        none, nothing is. For example <code>backupd</code> for Time Machine. Same as <code>mm-core os-events add|remove &lt;process&gt;</code>.
      </p>
      {#if processes.length}
        <ul class="procs">
          {#each processes as p (p)}
            <li><code>{p}</code> <button class="danger" onclick={() => save({ enabled, processes: processes.filter((q) => q !== p) })}>Remove</button></li>
          {/each}
        </ul>
      {/if}
      <form class="row" onsubmit={add}>
        <input aria-label="Process name" placeholder="Process name" maxlength="64" bind:value={adding} />
        <button type="submit" disabled={!adding.trim()}>Add</button>
      </form>
    {/if}

    <h3>Syslog listener</h3>
    <label class="choice">
      <input type="checkbox" checked={syslog.enabled} onchange={(e) => saveSyslog({ enabled: e.currentTarget.checked, port: syslog.port })} />
      Accept syslog messages from programs on this machine
    </label>
    <p class="hint muted">
      RFC 5424 and RFC 3164, over UDP and TCP, on 127.0.0.1 only: nothing on the network can send. Every level is kept,
      debug included, within the usual limit of 20 a minute per program. Same as <code>mm-core syslog on|off</code>.
    </p>
    <form class="row" onsubmit={setPort}>
      <label for="syslog-port">Port</label>
      <input id="syslog-port" class="port" inputmode="numeric" maxlength="5" bind:value={port} />
      <button type="submit" disabled={port === String(syslog.port)}>Save port</button>
    </form>
    {#if syslog.enabled}
      <p class="hint muted">Try it: <code>logger -n 127.0.0.1 -P {syslog.port} --rfc5424 -t myapp "hello"</code></p>
    {/if}
  {/if}
</section>

<style>
  h3 {
    margin: 16px 0 4px;
    font-size: 14px;
  }
  .procs {
    list-style: none;
    margin: 8px 0;
    padding: 0;
  }
  .procs li {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 4px 0;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .port {
    width: 7ch;
  }
</style>
