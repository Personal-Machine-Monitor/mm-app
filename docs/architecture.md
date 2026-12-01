# Architecture

Status: draft for review · 2026-11-03 · Rust ([ADR 0008](decisions/0008-rust-over-go.md))

This document covers what the original brief (the project's spec, not published) left open: how the pieces are wired, what runs where, the exact wire and storage shapes, and the security mechanics. Choices that had real alternatives are recorded in [`decisions/`](decisions/), and section 12 lists where this departs from the brief.

## 1. One binary, modules switched by role

```
mm-core
 app::run(cfg, cancel)
  ├─ collect::Scheduler ──► sinks(Batch) ──┬─► transport::Publisher ──► host 1..N   (agent, both)
  │                                        └─► hub.ingest(self_id, …)              (host, both)
  ├─ transport::Receiver ──► hub.ingest(agent_id, …)                               (host, both)
  ├─ hub ──► store writer thread (history)                                         (host, both)
  │     └──► api stream subscribers
  ├─ api server  (always; the agent role exposes only self + pairing routes)
  └─ discovery   (host: advertise · agent: browse)
```

A host monitors itself by feeding its own batches straight into the hub. It never opens a TLS connection to itself.

**Layout.** There's one Cargo workspace with two binary crates:

- `core/` builds `mm-core`.
- `desktop/src-tauri/` builds `mm-ui`.

Inside `core`, the units are modules, not separate crates. We split a module into its own crate only if compile times start to hurt.

| Module (`core/src/`) | Owns | Must not |
| --- | --- | --- |
| `app/` | `name.rs` constants ([ADR 0001](decisions/0001-name-in-one-place.md)); wiring by role; restart loop | contain logic another module could own |
| `config.rs` | `config.toml` load/save, defaults, per-OS paths (`#[cfg]` functions) | |
| `collect/` | `MetricDesc`, `Sample`, `Batch`, the `Collector` trait, the scheduler | know about the network |
| `collectors/<name>.rs` | one collector each; `collectors::all()` is the registry | use anything but `collect` and `sysinfo` (or the OS API) |
| `pairing/` | node key, cert and ID; peer pins on disk; the SPAKE2 exchange | |
| `transport/` | agent publisher (dial, reconnect, ref table, delta filter); host receiver (TLS accept loop, `/v1/agent`, `/v1/pair`) | leak protobuf types: it is the only module that uses `proto` |
| `proto/` | generated prost code, committed | be edited by hand |
| `hub/` | host-side live state: machines, descriptors, latest values, counter→rate, online state, viewer leases, subscriber fan-out | touch the history files |
| `store/` | the history file format, the writer, rollups, retention, series reads (ADR 0016) | |
| `api/` | the axum router, sessions, the embedded UI | reach past `hub`, `store`, `pairing`, `config` |
| `discovery.rs` | mDNS advertise/browse | |
| `service/` | `install`, `uninstall`, `status`, and the Windows SCM entry point ([ADR 0002](decisions/0002-service-management.md)) | |
| `logging.rs` | `tracing` setup; 5 MB × 3 rotating file writer (about 40 lines) | |

`events/` holds this machine's events: rate limits per source, a 200-event buffer, and numbering so each host is sent only what it missed (§8a). Hosts store them through `store/events.rs`.

## 2. Runtime model

`mm-core` runs one tokio **current-thread** runtime. Network work is async; everything that blocks runs off the runtime.

| Unit | Kind | Count | Notes |
| --- | --- | --- | --- |
| scheduler | task | 1 | one `tokio::time::sleep_until` to the next due time |
| collector runs | `spawn_blocking` | one per due collector | wrapped in `tokio::time::timeout(500 ms)` |
| publisher | task | 1 per paired host | reads and writes one WebSocket, with a ping timer |
| receiver | task | 1 per agent connection | |
| hub | none | — | state behind one `std::sync::Mutex`, never held across `.await` |
| store writer | tokio task | 1 | owns the history files; reads the hub's updates; appends raw values every 5 s; every 5 minutes summarises any finished hour from raw into minute and hour values; runs retention |
| store reads | `spawn_blocking` | per API query | read-only connections; WAL allows concurrent readers |
| api | task | axum on hyper | |
| discovery | thread | 1 | `mdns-sd` runs its own daemon thread |

**Shutdown.** Every task takes a clone of one `tokio_util::sync::CancellationToken`. `app::run` keeps its tasks in a `JoinSet` and returns once all of them have finished. A role change cancels the token and runs again ([ADR 0007](decisions/0007-role-change-in-process-restart.md)). So does a hand edit of `config.toml`: `app::watch_config` reads the file every 3 s, and once a change has stayed the same for 1 s (an editor may write in steps) and loads, it restarts in-process. A file that doesn't load is reported instead (`config_problem` in `GET /api/v1/self`, a banner on every dashboard page, the log) and the running settings are kept; putting it back clears it. A restart that finds the file broken in the moment since the check keeps the previous settings too, so a hand edit never stops mm-core. Tests use the same mechanism to start and stop whole nodes in one process.

**Panics.** We keep the default `panic = "unwind"`. A panicking collector shows up as a `JoinError` from `spawn_blocking`: we log it, mark that collector failed, and keep the agent running. A panic anywhere else ends the process, and the service manager restarts it.

**One cycle, end to end**

1. The scheduler wakes at time *t* and runs every collector due at *t*, each in its own `spawn_blocking` with a 500 ms timeout.
2. It gathers their samples into one `Batch { ts, samples }` and passes it to every sink.
3. Each publisher maps `(id, labels)` to a series ref, applies its delta filter, and sends one `Envelope { delta }`.
4. The receiver decodes it, maps refs back to `(id, labels)`, and calls `hub.ingest(machine_id, batch)`.
5. The hub turns counters into rates and updates its latest values. It then `try_send`s the batch to the store writer (if the queue is full, the batch is dropped, counted and logged), and to the machine's stream subscribers through a `tokio::sync::broadcast` per machine.
6. The API sends `{"machine","ts","samples"}` to each subscribed WebSocket.

## 3. Collector runtime

**Scheduler**

```
interval(c) = config override
           ?? (mode == live && c.default_interval() <= 30s ? 1s : c.default_interval())
next(c)     = align_up(now, interval(c))      // aligned, so same-interval collectors fire together
loop: sleep until min(next); run every c with next(c) <= t; one Batch; advance next(c)
```

- **Due check:** a linear scan over the collectors. That's fine up to a few hundred; past that, use a `BinaryHeap`.
- **Fast vs slow:** collectors with a default interval of 30 s or less go to 1 s in live mode; slower ones keep their interval. The trait needs no extra method for this.
- **Overruns:** each collector sits in an `Arc<Mutex<Box<dyn Collector>>>`.
  - If its previous run still holds the lock, the scheduler skips it this cycle. A hung collector can't pile up blocking threads.
  - If a run times out, the scheduler drops its samples for that cycle and logs a rate-limited warning.
- **Live mode:** the agent keeps one lease per host (`host_id → expiry`) and is live while any lease is unexpired. It re-checks on every `RateMode` message and at the earliest expiry.
- **sysinfo state:** each collector owns its own narrow `sysinfo` object (`System` with only the refresh kinds it needs, or `Disks`, `Networks`, `Components`). Nothing ever refreshes the process list, which is the biggest memory and CPU cost in sysinfo.

**v1 metric catalogue.** Phase 1 builds these. Rates come from counters on the host.

| ID | Kind | Unit | Labels | Source |
| --- | --- | --- | --- | --- |
| `cpu.usage` | Gauge 0–100 | `%` | — | `System::refresh_cpu_usage` + `global_cpu_usage` ([ADR 0003](decisions/0003-cpu-usage-sent-as-gauge.md)) |
| `cpu.core.usage` | Gauge 0–100 | `%` | `core` | `Cpu::cpu_usage` |
| `mem.used`, `mem.usage` | Gauge | `By`, `%` | — | `refresh_memory` |
| `swap.used`, `swap.usage` | Gauge | `By`, `%` | — | same |
| `disk.used`, `disk.total`, `disk.usage` | Gauge | `By`, `By`, `%` | `mount` | `Disks` (physical filesystems only); space from a new list every 30 s, since macOS caches it in a kept one. On macOS free space is Finder's, purgeable included. Disks listed in config `ignore_disks` (by mount point) aren't reported: Settings → This machine → Disks, `GET`/`PUT /api/v1/self/disks`. Hosts drop a disk that stops reporting, and its alerts end |
| `disk.io.bytes` | Counter | `By` | `mount`, `direction` | `Disk::usage()`; verified on macOS, where it reports per-device totals. A device mounted twice (APFS system and data volumes, bind mounts) is reported once, under its first mount. |
| `net.bytes` | Counter | `By` | `iface`, `direction` | `Networks` total received/transmitted, loopback excluded |
| `thermal.temp` | Gauge | `Cel` | `sensor` | `Components`, every 60 s in both modes (reading 27 sensors on Apple Silicon takes about 30 ms) |
| `system.uptime` | Gauge | `s` | — | `System::uptime` |
| `system.load` | Gauge | `1` | `window` | `System::load_average`; not listed on Windows |

**Machine info** for `Hello` is read once at startup: host name, OS version, architecture, CPU brand, core count and total RAM.

**Expensive sources** are kept off the 1 s live path:

- **Temperatures:** `thermal` runs every 60 s, which is above the 30 s fast-collector limit, so live mode leaves it alone. This also covers WMI on Windows.
- **Disks:** `disk` refreshes I/O counters every run (under 1 ms), but free space and the mount list (about 15 ms on macOS) at most every 30 s.

### 3a. Exec collectors (built 2026-11-23, `core/src/collectors/exec.rs`)

Your own scripts as collectors; how to use and write them is in [collectors.md](collectors.md), with examples in `examples/exec`.

- **Configured only in `config.toml`** (`[[exec]]`: `name`, `command` as an argument list run without a shell, `interval_s` 5–86400, `timeout_s` 1–600 and no longer than the interval). No API, host or page can add or change one: they run with mm-core's rights. `GET /api/v1/self/exec` is read-only status (Settings → My scripts, `mm-core exec`).
- **Startup:** each is run once with `MM_DESCRIBE=1`, waited for at most 10 s, all at once and off the async threads, for its `describe` line, because metrics are announced in `Hello`. A script that fails this, or its checks, is `blocked` with the reason and never run. IDs become `exec.<name>.<id>`, all in group `scripts`: the My scripts tab, with a sub-tab per script (`#/machine/<id>/scripts/<name>/<range>`), so they're never mixed in with built-in metrics. A `group` a script gives is ignored.
- **Running:** one thread per script, which runs it, waits its interval, and so never overlaps itself; `collect` only hands over results that are new since the last call, so the 500 ms scheduler deadline and live mode don't matter to it. A failed run is the collector failing (logged once on the change), and the script's status keeps the error (the last line of standard error).
- **Stopping:** each run is its own process group on Linux and macOS (`kill -KILL -<pgid>`), and `taskkill /T` on Windows, so a timeout stops whatever it started too. Output is capped at 256 KB, the error text at the last 4 KB. The threads end with the collector, at an in-process restart.
- **Who may change a script:** the program and every argument that names a file are checked before anything runs, and refused if anyone but an administrator or mm-core's own account could change them. On Unix each file and every folder above it must be owned by root or mm-core's account (the owner of its data folder) and not group- or other-writable (sticky folders allowed). On Windows one PowerShell run reads each access list by SID (names differ by language): only SYSTEM, Administrators, TrustedInstaller and LocalService may write the file, own it, or delete or rename it or any folder above it; inherit-only entries and the drive's root are skipped.
- **Validation:** at most 32 metrics and 500 samples a run; IDs, titles, units, labels (at most 4, values up to 200 characters) and help are checked; samples must match their description exactly. Any line that isn't valid JSON is an error, so a script's mistakes show.
- **Units:** the dashboard and CLI show any unit they don't format themselves after the number (`12 ms`), and format `bit/s` (Mbit/s and so on) for speeds.

## 4. Wire protocol

Full rationale in [ADR 0004](decisions/0004-wire-protocol-shape.md). The `.proto` file lives in `proto/mm/v1/mm.proto`.

```proto
syntax = "proto3";
package mm.v1;

message Envelope {
  int64 ts_ms = 1;                      // sender's clock
  oneof msg {
    Hello        hello         = 10;    // agent → host
    Welcome      welcome       = 11;    // host → agent
    Batch        snapshot      = 12;    // agent → host: every series, resets the ref table
    Batch        delta         = 13;    // agent → host
    RateMode     rate_mode     = 14;    // host → agent
    ConfigUpdate config_update = 15;    // host → agent
    EventBatch   events        = 16;    // agent → host; built in phase 4, defined now so protocol 1.0 includes it
  }
}

message Hello {
  uint32 proto_major = 1;
  uint32 proto_minor = 2;
  MachineInfo machine = 3;
  repeated MetricDesc metrics = 4;
  repeated string compression = 5;      // empty in v1; slot for zstd
}
message MachineInfo { string hostname = 1; string os = 2; string os_version = 3; string arch = 4;
                      string cpu_model = 5; uint32 cores = 6; uint64 ram_bytes = 7; string agent_version = 8;
                      string role = 9; }
message MetricDesc  { string id = 1; string title = 2; string unit = 3; Kind kind = 4; repeated string labels = 5;
                      optional double min = 6; optional double max = 7; string group = 8; string hint = 9; }
enum Kind { KIND_UNSPECIFIED = 0; KIND_GAUGE = 1; KIND_COUNTER = 2; KIND_STATE = 3; KIND_INFO = 4; }

message Batch {
  repeated SeriesDef defs = 1;          // refs first seen in this batch
  repeated Point points = 2;
}
message SeriesDef { uint32 ref = 1; string metric_id = 2; map<string, string> labels = 3; }
message Point     { uint32 ref = 1; double value = 2; string text = 3; }

message Welcome  { uint32 proto_minor = 1; RateMode rate_mode = 2; repeated CollectorConfig collectors = 3; }
message RateMode { enum Mode { MODE_IDLE = 0; MODE_LIVE = 1; } Mode mode = 1; uint32 ttl_s = 2; }
message ConfigUpdate    { repeated CollectorConfig collectors = 1; }
message CollectorConfig { string name = 1; bool enabled = 2; uint32 interval_s = 3; }

message EventBatch { repeated Event events = 1; }
message Event {
  int64 ts_ms = 1;
  string source = 2;                    // "backup", "journald", "eventlog:System"; as claimed for local messages
  Severity severity = 3;
  string title = 4;
  string message = 5;                   // at most 8 KB
  map<string, string> fields = 6;
  Origin origin = 7;
  uint32 suppressed = 8;                // > 0: a rate-limit summary standing in for this many events
}
enum Severity { SEVERITY_UNSPECIFIED = 0; SEVERITY_DEBUG = 1; SEVERITY_INFO = 2; SEVERITY_WARNING = 3; SEVERITY_ERROR = 4; SEVERITY_CRITICAL = 5; }
enum Origin   { ORIGIN_UNSPECIFIED = 0; ORIGIN_OS = 1; ORIGIN_LOCAL = 2; ORIGIN_DERIVED = 3; }   // OS log, sent by a program, from an alert rule
```

- **Generated code:** `core/build.rs` runs `prost-build` only when `MM_REGEN_PROTO=1` is set, and writes into `core/src/proto/`. The output is committed, so a normal build needs no `protoc`. CI regenerates the code and fails on any diff.
- **Series refs:** each connection keeps its own table. A new `(id, labels)` pair gets the next ref, and its definition travels once in `defs`. After that, a point costs about 12 bytes. A snapshot re-sends every def and resets the table.
- **Node ID comes from the TLS certificate, never from a message.** `Hello` carries no ID field.
- **Liveness:** each connection task sends a WebSocket ping every 15 s. Three pings in a row without a pong mark the peer offline; a closed connection marks it offline at once. There are no protobuf `Ping`/`Pong` messages. tungstenite answers pings automatically but doesn't send them, so the 15 s timer is ours.
- **Delta filter (per connection):** a point is sent if any of these is true:
  - it hasn't been sent before;
  - it isn't a gauge, and its value changed;
  - it moved by more than its threshold;
  - 60 s have passed since it was last sent.

  The threshold is 0.5 % of `max − min` when the descriptor has both, otherwise 0.5 % of the last value.
- **Budget:** live mode on a 16-core machine sends about 80 series × 12 B ≈ 1 KB/s at worst, before framing. Idle mode averages well under 100 B/s.
- **Several hosts:** every connected host gets every cycle, so an idle host receives 1 s deltas while another host holds the agent live. Per-host cadence is the upgrade path if anyone notices.

## 5. Identity, pairing, trust

Full rationale in [ADR 0005](decisions/0005-pairing-spake2-channel-bound.md).

**Identity on disk** (`<data>` paths are in section 10)

- `node.key`: an Ed25519 private key (PKCS#8, mode 0600). `node.crt`: a self-signed certificate valid for 100 years, generated with `rcgen`.
- **Node ID** = SHA-256 of the node's certificate. The certificate is never reissued, so the ID is stable, and pinning needs no certificate parsing (ADR 0005, "As built"). It's shown as the first 8 hex digits (`3F2A-9C1E`); the full ID is used everywhere else.
- `peers/<node_id>.json` = `{id, role: "host"|"agent", name, last_addr, paired_at_ms}`, one file per pairing; the ID itself is the pin. **Revocation deletes the file** and closes the live connection to that peer.

**TLS (rustls, TLS 1.3 only, `ring` crypto provider)**

- **Host receiver** (`:47470`): the accept loop runs `TcpListener` → `tokio_rustls::TlsAcceptor` → `hyper_util` serving the axum router. The peer's node ID goes into each request's extensions, so handlers never parse certificates themselves (about 40 lines in all).
  - The server config uses a custom `ClientCertVerifier`. It requires a client certificate and accepts the peer only if its key is pinned or a pairing window is open.
  - Handlers then let unpinned peers reach `/v1/pair` only.
  - Outside a pairing window, an unpinned peer fails the handshake before any application data is read.
- **Agent dialer:** a custom `ServerCertVerifier` (rustls's `dangerous` API) requires the host key to match the pinned ID. This is pinning, not skipping verification, and the code comment must say so.
  - During pairing it captures the host key instead of checking it.
  - For a discovered host, the key must also match the host ID in the mDNS TXT record.
- **Both custom verifiers must still check the handshake signature.** They delegate `verify_tls13_signature` to `rustls::crypto::verify_tls13_signature` with the provider's algorithms. If they don't, any client could present someone else's certificate. This has its own test.

**Pairing flow**

```
host UI   POST /api/v1/pairing/code             → {code: "482913", expires}   opens a 5-minute window, one code at a time
agent     mm-core pair <host> <code>            (or the UI) → POST /api/v1/pairing/join on the agent's own API
  1. agent dials wss://host:47470/v1/pair presenting its node certificate
  2. both sides take the two node IDs from this session's certificates, and
     exporter = export_keying_material(32, b"mm pairing v1")
  3. SPAKE2 (Ed25519 group): agent start_a(code, agent_id, host_id) → msgA; host start_b(code, agent_id, host_id) → msgB; both derive K
  4. key confirmation: host → HMAC-SHA256(K, "host" ‖ exporter), agent → HMAC-SHA256(K, "agent" ‖ exporter), compared in constant time
  5. success: each side writes peers/<peer_id>.json with the certificate from this TLS session, and the window closes
     failure: the attempt is counted; after 3 failures the code is void
  6. agent opens its normal /v1/agent connection
```

Two attacks are blocked here:

- **A man in the middle relaying SPAKE2 messages** between two separate TLS sessions sees different certificate IDs and a different exporter on each side. Step 3 or step 4 fails.
- **A man in the middle guessing the code** gets one online guess (1 in 10⁶) per attempt, with at most three attempts. Nothing either side sends can be brute-forced offline.

**Tests from day one:**

- A node with no pins refuses the handshake.
- A pinned node connects.
- A client presenting a pinned certificate without its private key is refused.
- A wrong code fails, and three wrong codes void it.
- A relayed pairing fails.

Benchmarks and integration tests skip SPAKE2 by writing the `peers/` files directly.

## 6. Host: the hub

- **Rates:** `rate = Δvalue / Δts`, using agent timestamps to avoid receive-time jitter at 1 s.
  - A negative delta means a counter reset (a reboot or a wrap). That sample is dropped and the baseline restarts.
  - The descriptor served to the UI is rewritten to unit `<unit>/s` and kind Gauge, so the UI never sees a raw counter.
- **Clock offset:** on each snapshot, `offset = host_now − envelope.ts_ms`, applied to that agent until the next snapshot. The UI shows a warning when the offset exceeds 5 s.
- **Viewer leases:** each subscriber holds a guard object, and dropping the guard decrements that machine's count, so a disconnected WebSocket can't leak a lease. The fleet view subscribes to every machine.
  - When the count goes 0 → 1, the hub sends `RateMode { LIVE, ttl_s: 120 }`.
  - While the count stays above 0, it renews the lease every 60 s.
  - When the count goes 1 → 0, it waits 8 s, then sends `IDLE`, so the agent is idle within 10 s.
  - For the host's own machine, the same lease goes to the local scheduler.
- **Headline values** for `GET /machines` are hard-coded by metric ID in `hub/headline.rs`:
  - `cpu.usage`
  - `mem.usage`
  - the maximum `thermal.temp`
  - `net.bytes` rates summed by direction

  Everything else is rendered generically.
- **Gaps** are not stored. The UI breaks a line wherever two points are more than 2.5 × the expected interval apart.

## 7. Store

History is kept as plain data files on each host, one folder per machine and one file per day (raw and minute values) or month (hour values): [ADR 0016](decisions/0016-history-in-data-files.md) has the format, the writer, retention and sizing. It replaced an earlier SQLite plan on 2026-11-12: history only appends, reads a time range and deletes old files, and plain files make backup a folder copy.

- **Only numeric samples are stored.** State and Info values live in the hub's latest-value map; their history is out of scope for v1.
- **Tier choice** for the series endpoint: raw up to 6 hours, minute up to 3 days, hour beyond.
- **Sizing for a small fleet** (6 machines × about 100 series, mostly idle at 30 s): about 400 MB with the default retention (raw 2 days, minute 14 days, hour 1 year). Minute retention is the main lever, and the UI shows the folder's size.

## 8. Local API

Full rationale in [ADR 0006](decisions/0006-local-api-auth-and-listeners.md).

- **Contract:** the axum handlers and their serde types are annotated with `utoipa`.
  - `api/openapi.yaml` is generated from them and committed, and CI fails if it's stale. The spec can't drift from the server because it's produced from the server.
  - The TypeScript client is generated from the same file with `openapi-typescript` and `openapi-fetch`.
- **Listeners:**
  - `127.0.0.1:47471`: plain HTTP, always on.
  - `:47472`: HTTPS with the node certificate, on only when remote access is enabled. It accepts password login only, never the token.
- **Auth** ([ADR 0017](decisions/0017-local-clients-never-send-the-token.md)):
  - **The CLI and the desktop app never send the token.** They sign each request with it (`Authorization: MM-HMAC …`, `core/src/api/sign.rs`), and mm-core signs each reply (`X-MM-Proof`).
    - A signed request is accepted once, within 60 s of its time.
    - A reply without a valid proof is ignored, so a program that took the port learns and changes nothing.
  - `Authorization: Bearer <token>` still works, for scripts. It goes to whatever holds the port.
  - **Dashboard login:** `POST /api/v1/session` takes a one-time link from `mm-core open` or the app, or `{password}` on remote access, and returns `{session}`.
    - The page keeps the session in `localStorage` (kept separate per port) and sends `Authorization: Session <id>`.
    - On WebSockets it sends the subprotocol `mm.session.<id>` next to `mm.v1`.
    - No cookies, because browsers send a host's cookies to every port on it.
  - **Session lifetime:** sessions live in memory and end after 24 h unused (remote: 24 h after login), or when the process exits. The desktop shell logs in again automatically.
  - **The port is held for the whole process,** across in-process restarts.
- **Checks on every request:**
  - The `Host` header must match the listener (`127.0.0.1:47471` or `localhost:47471`). This blocks DNS rebinding.
  - A WebSocket upgrade must carry a same-origin `Origin`.
  - Login allows 5 failures per minute.
  - Passwords are hashed with `argon2` (RustCrypto, default parameters).
- **Agent role:** only `self`, `self/role`, `pairing*` and the UI shell are served. Everything else returns 404, and the UI hides those screens.

## 8a. Messages from other software (requirement 9, built in phase 4)

Full rationale in [ADR 0009](decisions/0009-messages-from-other-software.md).

```
script / app ──► mm-core send ──► POST 127.0.0.1:47471/api/v1/events ─┐
local syslog ──► 127.0.0.1:5514 (UDP/TCP, off by default) ────────────┼─► events::Ingest ──► rate limit ──► EventBatch ──► every host
OS logs (journald, Event Log, unified log) ───────────────────────────┘        (per source)      (200-message buffer while no host)
```

- **`POST /api/v1/events` takes no token.** It's what `mm-core send` uses. Three checks still apply:
  - the connection must come from loopback;
  - the `Host` header must match;
  - the request must be `Content-Type: application/json`, which a web page can't send to another origin without a CORS preflight, and we never answer preflights.
- **Origin:** messages arriving this way are marked `Origin::LOCAL`, and their `source` is whatever the sender claimed.
- **Piped input:** `mm-core send` with no message argument reads standard input line by line, sends batches of up to 50 lines or every 500 ms, and exits at end of input.
- **Syslog:** parses RFC 3164 and RFC 5424. The source is the syslog app name, and the severity maps directly. Built 2026-11-20 (below).
- **Code location:** `core/src/events/` (the buffer and rate limits; syslog and the OS sources go here too), `core/src/store/events.rs` (storage and search).

**As built (2026-11-16, first slice: `mm-core send`, carrying, storing, the Events screen).**

- **Rate limits:** 20 a minute per source and 120 a minute for all sources together, so inventing a new source for every message doesn't get round it. Within 10 s of the minute ending, one "Messages dropped" event (`suppressed: N`) stands in for the rest.
- **Limits per event:** source 64 bytes, title 200, message 8 KB, at most 32 fields. Applied where an event is made, and again by the host for events from agents.
- **Carrying:** protocol 1.3. An agent sends events only to hosts whose `Welcome` says 1.3 or later; an older host would log and drop them. Each event is numbered, and the agent remembers the newest one each host was sent, so a reconnect sends only what the host missed, from the 200-event buffer. The buffer is in memory: events not yet sent are lost if the agent itself restarts.
- **A host's own events** go straight into its store.
- **Storage:** one JSON line per event in `history/<machine>/events/<UTC day>.jsonl`. Deleting a machine's history in Settings deletes its events too, and their size counts in its "On disk". Kept 30 days, or less if history is kept less. A torn last line, from a crash mid-write, is skipped when reading.
- **Search:** `GET /api/v1/events?machine=&severity=&q=&before=&limit=`. The newest events first; `severity` means that severity and worse; every word in `q` must appear in the source, title, message or a field; `before` pages back. It reads day files newest first until it has enough (no index). On an agent it's relayed from the host (ADR 0015).
- **Events screen:** the newest 100 with search, machine and severity filters, and "Show older". It checks for new events every 15 s. Events from programs say "sent by a program" beside their claimed source (ADR 0009).

**As built (2026-11-17, second slice: OS logs, `core/src/events/os.rs`).** Each OS's log is read through its own command-line tool: no `unsafe`, no new dependency. The tool does the filtering, so only errors and worse are read at all. On by default (`os_events = false` turns it off). Events are `Origin::OS`.

| OS | How | What | `source` | `title` |
| --- | --- | --- | --- | --- |
| Linux | `journalctl -o json -f -n 0 -p 3`, streamed | priority 0-2 → critical, 3 → error | `journald:<program>` | the systemd unit |
| Windows | `wevtutil qe System` and `Application`, every 10 s, records after the last one seen | Level 1 → critical, 2 → error | `eventlog:<provider>` | `System event 7031` |
| macOS | `log stream --style ndjson`, streamed | fault → critical, error → error, **only from `os_event_processes`** | `unified:<process>` | the subsystem |

- **Starts from now:** nothing from before mm-core started is sent. Windows takes the newest record already in each log as its bookmark.
- **One source per program,** so the per-source limit (20 a minute) stops one noisy program without hiding the others. A program that never goes quiet gets its "Messages dropped" summary at the start of each new minute (before this slice, only once it went quiet), marked with the dropped events' origin.
- **macOS lists processes, empty by default:** the unified log has about 130,000 errors and faults an hour on a typical Mac, nearly all harmless (Gatekeeper, Messages, sandbox denials). `os_event_processes = ["backupd"]` sends Time Machine's, for example. Names are quoted into the `log` predicate, so one can't widen it.
- **Linux:** the unit adds `SupplementaryGroups=systemd-journal` so the `mm` user can read the system journal (`update` rewrites the unit).
- **Windows:** the service account (LocalService) reads System and Application. If a log refuses it, that's logged once and the other carries on.
- **A tool that stops** (not installed, killed, no permission) is logged with what it printed on stderr and started again a minute later.
- **Not yet:** non-ASCII Event Log text depends on `wevtutil`'s output encoding and isn't checked.

**As built (2026-11-18, third slice: choosing and deleting).**

- **Choosing what's read:** each machine chooses for itself, on itself: `mm-core os-events [on|off]`, `mm-core os-events add|remove <process>` (macOS), or Settings → OS log events on that machine's dashboard (`GET`/`PUT /api/v1/self/os-events`). Saving restarts mm-core in-process. A host never changes an agent's settings: monitoring stays read-only.
- **Deleting events, on a host:** `DELETE /api/v1/events` takes the same filters as `GET` and deletes every match, all pages. Filters: machine, source (exact), origin (`os`, `local`), severity and worse, `max_severity` and milder, words, `after`, `before`. On the Events screen events are selected like files (click, Shift-click, Cmd/Ctrl-click, Cmd/Ctrl+A, arrow keys) and deleted with the Delete key or the right-click menu (`POST /api/v1/events/delete`, one stored copy per event picked); the menu can also delete everything the filters match; `mm-core events delete` takes `--machine --source --origin --at-least --at-most --older-than --from --to --search` and asks first unless `--yes`. Not on agents (an agent never asks a host to change anything) and not over remote access, whose routes are read-only.
  - Each day file is rewritten beside itself and renamed over. A lock in the store keeps appends, deletes and retention from interleaving.
  - Fixed on the way: after a crash cut a line short, the next append was glued onto it and lost. Appends now start a new line first.
- **Help screen** (`#/help`): the mm-core commands, and how to run them on each OS.
- **No `window.confirm`:** the desktop app's webview (WKWebView on macOS) doesn't implement it and answers no, so every question behind one did nothing in the app (deleting events, changing to agent, shortening or deleting history, revoking a pairing). `ui/src/lib/ask.ts` asks in the page instead, with a `<dialog>`.

**As built (2026-11-20, fourth slice: the syslog listener, `core/src/events/syslog.rs`).**

- **Where:** UDP and TCP on `127.0.0.1` only, port 5514 by default. Off until `syslog = true` (`mm-core syslog on`, or Settings → Events); `syslog_port` changes the port (`mm-core syslog port N`, which refuses mm-core's own ports). A port that can't be had is logged, and the other protocol still listens.
- **Framing:** UDP is one message per datagram. TCP takes both RFC 6587 framings: octet counting (`<length> <message>`) when a frame starts with a digit, otherwise one message per line.
- **Parsing:** RFC 5424 when `<PRI>` is followed by `1 `; otherwise RFC 3164, where a word ending in `:` is the tag wherever it comes, because many local senders (Python's `SysLogHandler`) send only `<PRI>tag: message`. Text without a valid `<PRI>` (0–191) is kept whole, at info.
- **The event:** `Origin::Local` (any local program can send, as with `mm-core send`); source is the app name or tag, else `syslog`. Severity: emergency, alert and critical → critical; error → error; warning → warning; notice and informational → info; debug → debug. The RFC 5424 MSGID is the title. Fields: `via = syslog`, `facility`, `host` and `pid` when given, and RFC 5424 structured data, raw. The time is when it arrived; the sender's timestamp is ignored.
- **Limits:** frames over 10 KB keep their start and the rest is skipped (the event's own 8 KB limit then applies). At most 16 TCP senders at once; more are turned away, and a connection that sends no whole message for 10 minutes is closed. A length that isn't a number closes the connection. The usual rate limits apply.

## 8b. Alert rules (brief phase 5, built 2026-11-18)

`core/src/alerts.rs`. A host's own rules, in its config (`alerts = [{ metric = "disk.usage", above = 90, minutes = 10 }, …]`); nothing is sent to the machines.

- **A rule:** a metric ID above or below a number for 1 to 1440 minutes, or `offline` for some minutes; on every machine or listed ones (full IDs); warning, error or critical. Each series is its own alert (each disk, each sensor).
- **Out of the box:** disk usage over 90%, memory over 95%, and offline, each for 10 minutes. CPU is left out: a build server at 100% for hours is working, not failing.
- **Checking:** every 15 s against the hub's latest values. The minutes run while every check finds the rule broken; one that doesn't starts them again. A machine that's offline keeps its metric alerts as they were (nothing new to judge by). An offline one counts from when it was last seen, or from when this host started if it hasn't been seen since.
- **What an alert makes:** an event in the machine's history when it fires (the rule's severity) and when it ends (`Resolved: …`, info), source `alert`, `Origin::Derived`. What's firing now is in `GET /api/v1/alerts` (relayed to agents, and on remote access, read-only); `PUT /api/v1/alerts` replaces the rules (hosts only) and what was firing starts over quietly.
- **Where it shows:** a banner on the Fleet screen; Settings → Alerts and `mm-core alerts [add|remove]` to manage rules; the desktop app puts `⚠2` beside the icon and sends a notification (`tauri-plugin-notification`) for each alert that starts while it runs. Those already firing when it starts aren't notified.
- **Not kept across a restart:** what's firing lives in memory, so after a restart an alert still true fires again once its minutes pass.
- **Red values (2026-11-20), no rule needed:** whatever the dashboard shows red, a value at or above its metric's `crit` level, is an alert at the next check, severity error, titled like `CPU usage at or above 95%`. It counts the times that value went red in the last hour, and stays until the value has been clear for an hour, so a value going red and back again makes one alert with a rising count rather than a stream of them. One event when it starts, and one when it ends (`Went red N times; clear for the last hour.`). In `GET /api/v1/alerts` as `red`, apart from `firing`, so desktop apps from before red alerts aren't confused by an alert with no rule. On the Fleet screen each shows `3× in the last hour · red now` (or when it was last red). Any alert there can be closed (✕, or ✕ on the banner for all); it stays hidden in that browser until it ends and starts again.

## 9. UI and desktop shell

Decided in [ADR 0011](decisions/0011-desktop-shell.md). The app goes only on machines with a desktop, and on an agent it shows the fleet through a host ([ADR 0015](decisions/0015-fleet-view-through-a-host.md)).

- **Tauri 2, in `app/`** (its own Cargo workspace, so `mm-core` builds without a webview SDK). About 250 lines of Rust in `app/src/main.rs`.
  - **Tray / menu bar icon:** the online count and firing alerts beside the icon ("4/4 ⚠2"). The menu stays short however big the fleet: a status line ("50 machines · 3 need a look", or "All 50 machines OK"), then only the machines that need a look, red, then amber, then offline, each with its worst value (`attention` in `GET /api/v1/machines`), at most 8 and then "+N more…" (the Fleet screen). Every machine, with CPU and memory, is in an All Machines submenu. Then Open Machine Monitor, Events, Settings; Pause Notifications (1, 8 or 24 hours, in memory; alerts that start meanwhile aren't shown on resume); Start at Login; Uninstall Machine Monitor; Quit. Clicking a machine opens it. On macOS it's a menu bar app with no Dock icon.
  - **Uninstall** (Uninstall Machine Monitor → Uninstall Now, the submenu being the confirmation) is in the tray menu only, never the dashboard, which browsers and remote access also reach. It turns off Start at Login and removes the app and its own folders, never mm-core: macOS moves the app to the Trash (`/usr/bin/trash`, or Finder before macOS 15); Linux removes the package through `pkexec apt-get remove` (the system's password prompt), or says which command to run; Windows starts the installer's `uninstall.exe`, which offers to delete the app's data.
  - **How it gets data:** the Rust side reads `mm-core`'s token from its data folder and polls `GET /api/v1/machines` every 5 s, like the CLI. Polling doesn't start live mode. The menu is set once; refreshes change rows in place (an open menu still closes on macOS when a machine leaves the fleet: a known issue in muda, the menu library).
  - **The window** opens `http://127.0.0.1:<api_port>/` with a one-time login link minted with `{"app": true}`, so the token never reaches page code and the page gets no Tauri IPC. There's one copy of the frontend, embedded in `mm-core`; no CORS.
  - **Edit Config File…** (tray menu): `config.toml` in a window of its own, coloured, checked as TOML while you type (`app/src/editor.rs`, `app/dist/editor.html`). Its page ships in the app and shows nothing from other machines; the dashboard window, which does, can't use the editor's commands, and each command checks it's the editor window on its own page. Saving goes through this machine's own permission: a direct write on macOS (your file), `pkexec tee` on Linux (an administrator's password), an elevated PowerShell copy on Windows (UAC). Reading: directly where this login may (macOS; Linux through group mm), else from mm-core with `GET /api/v1/self/config`, which only signed requests may use (the app, `mm-core config`), never a browser session, so remote access can't read it; on Windows mm-core's folder is closed to everyone but administrators and mm-core. The app reads the file back to confirm; mm-core picks it up (§2) and the editor reports whether it's running with it or kept its settings, and why.
  - **Saving files:** the page's Save buttons (Script editor, Make a config) save to Downloads. The window accepts only `blob:` downloads the page made, under a plain file name, never over an existing file (`save_to` in `app/src/main.rs`).
  - **Closing the window** leaves the menu bar icon running; the page's stream closes with it, so agents leave live mode. Quit really quits.
- **Script editor and Make a config** (Settings, built 2026-11-25): write a script, or make a whole `config.toml`, for any machine, and get the commands to paste on that machine (they write the file there and back up the old config; mm-core picks it up). They only make text: nothing reaches a machine except by someone pasting there, so scripts still only get onto a machine by hand. Drafts are kept in the browser. The text and commands come from `ui/src/lib/setup.ts`, tested in `setup.test.ts`.
- **The browser dashboard can be switched off** (`dashboard = false`, `mm-core dashboard on|off`, `PUT /api/v1/self/dashboard`), live, with no restart.
  - When it's off, `mm-core` serves the pages only to the app's webview (User-Agent `MachineMonitorApp/`), refuses browser login links (`mm-core open` says so) and ends browser sessions.
  - The User-Agent check only decides who is offered the pages, which hold no data. What protects data is unchanged: every session comes from the token, and sessions made for the app are marked as such.
- **Release check:** the frontend calls the GitHub releases API (this can be turned off). The only internet call stays out of `mm-core` entirely.

## 10. Files on disk

| | Linux | macOS (LaunchAgent) | Windows |
| --- | --- | --- | --- |
| `<data>` | `/etc/mm/` (config), `/var/lib/mm/` (state) | `~/Library/Application Support/mm/` | `%ProgramData%\mm\` |
| `config.toml` | the service rewrites it when settings change from the UI; comments survive (`toml_edit`) | same | same |
| `<data>` itself | `/var/lib/mm` 0750 `mm:mm`, so history and events can't be read around the API (ADR 0017) | inside `~/Library` (0700) | ACL: LocalService + Administrators. `install`/`update` refuse it if anything inside is owned by another account, then reset what's inside (ADR 0017) |
| `node.key`, `peers/` | 0600, owned by the static `mm` user (ADR 0013) | 0600 user | ACL: LocalService + Administrators |
| `api.token` | 0640 `mm:mm`; the installer adds the installing user to group `mm` | 0600 user | ACL: + installing user's SID |
| `store.db*` | `/var/lib/mm/` | `<data>` | `<data>` |
| logs | stderr → journald | `<data>/logs/` rotating | `<data>\logs\` rotating |

macOS defaults to a LaunchAgent because Apple Silicon temperature sensors can be read without root. A LaunchDaemon is only needed for headless Macs and can come later.

## 11. Build, budgets and knobs

**Release profile:** `lto = "thin"`, `codegen-units = 1`, `strip = true`, `opt-level = 3`, `panic = "unwind"` (see section 2).

**CI:** on GitHub Actions, in the public repository only: `ci.yml` (fmt, clippy, tests and release builds on each OS) on each push and pull request, `nightly.yml` (the budget benchmark) each night, and `release.yml`, which a version tag (`v` and the version) sets off: it builds every download under the names the website links to and drafts a release with them.

**Targets.** Each builds on its own native GitHub runner, so nothing is cross-compiled except the second Mac architecture, which Apple's toolchain handles natively.

| Target | Runner | Notes |
| --- | --- | --- |
| `x86_64-unknown-linux-musl` | `ubuntu-24.04` | `apt install musl-tools`; static binary that runs on any distro |
| `aarch64-unknown-linux-musl` | `ubuntu-24.04-arm` | same |
| `aarch64-apple-darwin`, `x86_64-apple-darwin` | `macos-15` | combined with `lipo` into a universal binary |
| `x86_64-pc-windows-msvc` | `windows-2022` | |

The only C code is `ring`'s assembly, which builds with the runners' stock compilers. To try a Linux build on your Mac, use `cargo zigbuild`; you'll rarely need to.

| Budget | Risk | Plan |
| --- | --- | --- |
| Binary ≤ 15 MB | low: 1.6 MB at phase 1 (macOS arm64); rustls and axum add perhaps 3–5 MB | CI prints the size per target and fails above 15 MB |
| Agent RSS ≤ 15 MB | medium on macOS: RSS is 11.8 MB at phase 1, mostly shared system-library pages; private footprint is 4.6 MB | current-thread runtime; narrow sysinfo refreshes; never refresh processes. The benchmark gates on RSS, the stricter number. |
| Agent CPU idle ≤ 0.2 % | wakeups | one timer, aligned intervals, 15 s pings, nothing else ticking |
| Live ≤ 1 % | 1 s collection on Windows | each collector stays under 5 ms per cycle, benchmarked per collector; WMI is cached (section 3) |
| Host ≤ 40 MB + history | the writer's buffers, and one hour of one machine's values while summarising | append every 5 s; files are read as streams (ADR 0016) |

**Benchmark harness** (`core/tests/bench.rs`, marked `#[ignore]`, run with `cargo test --release --test bench -- --ignored`):

- It runs the built `mm-core` for 10 minutes in each mode and samples RSS and CPU time with `sysinfo` every 5 s.
- From phase 2 it also runs an in-process fake host to count bytes.
- It fails on any budget breach and prints a table for the phase report.

## 12. Where this departs from the brief, and decisions still pending

**Departures (decided now)**

| What | Brief | Here | Where |
| --- | --- | --- | --- |
| CPU | counters raw | `cpu.usage` gauge, computed on the agent | [0003](decisions/0003-cpu-usage-sent-as-gauge.md) |
| `Ping`/`Pong` messages | protobuf | WebSocket ping frames | [0004](decisions/0004-wire-protocol-shape.md) |
| zstd | optional in v1 | not built; the slot in `Hello` is kept | [0004](decisions/0004-wire-protocol-shape.md) |
| Sample encoding | id + labels per sample | series refs | [0004](decisions/0004-wire-protocol-shape.md) |
| Remote browser access | same port, over TLS | separate port 47472; 47471 stays loopback-only | [0006](decisions/0006-local-api-auth-and-listeners.md) |
| Labels | hash | in the series key, as JSON: `cpu.usage{"core":"3"}` | ADR 0016 |
| Requirement 3 | "hosts discover agents" | agents discover hosts; a host learns about an agent at pairing | section 5 |

**Decided in phase 1:** Apple Silicon temperatures come from sysinfo `Components`, which needs no cgo or helper binary and reported 27 sensors on the author's Mac.

The Rust brief already includes the language change ([0008](decisions/0008-rust-over-go.md)), TOML config, `utoipa`, journald through `journalctl`, and Tauri.

**Pending: decide and write the ADR in the phase where each comes up**

| Decision | Phase | Recommendation | Verify first |
| --- | --- | --- | --- |
| mDNS on Windows | 2 | `mdns-sd` ([ADR 0010](decisions/0010-mdns-library.md)); confirmed on macOS and Ubuntu | run `mm-core.exe hosts` on Windows |
| Final name | before 1.0 | — | you (licence confirmed as MIT) |
