<script lang="ts">
  // The command to run on the machine being added, for each OS: with mm-core already installed,
  // or installing and pairing in one go.
  let { host, code }: { host: string; code: string } = $props();

  const pair = $derived([
    { os: "Linux", cmd: `sudo mm-core pair ${host} ${code}` },
    { os: "macOS", cmd: `mm-core pair ${host} ${code}` },
    { os: "Windows", cmd: `.\\mm-core.exe pair ${host} ${code}`, note: "(Administrator PowerShell)" },
  ]);
  const install = $derived([
    { os: "Linux", cmd: `sudo ./mm-core install --role agent --pair ${host} ${code}` },
    { os: "macOS", cmd: `./mm-core install --role agent --pair ${host} ${code}` },
    { os: "Windows", cmd: `.\\mm-core.exe install --role agent --pair ${host} ${code}` },
  ]);
</script>

{#snippet commands(list: { os: string; cmd: string; note?: string }[])}
  <dl>
    {#each list as c (c.os)}
      <dt>{c.os}</dt>
      <dd><code>{c.cmd}</code> {#if c.note}<span class="muted">{c.note}</span>{/if}</dd>
    {/each}
  </dl>
{/snippet}

<p class="muted">On the machine to add, run one of these. A machine that already has mm-core:</p>
{@render commands(pair)}
<p class="muted">A new machine, from where you downloaded mm-core (installs and pairs in one go):</p>
{@render commands(install)}

<style>
  dl {
    display: grid;
    grid-template-columns: 80px 1fr;
    gap: 6px 12px;
    margin: 0 0 14px;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
</style>
