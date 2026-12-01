<script lang="ts">
  // Disks this machine doesn't report (config `ignore_disks`): a backup disk that's meant to be
  // nearly full, say. Saving restarts mm-core in-process; hosts then drop the disk and its alerts.
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import type { components } from "../../lib/api.d";
  import { fmt } from "../../lib/format";

  type Disks = components["schemas"]["Disks"];

  let disks = $state<Disks | null>(null);
  let ignored = $state<string[]>([]);
  let error = $state("");
  let saved = $state("");

  async function load() {
    const { data } = await api.GET("/api/v1/self/disks");
    if (!data) error = "Couldn't read this machine's disks.";
    disks = data ?? null;
    ignored = [...(data?.ignored ?? [])];
  }
  onMount(load);

  // ignored disks that aren't plugged in just now are listed too, so they can be un-ignored
  const rows = $derived([
    ...(disks?.disks ?? []),
    ...(disks?.ignored ?? []).filter((m) => !disks?.disks.some((d) => d.mount === m)).map((mount) => ({ mount, total: 0, used: 0 })),
  ]);
  const changed = $derived(JSON.stringify([...ignored].sort()) !== JSON.stringify([...(disks?.ignored ?? [])].sort()));

  function toggle(mount: string, on: boolean) {
    ignored = on ? [...ignored, mount] : ignored.filter((m) => m !== mount);
  }

  async function save() {
    error = saved = "";
    const { data, error: e } = await api.PUT("/api/v1/self/disks", { body: { ignored } });
    if (e) {
      error = e.error;
      return;
    }
    disks = data ?? disks;
    saved = "Saved. mm-core is restarting with it…";
    setTimeout(() => (saved = "Saved."), 2500);
  }
</script>

<section class="panel">
  <h2>Disks</h2>
  <p class="hint muted">
    Tick a disk to stop reporting it: no graphs, no alerts, not in the menu bar. For a disk that's meant to be nearly
    full, such as a backup disk. Saved in this machine's <code>config.toml</code> as <code>ignore_disks</code>.
  </p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if saved}<p class="success" role="status">{saved}</p>{/if}
  {#if disks}
    <table>
      <thead><tr><th>Ignore</th><th>Disk</th><th class="num">Used</th></tr></thead>
      <tbody>
        {#each rows as d (d.mount)}
          <tr>
            <td><input type="checkbox" aria-label="Ignore {d.mount}" checked={ignored.includes(d.mount)} onchange={(e) => toggle(d.mount, e.currentTarget.checked)} /></td>
            <td><code>{d.mount}</code></td>
            <td class="num muted">{d.total ? `${fmt(d.used, "By")} of ${fmt(d.total, "By")} (${Math.round((100 * d.used) / d.total)}%)` : "not connected"}</td>
          </tr>
        {/each}
      </tbody>
    </table>
    <button onclick={save} disabled={!changed}>Save</button>
  {/if}
</section>

<style>
  table {
    width: 100%;
    border-collapse: collapse;
    margin-bottom: 12px;
  }
  th,
  td {
    text-align: left;
    padding: 6px 8px;
    border-bottom: 1px solid var(--border);
    overflow-wrap: anywhere;
  }
  th {
    font-weight: 500;
    color: var(--muted);
    font-size: 12px;
  }
  .num {
    text-align: right;
    white-space: nowrap;
  }
</style>
