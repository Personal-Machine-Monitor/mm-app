<script lang="ts">
  // A host's history (ADR 0016): how long it's kept, how much each machine's takes, and a way to
  // delete one machine's, such as a retired one's.
  import { ask } from "../../lib/ask";
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import type { components } from "../../lib/api.d";
  import { fmt } from "../../lib/format";

  type Settings = components["schemas"]["HistorySettings"];
  type Stored = components["schemas"]["StoredMachine"];

  const CHOICES = [7, 30, 90, 180, 365, 730];

  let settings = $state<Settings | null>(null);
  let error = $state("");
  let saved = $state(false);

  const choices = $derived(settings && !CHOICES.includes(settings.keep_days) ? [...CHOICES, settings.keep_days].sort((a, b) => a - b) : CHOICES);
  const total = $derived(settings?.machines.reduce((sum, m) => sum + m.bytes, 0) ?? 0);

  const days = (n: number) => (n % 365 === 0 ? `${n / 365} year${n > 365 ? "s" : ""}` : `${n} days`);
  const since = (ms: number | null | undefined) =>
    ms == null ? "–" : new Date(ms).toLocaleString([], { day: "numeric", month: "short", year: "numeric", hour: "2-digit", minute: "2-digit" });

  async function load() {
    const { data, error: e } = await api.GET("/api/v1/history");
    settings = data ?? null;
    error = e?.error ?? "";
  }

  async function keep(n: number) {
    if (!settings) return;
    saved = false;
    if (n < settings.keep_days && !(await ask(`History older than ${days(n)} will be deleted now, for every machine. This can't be undone. Continue?`, "Delete older history", true))) {
      settings = { ...settings }; // puts the old choice back in the list
      return;
    }
    const { data, error: e } = await api.PUT("/api/v1/history", { body: { keep_days: n } });
    if (data) settings = data;
    error = e?.error ?? "";
    saved = !e;
  }

  async function remove(m: Stored) {
    const warning = `Delete all of ${m.name}'s history on this host (${fmt(m.bytes, "By")})? This can't be undone.\n\nIf ${m.name} still reports here, new history starts from now. To stop it reporting, revoke its pairing on the Pairing page.`;
    if (!(await ask(warning, "Delete", true))) return;
    const { error: e } = await api.DELETE("/api/v1/history/{id}", { params: { path: { id: m.id } } });
    error = e?.error ?? "";
    await load();
  }

  onMount(load);
</script>

<section class="panel">
  <h2 class="sr-only">History</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if settings}
    <label class="keep">
      Keep history for
      <select value={settings.keep_days} onchange={(e) => keep(Number(e.currentTarget.value))}>
        {#each choices as n (n)}<option value={n}>{days(n)}</option>{/each}
      </select>
      {#if saved}<span class="success">Saved</span>{/if}
    </label>
    <p class="hint muted">
      Charts go back this far. Detail thins out with age: every value for 2 days, then one a minute for 14 days, then one an hour. Same as <code>history_days</code> in
      mm-core's config.
    </p>

    <table>
      <thead><tr><th>Machine</th><th>On disk</th><th>Kept since</th><th></th></tr></thead>
      <tbody>
        {#each settings.machines as m (m.id)}
          <tr>
            <td>{m.name}</td>
            <td class="num">{fmt(m.bytes, "By")}</td>
            <td class="muted">{since(m.oldest_ms)}</td>
            <td><button class="danger" onclick={() => remove(m)}>Delete</button></td>
          </tr>
        {:else}
          <tr><td class="muted" colspan="4">No history yet.</td></tr>
        {/each}
      </tbody>
      {#if settings.machines.length > 1}
        <tfoot><tr><td>All machines</td><td class="num">{fmt(total, "By")}</td><td colspan="2"></td></tr></tfoot>
      {/if}
    </table>
  {/if}
</section>

<style>
  .keep {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  table {
    width: 100%;
    margin-top: 16px;
    border-collapse: collapse;
  }
  th {
    text-align: left;
    font-weight: 500;
    color: var(--muted);
    font-size: 12px;
  }
  th,
  td {
    padding: 6px 10px 6px 0;
    border-top: 1px solid var(--border);
  }
  thead th {
    border-top: 0;
  }
  tfoot td {
    font-weight: 600;
  }
  td:last-child {
    text-align: right;
  }
</style>
