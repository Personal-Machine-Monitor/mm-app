<script lang="ts">
  // The mm-core commands, for setting things up on any machine in the fleet: each machine's
  // settings are changed on that machine (nothing here sends commands to other machines).
  import type { SelfInfo } from "../lib/api";

  let { me }: { me: SelfInfo } = $props();

  const RUN = [
    { os: "linux", label: "Linux", how: "in a terminal, with sudo in front: sudo mm-core …" },
    { os: "macos", label: "macOS", how: "in Terminal: mm-core …" },
    { os: "windows", label: "Windows", how: "in a terminal opened with Run as administrator: mm-core …" },
  ];

  const SECTIONS: { title: string; note?: string; rows: [string, string][] }[] = [
    {
      title: "Events from the OS log",
      note: "Each machine chooses for itself, so run these on the machine whose log it is. This machine's choice is also under Settings → Events.",
      rows: [
        ["mm-core os-events", "show what this machine reads"],
        ["mm-core os-events off", "stop sending OS log errors"],
        ["mm-core os-events on", "send them again (errors and worse, from now on)"],
        ["mm-core os-events add backupd", "macOS: read this process's errors too (none are read until one is added)"],
        ["mm-core os-events remove backupd", "macOS: stop reading it"],
        ["mm-core exec", "this machine's own scripts ([[exec]] in config.toml) and how each is doing"],
        ["mm-core exec test /path/to/script.sh", "run a script once, as you, and show what it would report"],
        ["mm-core config", "print the config.toml mm-core reads (on Windows the file itself needs an administrator)"],
        ["mm-core syslog", "show the syslog listener (127.0.0.1, UDP and TCP, off by default)"],
        ["mm-core syslog on", "accept syslog messages from programs on this machine"],
        ["mm-core syslog port 5514", "listen on another port"],
      ],
    },
    {
      title: "Deleting events",
      note: "On a host, where events are kept. On the Events screen: filter, select events (click, Shift- or Cmd/Ctrl-click), then press Delete or right-click. Dates are UTC; --to includes that day. Asks first unless you add --yes.",
      rows: [
        ["mm-core events delete --older-than 7", "everything more than a week old"],
        ["mm-core events delete --at-most info", "all info events (warnings and errors stay)"],
        ["mm-core events delete --source journald:sshd", "one source, exactly as shown"],
        ["mm-core events delete --origin os", "every OS log event (os or program)"],
        ["mm-core events delete --machine web1", "one machine's events (name or ID)"],
        ["mm-core events delete --from 2026-11-01 --to 2026-11-15", "a date range"],
        ["mm-core events delete --search \"disk full\"", "events containing these words"],
        ["mm-core events delete --machine web1 --at-most warning --older-than 3", "options combine: all must match"],
      ],
    },
    {
      title: "Alerts",
      note: "On a host: its own rules, checked every 15 s against what the machines report. Also under Settings → Alerts. Firing alerts show on the Fleet screen, as events, and as desktop notifications from the app.",
      rows: [
        ["mm-core alerts", "the rules, numbered, and what's firing now"],
        ["mm-core alerts add cpu.usage --above 90 --for 15", "CPU over 90% for 15 minutes, on every machine"],
        ["mm-core alerts add disk.usage --above 95 --for 5 --machine web1 --severity error", "one machine, as an error"],
        ["mm-core alerts add offline --for 30", "a machine not heard from for 30 minutes"],
        ["mm-core alerts add thermal.temp --above 85 --for 5", "a sensor over 85 °C"],
        ["mm-core alerts remove 2", "remove rule 2 (numbers from mm-core alerts)"],
      ],
    },
    {
      title: "Sending events",
      note: "Any user can send; no sudo or administrator needed.",
      rows: [
        ["mm-core send --source backup --severity error --title \"Nightly backup\" \"Disk full\"", "one event"],
        ["rsync -a /data /backup 2>&1 | mm-core send --source rsync", "each line piped in is one event"],
      ],
    },
    {
      title: "This machine",
      rows: [
        ["mm-core status", "whether the service is running, and where its files are"],
        ["mm-core version", "the running version, name and role"],
        ["mm-core name <name>", "rename it"],
        ["mm-core role agent|host|both", "change its role"],
        ["mm-core dashboard on|off", "let browsers open the dashboard (the app always can)"],
        ["mm-core open", "open the dashboard in a browser"],
        ["mm-core set-password", "set the remote access password and turn it on"],
        ["mm-core remote on|off", "remote access (the dashboard over HTTPS from other computers)"],
      ],
    },
    {
      title: "The fleet",
      rows: [
        ["mm-core machines", "(host) every machine, online or not"],
        ["mm-core watch <machine>", "(host) live values; Ctrl-C to stop"],
        ["mm-core pairing code", "(host) a 5-minute code for one agent"],
        ["mm-core hosts", "(agent) hosts found on the network"],
        ["mm-core pair <host> <code>", "(agent) pair with a host"],
        ["mm-core peers", "pairings"],
        ["mm-core revoke <peer>", "remove a pairing"],
        ["mm-core fleet export", "this fleet as a fleet.toml"],
        ["mm-core fleet apply fleet.toml", "make this machine match it"],
      ],
    },
    {
      title: "The service",
      rows: [
        ["mm-core update", "from a new mm-core: replace the installed one and restart"],
        ["mm-core uninstall", "remove the service (--purge: its data and settings too)"],
        ["mm-core", "every command, with its options"],
      ],
    },
  ];
</script>

<h1>Help</h1>
<section class="panel">
  <h2>Running a command</h2>
  <ul class="run">
    {#each RUN as r (r.os)}
      <li class:here={r.os === me.os}><strong>{r.label}</strong>{r.os === me.os ? " (this machine)" : ""}: {r.how}</li>
    {/each}
  </ul>
</section>

{#each SECTIONS as s (s.title)}
  <section class="panel">
    <h2>{s.title}</h2>
    {#if s.note}<p class="muted">{s.note}</p>{/if}
    <table>
      <tbody>
        {#each s.rows as [cmd, what] (cmd)}
          <tr><td><code>{cmd}</code></td><td class="muted">{what}</td></tr>
        {/each}
      </tbody>
    </table>
  </section>
{/each}

<style>
  section {
    margin-bottom: 16px;
  }
  h2 {
    margin: 0 0 6px;
    font-size: 16px;
  }
  .run {
    margin: 0;
    padding-left: 18px;
  }
  .here {
    font-weight: 500;
  }
  table {
    width: 100%;
    border-collapse: collapse;
  }
  td {
    padding: 5px 12px 5px 0;
    vertical-align: top;
    border-top: 1px solid var(--border);
  }
  td:first-child {
    width: 55%;
  }
  code {
    overflow-wrap: anywhere;
    user-select: all;
  }
  @media (max-width: 600px) {
    td {
      display: block;
      width: auto !important;
      border-top: 0;
      padding: 2px 0;
    }
    tr {
      display: block;
      border-top: 1px solid var(--border);
      padding: 4px 0;
    }
  }
</style>
