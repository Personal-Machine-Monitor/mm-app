<script lang="ts">
  // The machine's name, whether it's online, and its role.
  import type { MachineSummary } from "../../lib/api";

  let { machine }: { machine: MachineSummary } = $props();
</script>

<div class="head">
  <h1>
    <span class={["dot", machine.online ? "online" : "offline"]}></span>
    {machine.name}
    <span class="badge">{machine.role}</span>
    {#if machine.this_node}<span class="badge">this machine</span>{/if}
  </h1>
  {#if !machine.online}<p class="muted"><strong>offline</strong></p>{/if}
</div>

<style>
  h1 {
    display: flex;
    align-items: center;
    gap: 10px;
    margin: 10px 0 16px;
    font-size: 24px;
  }
  p {
    margin: 0 0 20px;
  }
</style>
