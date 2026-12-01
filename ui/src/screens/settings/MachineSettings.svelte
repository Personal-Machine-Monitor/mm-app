<script lang="ts">
  // This machine's name and role. Saving either restarts mm-core in-process for a moment.
  import { ask } from "../../lib/ask";
  import { api, type SelfInfo } from "../../lib/api";
  import DiskSettings from "./DiskSettings.svelte";

  let { me, onchange }: { me: SelfInfo; onchange: () => void } = $props();

  // svelte-ignore state_referenced_locally (edited copies; `me` reloads after a save)
  let name = $state(me.name);
  // svelte-ignore state_referenced_locally
  let role = $state(me.role);
  let error = $state("");
  let saved = $state("");

  const ROLES = [
    { value: "agent", label: "Agent", hint: "reports to its hosts" },
    { value: "host", label: "Host", hint: "keeps the fleet view; agents report to it" },
    { value: "both", label: "Both", hint: "a host that also reports to other hosts" },
  ] as const;

  /** mm-core restarts with the change: give it a moment, then reload what this page knows. */
  function restarting(what: string) {
    saved = `${what} saved. mm-core is restarting with it…`;
    setTimeout(() => {
      onchange();
      saved = `${what} saved.`;
    }, 2500);
  }

  async function saveName(e: SubmitEvent) {
    e.preventDefault();
    error = saved = "";
    const { error: err } = await api.PUT("/api/v1/self/name", { body: { name: name.trim() } });
    if (err) error = err.error;
    else restarting("Name");
  }

  async function saveRole() {
    error = saved = "";
    const losesFleet = role === "agent" && me.role !== "agent";
    if (losesFleet && !(await ask("As an agent only, this machine stops keeping a fleet view: its Fleet screen goes away. Continue?", "Change role"))) {
      role = me.role;
      return;
    }
    const { response } = await api.PUT("/api/v1/self/role", { body: { role } });
    if (response.ok) restarting("Role");
    else error = "Couldn't save the role.";
  }
</script>

<section class="panel">
  <h2 class="sr-only">This machine</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if saved}<p class="success" role="status">{saved}</p>{/if}

  <form class="row" onsubmit={saveName}>
    <label for="name">Name</label>
    <input id="name" maxlength="64" bind:value={name} />
    <button type="submit" disabled={!name.trim() || name.trim() === me.name}>Save</button>
  </form>
  <p class="hint muted">What the fleet shows for this machine. Hosts pick up a new name when it next connects.</p>

  <fieldset>
    <legend>Role</legend>
    {#each ROLES as r (r.value)}
      <label class="choice"><input type="radio" name="role" value={r.value} bind:group={role} /> {r.label} <span class="muted">— {r.hint}</span></label>
    {/each}
    <button onclick={saveRole} disabled={role === me.role}>Save role</button>
  </fieldset>
  <p class="hint muted">Changing it restarts mm-core for a moment; pairings are kept.</p>
</section>

<DiskSettings />

<style>
  .row {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .row label {
    min-width: 50px;
  }
  fieldset {
    display: grid;
    gap: 8px;
    justify-items: start;
    margin: 0;
    padding: 0;
    border: 0;
  }
  legend {
    margin-bottom: 8px;
  }
</style>
