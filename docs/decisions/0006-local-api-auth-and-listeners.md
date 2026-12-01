# 0006 — Local API: code-first spec, cookie sessions, separate remote port

Status: Accepted · 2026-11-03 · Auth amended by [ADR 0017](0017-local-clients-never-send-the-token.md): signed requests, header sessions, no cookies

**Context.** `api/openapi.yaml` is the contract every UI builds against. The original brief serves local and remote access on port 47471, with remote access over TLS. Browser WebSockets can't send an `Authorization` header.

**Decision.**

1. **The spec is generated from the code.** Handlers and types are annotated with `utoipa`. `openapi.yaml` is generated from them and committed, and CI fails if it's stale. The committed file is still the published contract the TypeScript client is generated from (`openapi-typescript` + `openapi-fetch`), but it can't drift from the server.
2. **Two listeners:**
   - `127.0.0.1:47471`: plain HTTP, always on.
   - `:47472`: HTTPS with the node certificate, on only when remote access is enabled.

   Separate ports mean no sniffing whether a connection is TLS or plain HTTP, and no reasoning about which source addresses may use plain HTTP.
3. **Auth:**
   - `POST /api/v1/session` sets an HttpOnly, SameSite=Strict cookie, used by both UIs and the stream. It takes either `{token}` (loopback only) or `{password}`.
   - CLI clients send a Bearer token instead.
   - Passwords are hashed with `argon2`.
4. **Request checks:**
   - Reject any request whose `Host` header doesn't match the listener; this blocks DNS rebinding against loopback.
   - WebSocket upgrades must carry a same-origin `Origin`.
   - Login allows 5 failures per minute.

**Alternatives.**

- Spec-first, with a contract test that loads the YAML and checks routes against it: more code. Rust server generators from OpenAPI are immature.
- One port, telling TLS from plain HTTP by the first byte: it works, but the cleverness lives in the listener.

**Consequences.**

- Remote users browse to `https://host:47472` and accept a self-signed certificate. `mm-core status` prints its fingerprint so they can check it.
- Changing the API means editing Rust and regenerating the spec, never editing the YAML by hand.
- The `session` endpoint is new; it isn't in the brief's endpoint table.
