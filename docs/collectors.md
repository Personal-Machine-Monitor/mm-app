# Your own collectors: scripts

Anything you can measure with a script can be a metric: internet speed, a website's response
time, a backup's age, a UPS's battery. mm-core runs the script on a timer, and what it prints
shows up like any other metric: on the Fleet and Machine screens, in history and charts, and in
alert rules. Values past a script's red level raise an alert immediately, as built-in metrics do.

There are ready-made scripts in [`examples/exec`](../examples/exec) (below). This page shows how to
use them and how to write your own.

## 1. Try a script

On the machine that will run it:

```bash
mm-core exec test /path/to/script.sh
```

This runs the script twice, once to read its description and once for real. It runs as you, not as
the service. It shows what the script would report, or exactly what's wrong. It also says whether
the service would refuse to run the file (see [Safety](#safety)).

## 2. Put it where only an administrator can change it

The script runs with mm-core's rights, so mm-core refuses a file that anyone else could change.

| OS | Put scripts in | How |
|---|---|---|
| Linux | `/usr/local/lib/mm/scripts/` | `sudo install -D -m 755 ping.sh /usr/local/lib/mm/scripts/ping.sh` |
| macOS | `~/Library/Application Support/mm/scripts/` | `mkdir -p` it, copy the script in, `chmod 755` it |
| Windows | `C:\ProgramData\mm\scripts\` | in an Administrator PowerShell: `New-Item -ItemType Directory C:\ProgramData\mm\scripts`, then `Copy-Item ping.ps1 C:\ProgramData\mm\scripts\` |

On Windows, copy the file rather than moving it. A moved file keeps its old permissions, which
usually let its owner change it, and mm-core refuses it.

## 3. Add it to the config

Each script is an `[[exec]]` entry in that machine's `config.toml`. The file is `/etc/mm/config.toml`
on Linux, `~/Library/Application Support/mm/config.toml` on macOS, and `C:\ProgramData\mm\config.toml`
on Windows:

```toml
[[exec]]
name = "ping"                                   # lowercase letters, digits, - and _
command = ["/usr/local/lib/mm/scripts/ping.sh", "192.168.0.1", "1.1.1.1"]
interval_s = 60                                 # how often it runs: 5 to 86400 s (default 60)
timeout_s = 30                                  # it's stopped after this: 1 to 600 s (default 10)
```

On Windows, run PowerShell scripts through PowerShell:

```toml
command = ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\\ProgramData\\mm\\scripts\\ping.ps1", "1.1.1.1"]
```

The command is run directly, not through a shell. Give the script as its own argument (as above),
so mm-core can check it too.

To edit it on the machine itself, the desktop app's menu has **Edit Config File…**: the file in a
window, checked as you type. Saving asks for an administrator on Linux and Windows.

mm-core checks the file every few seconds and restarts with it when it changes. If the edit has a
mistake, it keeps running with the settings it had, logs why, and the dashboard shows the problem
at the top of every page until the file is fixed.

Settings → My scripts (or `mm-core exec`) shows how each script is doing, with any error. Its
metrics appear on the machine's **My scripts** tab, after System, with a sub-tab for each script,
so they're never mixed in with the built-in metrics.

Scripts are only ever added this way, by editing the file on the machine itself. No host, API or
web page can add or change one.

**Settings → Script editor** helps with all of this: write a script (or start from an example),
then copy the commands it gives and paste them on the machine. They save the script in the right
folder, try it, and give its `[[exec]]` entry. **Settings → Make a config** makes a whole
`config.toml` with your scripts in it, and the command to put it on the machine. Neither changes a
machine itself; the commands only do something when you paste them there.

## The examples

All in [`examples/exec`](../examples/exec), and in the dashboard's Script editor, which lists
them by system. Each one's comments say what it needs, which systems it runs on (a
`# Runs on: Linux, macOS` line, which the Script editor reads), and give its `[[exec]]` entry. A
`.sh` script runs on Linux and macOS alike unless it needs something only one has.

| Script | What it shows | Notes |
|---|---|---|
| `internet-speed.sh` / `.ps1` | Download and upload speed, internet latency | Uses Cloudflare's speed test. About 30 MB a run, so hourly is about 720 MB a day; the sizes are arguments |
| `ping.sh` / `.ps1` | Round-trip time and packet loss to each host | Your router, a DNS server, another site. Loss over 25% shows red |
| `website.sh` / `.ps1` | Whether each URL answers, response time, HTTP status | A site that's down shows red, so you get an alert at once |
| `cert-expiry.sh` | Days until each HTTPS certificate runs out | Add a rule: `mm-core alerts add exec.certs.days --below 14 --for 1` |
| `backup-age.sh` / `.ps1` | Hours since each backup folder last changed, and its size | Amber after 26 hours, red after 48 |
| `updates.sh` | Updates waiting, security updates, restart needed | Linux, apt or dnf. Reads only; installs nothing |
| `ups.sh` | UPS battery, time left, load, on battery | Network UPS Tools (`upsc`). Running on battery shows red |
| `docker.sh` | Each container's state, CPU and memory; containers running | Needs access to Docker, which is as good as root: read its warning first |
| `trash.sh` | Trash size and items | macOS; needs Full Disk Access for mm-core |

## Writing your own

A script prints JSON, one object per line. First a `describe` line, saying what it measures:

```json
{"describe": [{"id": "battery", "title": "UPS battery", "unit": "%", "kind": "gauge", "min": 0, "max": 100, "crit": 95}]}
```

Then one or more `samples` lines, with the values:

```json
{"samples": [{"id": "battery", "value": 97}]}
```

At startup mm-core runs each script once with the environment variable `MM_DESCRIBE=1`, to read its
`describe` line before the machine tells hosts what it measures. A script can print that line and
stop straight away, which every example does:

```sh
echo '{"describe": [...]}'
[ "${MM_DESCRIBE:-}" = 1 ] && exit 0
```

That startup run waits at most 10 seconds. A script whose metrics change needs a restart of mm-core
for them to be picked up.

**A metric** (in `describe`):

| Field | |
|---|---|
| `id` | Lowercase letters, digits, `.` `_` `-`. It becomes `exec.<name>.<id>`, such as `exec.ups.battery` |
| `title` | What people see: `UPS battery` |
| `unit` | Formatted for you: `%`, `By` (bytes), `By/s`, `bit/s`, `s` (a duration), `Cel`. Anything else (`ms`, `h`, `days`) is shown after the number |
| `kind` | `gauge` (a value now), `counter` (a total that only goes up; the host shows its rate), `state` or `info` (text) |
| `labels` | Up to 4 label names, for one metric with several series: `["host"]` |
| `min`, `max` | The range, for gauges and bars |
| `warn`, `crit` | Higher is worse: amber at `warn`, red at `crit`. Red raises an alert at once |
| `help` | A sentence about what it is and what's normal |

At most 32 metrics per script.

**A sample** (in `samples`): `id`, `value` (a number), `labels` (exactly the metric's label names,
with values up to 200 characters), and `text` for `state` and `info` metrics instead of `value`. At
most 500 per run.

**Failing:** exit with a non-zero code and say why on standard error. The last line shows in
Settings → My scripts and in `mm-core exec`, and the metric's values stop until it works again. A
line of output that isn't valid JSON, or doesn't match what was described, is an error too, with
what's wrong.

**Limits:** output up to 256 KB a run. A script still running at its timeout is stopped, with
anything it started.

## Safety

A script runs as mm-core does. On Linux that's its own `mm` account, kept out of `/home` and unable
to change system files. On macOS it's your account. On Windows it's LocalService.

- **Who can add one:** only someone who can edit that machine's `config.toml`, which means an
  administrator, or you on macOS. There's no other way in.
- **Who can change one:** mm-core checks the program and every file named in the command, and
  refuses any that someone else could change. Otherwise anyone who could edit the script could run
  anything as mm-core. On Linux and macOS each file, and every folder above it, must be owned by
  root or mm-core's account, and not be writable by its group or others. On Windows only SYSTEM,
  Administrators, TrustedInstaller and mm-core's own account may write it or replace it. Settings →
  My scripts says which file failed and why.
- **What it can reach:** whatever mm-core's account can. Think before giving that account more,
  such as the Docker group (see `docker.sh`).
- **Runaway scripts:** each is stopped at its timeout, with everything it started, and its output
  is capped. A script still running when its next turn comes isn't started twice.

## Adding a built-in collector instead

For a metric every machine should have, write it in Rust instead: a module in `core/src/collectors/`
implementing `Collector` (name, `describe`, interval, `supported`, `collect`), plus one line in
`collectors::all()`. See `mem.rs` for a small one. Built-in collectors run inside mm-core, with no
process per run, and ship with a unit test.
