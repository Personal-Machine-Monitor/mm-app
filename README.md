# Machine Monitor

A LAN-first system monitor for a handful of macOS, Windows and Linux machines: one small service per machine, no cloud, no accounts. See [docs/architecture.md](docs/architecture.md) for the design. Your own scripts can add metrics: see [docs/collectors.md](docs/collectors.md).

A personal project, built for my own machines and shared in case it's useful to you: it works for me, but comes with no promise of support. Downloads are on the [latest release](https://github.com/Personal-Machine-Monitor/mm-app/releases/latest).

## Build and try

```bash
cargo build --release
./target/release/mm-core dump        # one collection cycle as JSON
./target/release/mm-core run         # foreground; Ctrl-C to stop (MM_LOG=debug for per-cycle logs)
```

On a Mac with a Developer ID in the keychain, `scripts/mac-build.sh` builds, signs and installs in one go. Signed builds keep macOS's "find devices on local networks" permission across updates; unsigned ones ask again each time.

## Install, update, remove

Run these from wherever you downloaded `mm-core`: it copies itself to the standard place.

| | Linux | macOS | Windows (Administrator PowerShell) |
| --- | --- | --- | --- |
| Install | `sudo ./mm-core install` | `./mm-core install` | `.\mm-core.exe install` |
| Update | `sudo ./mm-core update` | `./mm-core update` | `.\mm-core.exe update` |
| Remove | `sudo mm-core uninstall` | `mm-core uninstall` | `mm-core uninstall` |
| Remove everything | `sudo mm-core uninstall --purge` | `mm-core uninstall --purge` | `mm-core uninstall --purge` |
| Installed to | `/usr/local/bin` | `~/.local/bin` | `C:\Program Files\mm` (added to PATH; open a new window after installing) |

`uninstall` keeps the config, identity and pairings, so reinstalling picks up where it left off. `uninstall --purge` also removes the program and all of that, for a clean start; other machines then show it as offline until you revoke it there.

Joining a fleet can be part of the install: `install --role agent --pair <host> <code>`, with the code from the host's `mm-core pairing code`.

Everyday commands (`machines`, `peers`, `pairing code` …) need no `sudo` or Administrator shell:

- **Linux:** for the person who ran the install, from their next login.
- **Windows:** for the user who ran the install.
- **macOS:** for you.

Logs go to journald (Linux), `~/Library/Application Support/mm/logs` (macOS) and `C:\ProgramData\mm\logs` (Windows). On Windows, copy the download into your Downloads folder before running it, rather than running it straight from a network drive.

## Pair machines

One machine is the **host**; the others are **agents** that report to it. A machine can be both.

On the host:

```bash
mm-core role host            # or: both
mm-core pairing code         # prints a 6-digit code, valid 5 minutes, for one agent
```

On each agent:

```bash
mm-core hosts                # hosts found on the LAN
mm-core pair <host> <code>   # the host's name from `hosts`, or its address
```

When two hosts are paired with each other both ways, one code joins a machine to both.

Then, on the host or any agent paired with it (an agent shows the fleet through its host, with nothing to set up):

```bash
mm-core machines             # every machine: online, CPU, memory, temperature, network
mm-core watch <machine>      # live values every second; Ctrl-C to stop
mm-core peers                # pairings; `mm-core revoke <peer>` removes one
```

## The dashboard

On any machine with a desktop (your Mac, a Linux desktop, a Windows PC), host or paired agent:

```bash
mm-core open
```

That opens the dashboard in your browser, already logged in. The login link works once, for a minute.

- **Fleet:** every machine with live CPU, memory, temperature and network.
- **A machine:** its metrics in tabs (CPU, Memory, Storage, Network, Temperatures, System), with a ? beside each explaining it. New kinds of metrics appear without any UI change.
- **Warnings:** values past their warning level turn amber, past their problem level red. A machine's card shows how many need checking, and its page lists them at the top.
- **Pairing:** add a machine (a code plus the command to run on it), join a host, revoke pairings.
- **Settings:** this machine's name and role, browser access, and light/dark theme.

While a dashboard page is open, the machines it shows report every second; when it's closed or hidden, they drop back to every 30 s.

To keep the dashboard out of browsers on a machine (the desktop app still works):

```bash
mm-core dashboard off
```

