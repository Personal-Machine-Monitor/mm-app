<script lang="ts">
  // One machine: an overview tab, then a tab per metric group, each metric drawn from its
  // description (brief: generic rendering). While this is open the machine is in live mode.
  import { onMount } from "svelte";
  import { rangeOf } from "../../lib/ranges";
  import GroupTabs from "./GroupTabs.svelte";
  import IssueList from "./IssueList.svelte";
  import { LiveMachine } from "./live-machine.svelte";
  import MachineHeader from "./MachineHeader.svelte";
  import MachineInfo from "./MachineInfo.svelte";
  import MetricGroup from "./MetricGroup.svelte";

  // `tab`, `range` and `script` come from the URL (#/machine/<id>/<group>/<range>), so a reload keeps them
  let { id, tab, range, script }: { id: string; tab?: string; range?: string; script?: string } = $props();

  // svelte-ignore state_referenced_locally (App rebuilds this page for another machine)
  const live = new LiveMachine(id);
  onMount(() => live.start());

  // no group in the URL, or one this machine doesn't have: the overview
  const current = $derived(live.groups.find(([group]) => group === tab));
</script>

<a class="back muted" href="#/">← Fleet</a>
{#if live.problem}<p class="error" role="alert">{live.problem}</p>{/if}

{#if live.missing}
  <p>This machine isn't paired with this host.</p>
{:else if live.detail}
  <MachineHeader machine={live.detail} />
  <IssueList {id} issues={live.issues} />
  <GroupTabs {live} current={current?.[0]} {range} />
  {#if current}
    <MetricGroup {live} group={current[0]} descs={current[1]} range={rangeOf(range)} {script} />
  {:else}
    <MachineInfo machine={live.detail} />
  {/if}
{:else}
  <p class="muted">Loading…</p>
{/if}

<style>
  .back {
    text-decoration: none;
    font-size: 13px;
  }
</style>
