<script lang="ts">
  // Settings, in tabs: this machine (saved in its mm-core config; History on hosts only) and this
  // window (theme). The open tab is in the URL (#/settings/remote). Over remote access only the
  // theme can change: settings belong to the machine itself.
  import { IN_APP, REMOTE, type SelfInfo } from "../../lib/api";
  import Tabs from "../../widgets/Tabs.svelte";
  import AlertSettings from "./AlertSettings.svelte";
  import Appearance from "./Appearance.svelte";
  import BrowserAccess from "./BrowserAccess.svelte";
  import HistorySettings from "./HistorySettings.svelte";
  import MachineSettings from "./MachineSettings.svelte";
  import OsEvents from "./OsEvents.svelte";
  import RemoteAccess from "./RemoteAccess.svelte";
  import ScriptSettings from "./ScriptSettings.svelte";
  import ScriptEditor from "./ScriptEditor.svelte";
  import ConfigBuilder from "./ConfigBuilder.svelte";

  let { me, tab, onchange }: { me: SelfInfo; tab?: string; onchange: () => void } = $props();

  const sections = $derived(
    [
      { key: "machine", label: "This machine", shown: !REMOTE },
      { key: "events", label: "Events", shown: !REMOTE },
      { key: "scripts", label: "My scripts", shown: !REMOTE },
      { key: "history", label: "History", shown: !REMOTE && me.role !== "agent" },
      { key: "alerts", label: "Alerts", shown: !REMOTE && me.role !== "agent" },
      { key: "browser", label: "Browser access", shown: !REMOTE },
      { key: "remote", label: "Remote access", shown: !REMOTE },
      { key: "appearance", label: "Appearance", shown: true },
      // for any machine: they only make text to paste there
      { key: "script-editor", label: "Script editor", shown: !REMOTE },
      { key: "config", label: "Make a config", shown: !REMOTE },
      { key: "app", label: "Desktop app", shown: IN_APP },
    ].filter((s) => s.shown),
  );
  // no tab in the URL, or one not offered here: the first
  const open = $derived(sections.find((s) => s.key === tab)?.key ?? sections[0].key);
  const tabs = $derived(sections.map((s) => ({ href: `#/settings/${s.key}`, label: s.label, current: s.key === open })));
</script>

<h1>Settings</h1>
{#if REMOTE}
  <p class="muted">You're using remote access to {me.name}. Settings can only be changed on that machine itself (its dashboard, or <code>mm-core</code> commands there).</p>
{/if}
<Tabs label="Settings" {tabs} />

<div style:--panel-width={open === "script-editor" || open === "config" ? "820px" : "640px"}>
  {#if open === "machine"}
    <MachineSettings {me} {onchange} />
  {:else if open === "events"}
    <OsEvents {me} />
  {:else if open === "scripts"}
    <ScriptSettings />
  {:else if open === "alerts"}
    <AlertSettings />
  {:else if open === "history"}
    <HistorySettings />
  {:else if open === "browser"}
    <BrowserAccess enabled={me.dashboard} {onchange} />
  {:else if open === "remote"}
    <RemoteAccess />
  {:else if open === "appearance"}
    <Appearance />
  {:else if open === "script-editor"}
    <ScriptEditor {me} />
  {:else if open === "config"}
    <ConfigBuilder {me} />
  {:else}
    <section class="panel">
      <p class="muted">Start at Login and Quit are in the menu bar icon's menu.</p>
    </section>
  {/if}
</div>
