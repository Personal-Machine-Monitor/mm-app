<script lang="ts">
  // This host's alert rules: a metric above or below a value for some minutes, or a machine
  // offline. Saved at once, no restart. Alerts show on the Fleet screen, as events, and as
  // desktop notifications from the app.
  import { onMount } from "svelte";
  import { api, type AlertRule, type MachineSummary } from "../../lib/api";

  let rules = $state<AlertRule[]>([]);
  let machines = $state<MachineSummary[]>([]);
  let loaded = $state(false);
  let error = $state("");
  let saved = $state("");

  // the metrics every machine reports, and what their numbers mean
  const METRICS = [
    { id: "disk.usage", label: "Disk usage", unit: "%" },
    { id: "mem.usage", label: "Memory usage", unit: "%" },
    { id: "cpu.usage", label: "CPU usage", unit: "%" },
    { id: "swap.usage", label: "Swap usage", unit: "%" },
    { id: "thermal.temp", label: "Temperature", unit: "°C" },
    { id: "system.load", label: "Load average", unit: "" },
    { id: "offline", label: "Machine offline", unit: "" },
  ];
  const label = (id: string) => METRICS.find((m) => m.id === id)?.label ?? id;
  const unit = (id: string) => METRICS.find((m) => m.id === id)?.unit ?? "";
  const names = $derived(new Map(machines.map((m) => [m.id, m.name])));

  // the new rule being added
  let metric = $state("cpu.usage");
  let other = $state(""); // a metric ID not in the list
  let direction = $state<"above" | "below">("above");
  let limit = $state(90);
  let minutes = $state(10);
  let severity = $state("warning");
  let only = $state(""); // one machine, or every one

  onMount(async () => {
    const [a, m] = await Promise.all([api.GET("/api/v1/alerts"), api.GET("/api/v1/machines")]);
    if (a.data) rules = a.data.rules;
    else error = a.error?.error ?? "Couldn't read the alert rules.";
    machines = m.data ?? [];
    loaded = true;
  });

  async function save(next: AlertRule[]) {
    error = saved = "";
    const { data, error: e } = await api.PUT("/api/v1/alerts", { body: { rules: next } });
    if (e) {
      error = e.error;
      return false;
    }
    rules = data.rules;
    saved = "Saved.";
    return true;
  }

  async function add(e: SubmitEvent) {
    e.preventDefault();
    const id = metric === "other" ? other.trim() : metric;
    const rule: AlertRule = { metric: id, minutes, severity, machines: only ? [only] : [] };
    if (id !== "offline") rule[direction] = limit;
    await save([...rules, rule]);
  }

  function describe(r: AlertRule) {
    if (r.metric === "offline") return "Machine offline";
    const [word, v] = r.above != null ? ["above", r.above] : ["below", r.below];
    return `${label(r.metric)} ${word} ${v}${unit(r.metric) === "%" ? "%" : unit(r.metric) ? ` ${unit(r.metric)}` : ""}`;
  }
</script>

<section class="panel">
  <h2 class="sr-only">Alerts</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if saved}<p class="success" role="status">{saved}</p>{/if}
  <p class="hint muted">
    When a rule holds for its minutes, the alert shows on the Fleet screen, as an event, and as a notification from the
    desktop app. Rules are this host's own; the machines aren't changed. Same as <code>mm-core alerts</code>.
  </p>
  <p class="hint muted">
    Values shown red need no rule: each is an alert at once, with how many times it went red in the last hour, and it
    ends once the value has stayed clear for an hour.
  </p>

  {#if loaded}
    {#if rules.length}
      <table>
        <tbody>
          {#each rules as r, i (i)}
            <tr>
              <td>{describe(r)}</td>
              <td class="muted">for {r.minutes} min</td>
              <td class="muted">{r.machines?.length ? r.machines.map((id) => names.get(id) ?? id.slice(0, 8)).join(", ") : "every machine"}</td>
              <td class="muted">{r.severity}</td>
              <td><button class="danger" onclick={() => save(rules.filter((_, j) => j !== i))}>Remove</button></td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <p class="muted">No rules: nothing will alert.</p>
    {/if}

    <h3>Add a rule</h3>
    <form class="add" onsubmit={add}>
      <select bind:value={metric} aria-label="What to watch">
        {#each METRICS as m (m.id)}<option value={m.id}>{m.label}</option>{/each}
        <option value="other">Other metric ID…</option>
      </select>
      {#if metric === "other"}
        <input aria-label="Metric ID" placeholder="e.g. disk.io.bytes" bind:value={other} required />
      {/if}
      {#if metric !== "offline"}
        <select bind:value={direction} aria-label="Above or below">
          <option value="above">above</option>
          <option value="below">below</option>
        </select>
        <input class="num" type="number" step="any" aria-label="Value" bind:value={limit} required />
        <span class="muted">{unit(metric)}</span>
      {/if}
      <label>for <input class="num" type="number" min="1" max="1440" aria-label="Minutes" bind:value={minutes} required /> min</label>
      <select bind:value={only} aria-label="Machines">
        <option value="">on every machine</option>
        {#each machines as m (m.id)}<option value={m.id}>on {m.name}</option>{/each}
      </select>
      <select bind:value={severity} aria-label="Severity">
        <option value="warning">warning</option>
        <option value="error">error</option>
        <option value="critical">critical</option>
      </select>
      <button type="submit">Add</button>
    </form>
  {/if}
</section>

<style>
  table {
    width: 100%;
    border-collapse: collapse;
    margin: 8px 0;
  }
  td {
    padding: 6px 10px 6px 0;
    border-top: 1px solid var(--border);
  }
  td:last-child {
    text-align: right;
    padding-right: 0;
  }
  h3 {
    margin: 16px 0 6px;
    font-size: 14px;
  }
  .add {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .num {
    width: 70px;
  }
  select,
  input {
    padding: 4px 6px;
  }
</style>
