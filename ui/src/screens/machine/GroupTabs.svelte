<script lang="ts">
  // The overview tab, then one tab per metric group, each marked if something in it needs a look.
  // Moving between groups keeps the time range.
  import { machineHref } from "../../lib/route";
  import Tabs from "../../widgets/Tabs.svelte";
  import { groupTitle, scriptNames } from "./groups";
  import type { LiveMachine } from "./live-machine.svelte";

  let { live, current, range }: { live: LiveMachine; current?: string; range?: string } = $props();

  const tabs = $derived([
    { href: machineHref(live.id), label: "Machine", current: !current },
    ...live.groups.map(([group, descs]) => {
      const worst = live.worst(group);
      return {
        href: machineHref(live.id, group, range, scriptNames(descs)[0]),
        label: groupTitle(group),
        current: current === group,
        mark: worst === "ok" ? undefined : worst,
      };
    }),
  ]);
</script>

<Tabs label="Metric groups" {tabs} />
