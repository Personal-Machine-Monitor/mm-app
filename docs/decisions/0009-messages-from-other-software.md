# 0009 — Messages from other software

Status: Accepted · 2026-11-09 (protocol and API shape now; built in phase 4). `mm-core send`, the buffer and storage built 2026-11-16 (docs/architecture.md §8a); OS logs built 2026-11-17; the syslog listener 2026-11-20.

**Context.** You want scripts, apps and crash handlers on any machine to send messages (log lines, crash reports, results) into the app. The brief already has an events stream for OS logs (phase 4). Protocol 1.0 freezes at the end of phase 2, so the message format has to exist before then.

**Decision.**

1. **Messages are events.** They get `Origin::LOCAL` next to `OS` and `DERIVED`, and share the event store, search, UI and rate limits. `Event` and `EventBatch` are defined in the protocol now (envelope field 16).
2. **Three ways in:**
   - **`mm-core send`**, with the message as an argument;
   - **piped standard input**, one message per line;
   - **a syslog listener** on `127.0.0.1:5514`, UDP and TCP, off by default.

   `mm-core send` talks to the local service over `POST /api/v1/events`. That endpoint is documented as the route `mm-core send` uses, not as a supported API.
3. **Trust like syslog:** any local program may send, with no token.
   - **Web pages are kept out** by requiring loopback, a matching `Host` header and `Content-Type: application/json`, which needs a CORS preflight we never answer.
   - **Source names** are shown as claimed.
   - **Floods** are capped by the per-source rate limit (20/min, then a "suppressed N" summary), and a message is at most 8 KB.
4. **A 200-message buffer** on the agent keeps messages while no host is connected. Metrics still aren't buffered (brief), but a lost crash report is worse than a gap in a chart.

**Alternatives.**

- **Require the API token:** senders would be trusted, but every script would need sudo or admin to read the token file.
- **A supported HTTP API for apps:** not chosen for now. The endpoint exists anyway, so it can be promoted later without a protocol change.
- **Syslog from the LAN** (routers, NAS): it would mean unauthenticated network input. Left open for phase 4.

**Consequences.**

- Phase 2 adds only the protocol messages; phase 4 builds `core/src/events/ingest.rs` and `syslog.rs`.
- Any local process can write messages, including fake ones, so the UI must label local messages with their claimed source and never present them as OS events.
