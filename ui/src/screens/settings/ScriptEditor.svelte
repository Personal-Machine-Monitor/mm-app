<script lang="ts">
  // Write a script here, for any machine, and get it there by pasting commands on that machine (or
  // saving the file). Nothing here changes a machine: scripts run with mm-core's rights, so they
  // only get onto one by hand (docs/collectors.md). Drafts are kept in this browser.
  import { tick, untrack } from "svelte";
  import type { SelfInfo } from "../../lib/api";
  import {
    OS_LABEL,
    draftProblem,
    exampleOf,
    execOf,
    execToml,
    fileName,
    nameProblem,
    installScript,
    keep,
    load,
    psHereStringProblem,
    saveFile,
    scriptPath,
    testScript,
    type Draft,
    type Os,
  } from "../../lib/setup";
  import { highlight } from "../../lib/highlight";
  import CodeArea from "../../widgets/CodeArea.svelte";
  import CopyBlock from "../../widgets/CopyBlock.svelte";

  let { me }: { me: SelfInfo } = $props();

  const KEY = "mm.scripts";
  // the examples in the repo, built in
  const files = import.meta.glob("../../../../examples/exec/*.{sh,ps1}", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
  const EXAMPLES = Object.entries(files)
    .map(([path, body]) => exampleOf(path.split("/").pop()!, body))
    .sort((a, b) => a.file.localeCompare(b.file));

  const myOs = $derived((["macos", "linux", "windows"].includes(me.os) ? me.os : "linux") as Os);

  const BLANK_SH = `#!/bin/sh
# What this measures, and anything it needs.
echo '{"describe": [{"id": "value", "title": "My value", "kind": "gauge"}]}'
[ "\${MM_DESCRIBE:-}" = 1 ] && exit 0

value=42
echo "{\\"samples\\": [{\\"id\\": \\"value\\", \\"value\\": $value}]}"
`;
  const BLANK_PS1 = `# What this measures, and anything it needs.
'{"describe": [{"id": "value", "title": "My value", "kind": "gauge"}]}'
if ($env:MM_DESCRIBE -eq '1') { exit 0 }

$value = 42
'{"samples": [{"id": "value", "value": ' + $value + '}]}'
`;

  /** A new draft from an example's [[exec]] comment (name, arguments, timings), or blank. */
  function fromTemplate(t: string): Draft {
    const ex = EXAMPLES.find((e) => e.file === t);
    if (!ex) return { name: "", os: myOs, body: myOs === "windows" ? BLANK_PS1 : BLANK_SH, args: "", interval_s: 60, timeout_s: 10 };
    // for this machine's system if it runs there, else the first it runs on
    const os: Os = ex.runs.includes(myOs) ? myOs : (ex.runs[0] ?? (ex.file.endsWith(".ps1") ? "windows" : "linux"));
    const comment = (key: string) => ex.body.match(new RegExp(`^#\\s+${key}\\s*=\\s*(.+)$`, "m"))?.[1];
    let args = "";
    try {
      const command = JSON.parse(comment("command") ?? "[]") as string[];
      const at = command.findIndex((c) => /\.(sh|ps1)$/.test(c));
      args = command
        .slice(at + 1)
        .map((a) => (/\s/.test(a) ? `"${a}"` : a))
        .join(" ");
    } catch {
      // no usable example command: no arguments
    }
    const name = JSON.parse(comment("name") ?? '""') as string;
    return { name, os, body: ex.body, args, interval_s: Number(comment("interval_s")) || 60, timeout_s: Number(comment("timeout_s")) || 10, runs: ex.runs };
  }

  let drafts = $state<Draft[]>(load(KEY, []));
  let open = $state(0);
  let showFor = $state<Os | "">(untrack(() => myOs));
  const shown = $derived(EXAMPLES.filter((e) => !showFor || e.runs.includes(showFor)));
  let user = $state(load("mm.mac-user", ""));

  const d = $derived(drafts[open]);
  $effect(() => keep(KEY, drafts));
  $effect(() => keep("mm.mac-user", user));

  async function add(template = "") {
    drafts.push(fromTemplate(template));
    open = drafts.length - 1;
    await tick();
    document.getElementById("s-name")?.scrollIntoView({ block: "center" }); // below the examples in a narrow window
  }

  function remove() {
    drafts.splice(open, 1);
    open = Math.max(0, open - 1);
  }

  const problem = $derived(d ? draftProblem(d) || (d.os === "windows" ? psHereStringProblem(d.body) : "") : "");
  const wrongOs = $derived(d?.runs && !d.runs.includes(d.os) ? d.runs.map((o) => OS_LABEL[o]).join(" and ") : "");
  const needsUser = $derived(d?.os === "macos" && !user.trim());
</script>

<div class="cols">
<div>
<section class="panel">
  <h2 class="sr-only">Script editor</h2>
  <p class="hint muted">
    Write a script for any machine, then paste the commands below on that machine. Nothing here changes a machine:
    scripts run with mm-core's rights, so they only get onto one by hand. Drafts are kept in this browser. How scripts
    work: <code>docs/collectors.md</code>.
  </p>

  <div class="row">
    {#if drafts.length}
      <label for="draft">Script</label>
      <select id="draft" bind:value={open}>
        {#each drafts as s, i (i)}<option value={i}>{s.name || "(no name yet)"} · {OS_LABEL[s.os]}</option>{/each}
      </select>
      <button class="danger" onclick={remove}>Delete</button>
    {/if}
    <span class="spacer"></span>
    <button onclick={() => add()}>New blank script</button>
  </div>
</section>


{#if d}
  <section class="panel">
    <h2>{d.name || "New script"}</h2>
    <div class="fields">
      <label for="s-name">Name</label>
      <input id="s-name" maxlength="32" placeholder="ping" bind:value={d.name} />
      <label for="s-os">For</label>
      <select id="s-os" bind:value={d.os}>
        {#each Object.entries(OS_LABEL) as [k, v] (k)}<option value={k}>{v}</option>{/each}
      </select>
      {#if d.os === "macos"}
        <label for="s-user">Mac user name</label>
        <input id="s-user" placeholder="the output of whoami" bind:value={user} />
      {/if}
      <label for="s-args">Arguments</label>
      <input id="s-args" placeholder="192.168.0.1 1.1.1.1" bind:value={d.args} />
      <label for="s-every">Runs every</label>
      <span><input id="s-every" class="num" type="number" min="5" max="86400" bind:value={d.interval_s} /> seconds</span>
      <label for="s-timeout">Stopped after</label>
      <span><input id="s-timeout" class="num" type="number" min="1" max="600" bind:value={d.timeout_s} /> seconds</span>
    </div>
    <label for="s-body" class="sr-only">Script</label>
    <CodeArea id="s-body" lang={d.os === "windows" ? "ps1" : "sh"} bind:value={d.body} />
    {#if wrongOs}<p class="error">This example runs on {wrongOs}, not {OS_LABEL[d.os]}.</p>{/if}
    {#if problem}<p class="error" role="alert">{problem}</p>{/if}
    <div class="row">
      <button onclick={() => saveFile(fileName(d), d.body)} disabled={!!nameProblem(d.name) || !d.body.trim()}>Save {fileName(d)}</button>
      <span class="muted small">{nameProblem(d.name) ? "once the name is right" : "to this computer's Downloads folder"}</span>
    </div>
  </section>

  {#if !problem}
    <section class="panel">
      <h2>Put it on the {OS_LABEL[d.os]} machine</h2>
      {#if needsUser}<p class="error">Fill in the Mac user name above: mm-core needs the script's full path.</p>{/if}
      <p>1. Paste this in a terminal on that machine{d.os === "windows" ? " (an Administrator PowerShell)" : ""}. It saves the script to <code>{scriptPath(d, user)}</code>, where only an administrator can change it:</p>
      <CopyBlock label="Install command" text={installScript(d, user)} />
      <p>2. Try it there:</p>
      <CopyBlock label="Test command" text={testScript(d, user)} />
      <p>
        3. Add it to that machine's config: in <a href="#/settings/config">Make a config</a>, add "{d.name}" under Scripts. Or add
        this to its <code>config.toml</code> by hand; mm-core picks up the change within a few seconds:
      </p>
      <CopyBlock label="Config entry" text={execToml(execOf(d, user))} />
    </section>
  {/if}
{/if}
</div>

<aside class="panel examples-col">
  <div class="row">
    <h2>Examples</h2>
    <span class="spacer"></span>
    <label for="ex-os">For</label>
    <select id="ex-os" bind:value={showFor}>
      <option value="">every system</option>
      {#each Object.entries(OS_LABEL) as [k, v] (k)}<option value={k}>{v}</option>{/each}
    </select>
  </div>
  <p class="hint muted">
    Ready-made scripts to start from. A <code>.ps1</code> script is PowerShell, for Windows. A <code>.sh</code> script runs on
    Linux and macOS alike unless it needs something only one of them has, such as apt or the Mac's Trash.
  </p>
  <ul class="examples">
    {#each shown as e (e.file)}
      <li>
        <div class="row">
          <strong>{e.file}</strong>
          <span class="spacer"></span>
          <button onclick={() => add(e.file)}>Use this</button>
        </div>
        <div class="runs">{#each e.runs as o (o)}<span class="chip">{OS_LABEL[o]}</span>{/each}</div>
        <p class="small">{e.about}</p>
        <details>
          <summary class="small">Show the script</summary>
          <!-- highlight() escapes the text -->
          <pre class="code">{@html highlight(e.body, e.file.endsWith(".ps1") ? "ps1" : "sh")}</pre>
        </details>
      </li>
    {:else}
      <li class="muted">No examples for {OS_LABEL[showFor as Os]}.</li>
    {/each}
  </ul>
</aside>
</div>

<style>
  /* the examples beside the editor, below it in a narrow window */
  .cols {
    --panel-width: none;
    display: grid;
    grid-template-columns: minmax(0, 1fr) 340px;
    gap: 16px;
    align-items: start;
    max-width: 1180px;
  }
  .examples-col {
    position: sticky;
    top: 12px;
    max-height: calc(100vh - 24px);
    overflow-y: auto;
    box-sizing: border-box;
  }
  @media (max-width: 1000px) {
    .cols {
      grid-template-columns: minmax(0, 1fr);
    }
    .examples-col {
      position: static;
      max-height: none;
    }
  }
  .row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
  }
  .spacer {
    flex: 1;
  }
  .fields {
    display: grid;
    grid-template-columns: max-content minmax(0, 1fr);
    align-items: center;
    gap: 8px 12px;
    margin-bottom: 12px;
  }
  .num {
    width: 9ch;
  }
  .small {
    font-size: 12px;
  }
  .row h2 {
    margin: 0;
  }
  .examples {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .examples .row {
    flex-wrap: nowrap;
    gap: 6px;
  }
  .examples button {
    padding: 2px 10px;
    white-space: nowrap;
  }
  .examples li {
    padding: 10px 0;
    border-top: 1px solid var(--border);
  }
  .examples p {
    margin: 4px 0;
  }
  .runs {
    display: flex;
    gap: 4px;
    margin-top: 4px;
  }
  .chip {
    font-size: 11px;
    padding: 1px 6px;
    border-radius: 6px;
    border: 1px solid var(--border);
    color: var(--muted);
  }
  pre.code {
    max-height: 320px;
    overflow: auto;
    font-size: 12px;
    white-space: pre;
  }
</style>