`mm-core dashboard on` turns it back on.

### From another computer (remote access, optional)

You usually don't need this: the dashboard on any host with a screen already shows every machine, headless ones included. Remote access is for fleets whose hosts all lack a screen, or for looking from a computer outside the fleet. On such a host:

```bash
mm-core set-password        # asks for a password (10+ characters), then turns remote access on
```

It prints the addresses to open from any computer on your network, such as `https://192.168.0.50:47472/`, and logs in with that password. Nothing else needs installing. Viewing and pairing codes work remotely; settings change only on the machine itself.

- **The certificate warning:** browsers warn the first time, because the certificate is the machine's own rather than from a public authority. `mm-core remote` prints its SHA-256 fingerprint, so you can check the one your browser shows before accepting it.
- **Logins:** a session lasts 24 hours. After 5 wrong passwords in a minute from one address, logins from it pause for the rest of that minute (and after 30 from all addresses together, all logins pause).
- **Firewall:** if the page doesn't load, allow TCP port 47472 (Linux with ufw: `sudo ufw allow 47472/tcp`).
- **On and off:** `mm-core remote off` turns it off, and `mm-core remote on` turns it back on. Changing the password or turning it off logs everyone out.

## The desktop app

For machines with a desktop: a tray (menu bar) icon showing how many machines are online, a menu with the machines that need a look (and all of them in a submenu), pausing notifications, and the dashboard in its own window. Uninstall Machine Monitor in the menu removes the app only; mm-core keeps running. It needs `mm-core` running on the same machine, as a host or as an agent paired with one. Servers without a desktop don't get the app: use `mm-core machines` or remote access there.

- **macOS:** open `Machine-Monitor-macos-arm64.dmg` from the latest release and drag Machine Monitor to Applications. To build it yourself: in `app/`, run `npm ci && npm run build`; the app lands in `target/release/bundle/macos/Machine Monitor.app`, and its disk image in `target/release/bundle/dmg/` (the repository's shared build folder, `.cargo/config.toml`).
- **Linux:** `sudo apt install ./Machine-Monitor-linux-x64.deb`, from the latest release. Then open Machine Monitor from your applications. The app reads mm-core's token through the `mm` group, which `sudo mm-core install` adds you to. If its menu says "Not in group mm", run `sudo usermod -aG mm $USER`; no need to log out.
- **Windows:** run `Machine-Monitor-windows-x64-setup.exe` from the latest release (no administrator rights needed), then open Machine Monitor from the Start menu. The icon may start in the taskbar's hidden-icons area (^): drag it out to keep it visible.

Tick **Start at Login** in its menu to have it always there. Closing the window leaves the icon running; **Quit** in the menu stops it.

## Describe the fleet in a file

Instead of pairing machine by machine, keep the whole fleet in `fleet.toml` and apply it, the way you would a Compose file:

```bash
mm-core fleet export > fleet.toml      # on a host: the fleet as it is now
mm-core fleet status fleet.toml        # what's paired, missing or extra on this machine
mm-core fleet apply fleet.toml         # make this machine match (add --prune to revoke unlisted ones)
```

```toml
[[machine]]
name    = "web1"
id      = "7a6a509b…"          # full ID, from `fleet export` or the install output
role    = "both"               # agent, host or both
address = "192.168.0.50"       # optional; found on the LAN otherwise
```

Node IDs are public fingerprints, not secrets. A copy of the file can't add anyone's machine to your fleet; only machines whose IDs you list are trusted. To add a machine: install it, add its entry, then run `apply` on it and on one host. Hosts paired both ways share the change.

A host listens on TCP 47470. macOS asks once to allow incoming connections; on Linux with `ufw` enabled, run `sudo ufw allow 47470/tcp`.

Config is optional: `/etc/mm/config.toml` (Linux), `~/Library/Application Support/mm/config.toml` (macOS), `%ProgramData%\mm\config.toml` (Windows).

```toml
role = "host"          # agent (default), host or both
name = "Office Mac"     # display name; the hostname if unset
discovery = true        # mDNS; set false where multicast is blocked
dashboard = true        # serve the dashboard to browsers (`mm-core dashboard off`); the app always works

[collectors.thermal]
enabled = false

[collectors.disk]
interval_s = 60
```

## Licence

MIT
