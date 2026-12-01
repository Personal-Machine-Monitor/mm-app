# 0015 — Agents everywhere, hosts that are always on, and an app that views through a host

Status: Accepted · 2026-11-11 · Built 2026-11-11 · Changes the consequence of [ADR 0011](0011-desktop-shell.md) that an agent's app shows only that machine

**Context.** Until now, a machine could only show the fleet if it was itself a host: the app and the dashboard talk only to their own machine's `mm-core`, and only hosts keep a fleet view. So every desktop that wanted the fleet had to be a host (`both`), and the obvious host, an always-on headless server, couldn't show it on a screen at all. You described a simpler model:

- every machine runs the small collector and reports;
- one always-on machine (or a few) receives the data and keeps the fleet view;
- only machines with a desktop get the app, and the app shouldn't have to be on a host.

**Decision.**

| Piece | Where | Job |
| --- | --- | --- |
| `mm-core` as **agent** | every machine | collects and reports; the default role |
| **Host** | one always-on machine, usually headless; more for redundancy (co-hosts, ADR 0012) | receives everything, keeps the fleet view, serves it |
| **App** (tray and window) | optional, only on machines with a desktop | shows the fleet from a host |

**How the app reaches a host: through its own machine's `mm-core`.** The app keeps talking only to the local API (ADR 0006), and nothing about the app or the frontend changes. When the local `mm-core` isn't a host, it relays the fleet requests to a host it reports to, over the connection it already holds:

- **What's relayed:** the read-only fleet view: `GET /api/v1/machines`, `GET /api/v1/machines/{id}`, the live stream, and `POST /api/v1/pairing/code` (so "Add a machine" works from any desktop). It's the same subset remote access serves. Settings, roles and revokes are never relayed: they change only on the machine they belong to.
- **How:** new envelope messages on the agent's existing TLS connection to its host (protocol 1.2, additive like 1.1). An agent sends `ViewRequest {id, method, path}` and gets `ViewReply {id, status, body}`; a stream subscription gets `ViewUpdate` messages until it's cancelled. Bodies are the local API's JSON, passed through, so there's one schema. The host checks every request against the subset, and answers only peers pinned as its agents.
- **Live mode** works as it does now: a relayed stream is a viewer on the host's hub, so the watched machines report every second while it's open, and drop back within 10 s of it closing.
- **Which host:** the first connected host that speaks 1.2. If none is reachable, the app says so ("can't reach web1") rather than showing stale numbers.
- **"This machine"** is marked relative to the viewer: the host knows which agent asked.

**Why this way.**

- **No setup:** the agent is already paired with the host, both have checked each other's certificates, and the connection is always open. So there's no password, no certificate warning and no address to type. Install the app on a paired desktop and the fleet appears.
- **Trust is unchanged:** a machine you paired is already trusted to report into your fleet; letting it read the fleet view adds no new party. A revoked agent loses the view the moment its connection closes.

**Who may view.** Any machine paired with the host as an agent. That fits a fleet where all the machines are yours. A per-agent "may view" switch can come later without changing the protocol.

**No screen, no app.** The app's installer is offered only for desktops (macOS, Windows desktop editions, Linux with a desktop), and the app refuses to start without a display (on Linux: neither `DISPLAY` nor `WAYLAND_DISPLAY`). Servers get only `mm-core`; `mm-core machines` and remote access stay for them.

**Alternatives.**

- **Make every desktop with the app a host (`both`).** It works today, but every desktop then receives and keeps the whole fleet (about 15 MB each, and N times the traffic), and you pair it both ways.
- **The app logs in to the host's remote access** (HTTPS with the password). No new protocol, but a password and an address to set up on every desktop, and its own certificate to pin.
- **A cloud relay:** against the brief (LAN-first, no account).

**Consequences.**

- **Default setup:** install `mm-core` as an agent everywhere; make one always-on machine the host; add the app on the desktops you use. A desktop can stay a co-host, for the fleet view while the main host is off.
- **Existing setups keep working:** hosts still serve the fleet locally, and machines on protocol 1.1 simply don't relay.
- **The browser dashboard on an agent** gets the same relayed view, through the same local API.
- **Remote access** (HTTPS with a password) stays, for devices outside the fleet, such as a phone.
- **Phase 3 gained a step** before the Linux and Windows apps.
