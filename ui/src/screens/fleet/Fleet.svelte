<script lang="ts">
  // One card per machine (brief: Fleet screen). While this is open every machine is in live mode.
  import { onMount } from "svelte";
  import { osName } from "../../lib/format";
  import { fleetHref } from "../../lib/route";
  import FiringAlerts from "../../widgets/FiringAlerts.svelte";
  import Tip from "../../widgets/Tip.svelte";
  import { LiveFleet } from "./live-fleet.svelte";
  import MachineCard from "./MachineCard.svelte";

  let { q = "" }: { q?: string } = $props();

  const fleet = new LiveFleet();
  onMount(() => fleet.start());

  let sortBy = $state<"name" | "cpu" | "mem">("name");
  // The search lives in the URL too (replaced, not pushed, so Back doesn't step through each letter).
  // svelte-ignore state_referenced_locally
  let search = $state(q);
  $effect(() => {
    const href = fleetHref(search);
    if (location.hash !== href && !(href === "#/" && !location.hash)) history.replaceState(null, "", href);
  });
  const online = $derived(fleet.machines.filter((m) => m.online).length);
  // Every word must appear in the machine's name, ID, OS, role or version, so "win agent" works.
  const words = $derived(search.toLowerCase().split(/\s+/).filter(Boolean));
  const matches = (m: (typeof fleet.machines)[number]) => {
    const text = `${m.name} ${m.short_id} ${m.id} ${osName(m.os)} ${m.role} ${m.version}`.toLowerCase();
    return words.every((w) => text.includes(w));
  };
  const sorted = $derived(
    fleet.machines.filter(matches).sort((a, b) => {
      if (sortBy === "cpu") return (b.headline.cpu_pct ?? -1) - (a.headline.cpu_pct ?? -1);
      if (sortBy === "mem") return (b.headline.mem_pct ?? -1) - (a.headline.mem_pct ?? -1);
      return a.name.localeCompare(b.name);
    }),
  );
</script>

{#if fleet.problem}<p class="error" role="alert">{fleet.problem}</p>{/if}
<FiringAlerts />

<div class="title-row">
  <h1>
    Fleet <span class="muted count">{online} of {fleet.machines.length} online</span>
    <Tip
      label="the fleet cards"
      text="Each card is one machine: CPU and memory in use, its hottest temperature sensor, and network traffic in (received) and out (sent) per second. Amber and red mean a value has passed its warning or problem level. Click CPU, Memory, Hottest or In/Out to open that tab for the machine, or anywhere else on the card for its overview."
    />
  </h1>
  <div class="tools">
    <input type="search" placeholder="Search machines" aria-label="Search machines" bind:value={search} />
    <label class="muted">
      Sort by
      <select bind:value={sortBy}>
        <option value="name">Name</option>
        <option value="cpu">CPU</option>
        <option value="mem">Memory</option>
      </select>
    </label>
  </div>
</div>

<div class="grid">
  {#each sorted as machine (machine.id)}
    <MachineCard {machine} {fleet} />
  {:else}
    <p class="muted">{fleet.machines.length ? `No machines match “${search}”.` : "Loading…"}</p>
  {/each}
</div>

<style>
  .title-row {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 12px;
    margin-bottom: 16px;
  }
  h1 {
    margin: 0;
  }
  .tools {
    display: flex;
    align-items: baseline;
    gap: 12px;
  }
  input {
    padding: 4px 8px;
    width: 180px;
  }
  .count {
    font-size: 14px;
    font-weight: 400;
    margin-left: 8px;
  }
  select {
    margin-left: 6px;
    padding: 4px 8px;
  }
  .grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(264px, 1fr));
    gap: 16px;
  }
</style>
