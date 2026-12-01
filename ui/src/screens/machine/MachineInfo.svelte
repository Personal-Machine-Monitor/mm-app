<script lang="ts">
  // The overview tab: what the machine is.
  import type { MachineDetail } from "../../lib/api";
  import { fmt, osLine } from "../../lib/format";

  let { machine }: { machine: MachineDetail } = $props();
  const info = $derived(machine.info);
</script>

<section>
  <h2 class="sr-only">Machine</h2>
  <dl>
    <dt>Status</dt><dd>{machine.online ? "online" : "offline"}</dd>
    <dt>Role</dt><dd>{machine.role}</dd>
    <dt>Operating system</dt><dd>{osLine(info.os, info.os_version)}</dd>
    <dt>Architecture</dt><dd>{info.arch}</dd>
    <dt>Processor</dt><dd>{info.cpu_model}</dd>
    <dt>Cores</dt><dd>{info.cores}</dd>
    <dt>Memory</dt><dd>{fmt(info.ram_bytes, "By")}</dd>
    <dt>mm-core</dt><dd>{info.agent_version}</dd>
    <dt>Machine ID</dt><dd class="num">{machine.short_id}</dd>
    {#if info.config_path}<dt>Config file</dt><dd><code>{info.config_path}</code></dd>{/if}
  </dl>
</section>

<style>
  dl {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 8px 24px;
    max-width: 640px;
    margin: 0;
    padding: 14px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    box-shadow: var(--shadow);
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
</style>
