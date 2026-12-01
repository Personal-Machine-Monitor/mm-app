<script lang="ts">
  // One machine on the Fleet screen. The card opens the machine's overview; its CPU, Memory,
  // Hottest and In/Out blocks open that tab instead.
  import type { MachineSummary } from "../../lib/api";
  import { fmt, osName } from "../../lib/format";
  import { LIVE_MS } from "../../lib/ranges";
  import { machineHref } from "../../lib/route";
  import Bar from "../../widgets/Bar.svelte";
  import Sparkline from "../../widgets/Sparkline.svelte";
  import type { LiveFleet } from "./live-fleet.svelte";

  let { machine, fleet }: { machine: MachineSummary; fleet: LiveFleet } = $props();

  const h = $derived(machine.headline);
  const issues = $derived(machine.online ? fleet.issues(machine.id) : { bad: 0, warn: 0 });
  const worst = $derived(issues.bad ? "bad" : issues.warn ? "warn" : "ok");
  const level = (metric: string, value: number | null | undefined) => `level-${fleet.level(machine.id, metric, value)}`;
  const href = (tab?: string) => machineHref(machine.id, tab);
</script>

<div class={["card", worst !== "ok" && worst, { off: !machine.online }]}>
  <div class="top">
    <span class={["dot", machine.online ? "online" : "offline"]} title={machine.online ? "online" : "offline"}></span>
    <!-- this link covers the whole card (::after); the blocks below sit above it with their own -->
    <a class="name whole" href={href()}>{machine.name}</a>
    {#if worst !== "ok"}<span class="badge level-{worst}">{issues.bad + issues.warn} to check</span>{/if}
  </div>
  <!-- "this machine" lives here, not as a badge: with "N to check" too, the name row ran out of room -->
  <div class="sub muted">
    {osName(machine.os)} · {machine.role} · {machine.short_id}{machine.version ? ` · v${machine.version}` : ""}{#if machine.this_node}{" · "}<strong>this machine</strong>{/if}
  </div>

  <a class="block" href={href("cpu")}>
    <div class="metric">
      <span class="muted">CPU</span>
      <span class={["value", "num", level("cpu.usage", h.cpu_pct)]}>{fmt(h.cpu_pct, "%")}</span>
    </div>
    <Sparkline data={fleet.recent.get(machine.id, "cpu.usage")} version={fleet.tick} min={0} max={100} width={232} height={34} timeframe={[fleet.now - LIVE_MS, fleet.now]} />
  </a>

  <a class="block" href={href("memory")}>
    <div class="metric">
      <span class="muted">Memory</span>
      <span class={["value", "num", level("mem.usage", h.mem_pct)]}>{fmt(h.mem_pct, "%")}</span>
    </div>
    <Bar value={h.mem_pct} {...fleet.levelsOf(machine.id, "mem.usage")} label="Memory used" />
  </a>

  <div class="stats">
    <a class="block" href={href("thermal")}>
      <span class="muted">Hottest</span>
      <span class={["num", level("thermal.temp", h.hottest_c)]}>{fmt(h.hottest_c, "Cel")}</span>
    </a>
    <a class="block" href={href("network")}><span class="muted">In</span><span class="num">{fmt(h.net_rx, "By/s")}</span></a>
    <a class="block" href={href("network")}><span class="muted">Out</span><span class="num">{fmt(h.net_tx, "By/s")}</span></a>
  </div>
</div>

<style>
  .card {
    position: relative;
    display: grid;
    /* never wider than the card, whatever's inside: a long name shortens instead */
    grid-template-columns: minmax(0, 1fr);
    gap: 6px;
    padding: 16px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    box-shadow: var(--shadow);
    transition: border-color 0.15s;
  }
  .card:hover {
    border-color: var(--accent);
  }
  .card.warn {
    border-color: var(--warn);
  }
  .card.bad {
    border-color: var(--bad);
  }
  .card.off {
    opacity: 0.6;
  }
  a {
    color: inherit;
    text-decoration: none;
  }
  .whole::after {
    content: "";
    position: absolute;
    inset: 0;
    border-radius: inherit;
  }
  .block {
    position: relative; /* above the card's own link */
    z-index: 1;
    display: grid;
    gap: 6px;
    margin: 0 -6px;
    padding: 2px 6px 6px;
    border-radius: 6px;
  }
  .block:hover {
    background: var(--accent-soft);
  }
  /* one line whatever the badges, so the card's height never changes: a long name shortens */
  .top {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .top .badge {
    flex: none;
    white-space: nowrap;
  }
  .name {
    min-width: 0;
    font-size: 15px;
    font-weight: 650;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub {
    font-size: 12px;
    margin-bottom: 6px;
  }
  .metric {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    margin-top: 4px;
  }
  .value {
    font-size: 18px;
    font-weight: 600;
  }
  .stats {
    display: grid;
    /* Hottest is short; In/Out get the room so 999.9 MB/s stays on one line */
    grid-template-columns: minmax(0, 0.7fr) minmax(0, 1fr) minmax(0, 1fr);
    margin-top: 8px;
    padding-top: 6px;
    border-top: 1px solid var(--border);
  }
  .stats .block {
    min-width: 0;
    gap: 0;
    margin: 0;
    padding: 4px 6px;
  }
  .stats .muted {
    font-size: 12px;
  }
  .stats .num {
    font-size: 13px;
    font-weight: 600;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>
