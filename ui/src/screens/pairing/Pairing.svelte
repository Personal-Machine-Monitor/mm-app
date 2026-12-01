<script lang="ts">
  // Pairing, in tabs: add machines (hosts), join a host (machines that report), and the pairings
  // this machine has. The open tab is in the URL (#/pairing/join).
  import { onMount } from "svelte";
  import { api, REMOTE, type SelfInfo } from "../../lib/api";
  import type { components } from "../../lib/api.d";
  import Tabs from "../../widgets/Tabs.svelte";
  import AddMachine from "./AddMachine.svelte";
  import JoinHost from "./JoinHost.svelte";
  import PairedMachines from "./PairedMachines.svelte";

  type Pairings = components["schemas"]["Pairing"];

  let { me, tab }: { me: SelfInfo; tab?: string } = $props();

  let pairings = $state<Pairings>({ peers: [], discovered: [] });
  // an agent shows its host's code (ADR 0015)
  const relayed = $derived(me.role === "agent");

  const sections = $derived(
    [
      { key: "add", label: "Add a machine", shown: me.fleet },
      { key: "join", label: "Join a host", shown: (me.role === "agent" || me.role === "both") && !REMOTE },
      { key: "paired", label: "Paired machines", shown: true },
    ].filter((s) => s.shown),
  );
  // no tab in the URL, or one this machine doesn't offer: the first
  const open = $derived(sections.find((s) => s.key === tab)?.key ?? sections[0].key);
  const tabs = $derived(sections.map((s) => ({ href: `#/pairing/${s.key}`, label: s.label, current: s.key === open })));

  async function load() {
    const { data } = await api.GET("/api/v1/pairing");
    if (data) pairings = data;
  }

  onMount(() => {
    load();
    const poll = setInterval(load, 3000);
    return () => clearInterval(poll);
  });
</script>

<h1>Pairing</h1>
<Tabs label="Pairing" {tabs} />
<div style:--panel-width="860px">
  {#if open === "add"}
    <AddMachine {relayed} />
  {:else if open === "join"}
    <JoinHost discovered={pairings.discovered} onjoined={load} />
  {:else}
    <PairedMachines peers={pairings.peers} onchange={load} />
  {/if}
</div>
