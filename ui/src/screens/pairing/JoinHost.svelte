<script lang="ts">
  // Join a host: pick one found on the network (or type its address), enter its code.
  import { api } from "../../lib/api";
  import type { components } from "../../lib/api.d";

  type Discovered = components["schemas"]["Discovered"];

  let { discovered, onjoined }: { discovered: Discovered[]; onjoined: () => void } = $props();

  let host = $state("");
  let typed = $state("");
  let code = $state("");
  let joining = $state(false);
  let error = $state("");

  const ready = $derived(!!host && code.trim().length === 6 && !joining);

  async function join(e: SubmitEvent) {
    e.preventDefault();
    error = "";
    joining = true;
    const { data, error: err } = await api.POST("/api/v1/pairing/join", { body: { host, code: code.trim() } });
    joining = false;
    if (!data) return void (error = err?.error ?? "Pairing failed.");
    host = code = "";
    onjoined();
  }
</script>

<section class="panel">
  <h2 class="sr-only">Join a host</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <p class="muted">Get a code on the host (its Pairing screen, or <code>mm-core pairing code</code>), then choose the host here.</p>
  <form onsubmit={join}>
    <div class="hosts">
      {#each discovered as d (d.id)}
        <label class="choice"><input type="radio" name="host" bind:group={host} value={d.name} /> {d.name} <span class="muted">{d.short_id} · {d.addr}</span></label>
      {:else}
        <p class="muted">No unpaired hosts found on the network yet.</p>
      {/each}
      <label class="choice">
        <input type="radio" name="host" checked={!!typed && host === typed} onchange={() => (host = typed)} />
        Another address:
        <input placeholder="192.168.0.20" bind:value={typed} oninput={() => (host = typed)} aria-label="Host address" />
      </label>
    </div>
    <label>Code <input class="num" inputmode="numeric" maxlength="6" autocomplete="off" bind:value={code} /></label>
    <button class="primary" type="submit" disabled={!ready}>{joining ? "Pairing…" : "Pair"}</button>
  </form>
</section>

<style>
  form {
    display: grid;
    gap: 12px;
    justify-items: start;
  }
  .hosts {
    display: grid;
    gap: 8px;
  }
</style>
