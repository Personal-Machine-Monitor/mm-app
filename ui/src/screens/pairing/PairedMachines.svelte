<script lang="ts">
  // The machines this one is paired with, which way, and a way to revoke each.
  import { ask } from "../../lib/ask";
  import { api, REMOTE } from "../../lib/api";
  import type { components } from "../../lib/api.d";

  type Peer = components["schemas"]["Peer"];

  let { peers, onchange }: { peers: Peer[]; onchange: () => void } = $props();

  let error = $state("");
  const sorted = $derived([...peers].sort((a, b) => a.name.localeCompare(b.name)));
  const shortId = (id: string) => `${id.slice(0, 4)}-${id.slice(4, 8)}`.toUpperCase();

  function relation(p: Peer) {
    const roles = p.roles ?? [];
    if (roles.includes("host") && roles.includes("agent")) return "Both ways (co-host)";
    if (roles.includes("host")) return "This machine reports to it";
    return "Reports to this machine";
  }

  async function revoke(p: Peer) {
    if (!(await ask(`Remove the pairing with ${p.name}? It stops reporting here (or this machine stops reporting to it) until paired again.`, "Revoke", true))) return;
    const { error: e } = await api.DELETE("/api/v1/pairing/{id}", { params: { path: { id: p.id } } });
    error = e?.error ?? "";
    onchange();
  }
</script>

<section class="panel">
  <h2 class="sr-only">Paired machines</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if peers.length}
    <table>
      <thead><tr><th>Name</th><th>ID</th><th>Pairing</th><th>Last address</th><th>Since</th><th></th></tr></thead>
      <tbody>
        {#each sorted as p (p.id)}
          <tr>
            <td>{p.name}</td>
            <td class="num muted">{shortId(p.id)}</td>
            <td>{relation(p)}</td>
            <td class="muted">{p.last_addr ?? "–"}</td>
            <td class="muted">{new Date(p.paired_at_ms).toLocaleDateString()}</td>
            <td>{#if !REMOTE}<button class="danger" onclick={() => revoke(p)}>Revoke</button>{/if}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  {:else}
    <p class="muted">None yet.</p>
  {/if}
</section>

<style>
  table {
    width: 100%;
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
</style>
