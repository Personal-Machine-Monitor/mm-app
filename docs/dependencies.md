# Dependencies

Each dependency has to justify itself here. Add its row in the same PR that adds the dependency. Enable only the crate features we use (for example tokio's `rt`, `net`, `time`, `macros` and `sync`, not `full`).

## mm-core (Rust)

| Crate | Why | Phase |
| --- | --- | --- |
| `sysinfo` | base metrics on all three OSes (brief); without the `multithread` feature, which would pull in rayon | 1 |
| `tokio` (current-thread) | async runtime for timers, network and the API | 1 |
| `tokio-util` | `CancellationToken` for shutdown and restart ([ADR 0007](decisions/0007-role-change-in-process-restart.md)) | 1 |
| `anyhow` | error plumbing in a binary crate | 1 |
| `serde`, `serde_json` | `dump`, the API and canonical label JSON | 1 |
| `serde_urlencoded` | query strings relayed to a host (ADR 0015); already built as part of axum | 4 |
| `toml` | read `config.toml` | 1 |
| `toml_edit` | rewrite `config.toml` from the UI without losing comments | 3 |
| `tracing`, `tracing-subscriber` | structured logs (brief) | 1 |
| `service-manager` | install, uninstall and status on macOS and Linux ([ADR 0002](decisions/0002-service-management.md)) | 1 |
| `windows-service` | Windows service registration and the SCM run side ([ADR 0002](decisions/0002-service-management.md)) | 1 |
| `prost` | wire encoding (brief, [ADR 0004](decisions/0004-wire-protocol-shape.md)) | 2 |
| `tokio-tungstenite` | agent↔host WebSocket ([ADR 0004](decisions/0004-wire-protocol-shape.md)) | 2 |
| `rustls` (`ring` provider), `tokio-rustls` | mTLS with custom pinning verifiers; `ring` avoids the cmake/NASM build of `aws-lc-rs` | 2 |
| `rcgen` | generate the self-signed node certificate | 2 |
| `sha2`, `hmac` | node IDs and pairing key confirmation | 2 |
| `spake2` | pairing PAKE ([ADR 0005](decisions/0005-pairing-spake2-channel-bound.md)) | 2 |
| `mdns-sd` | mDNS, pending the phase 2 spike | 2 |
| `axum` (`ws`), `hyper-util` | local API, and the host receiver's accept loop | 2 |
| `utoipa` | generate `openapi.yaml` from code ([ADR 0006](decisions/0006-local-api-auth-and-listeners.md)) | 2 |
| `argon2` | password hashing for remote login | 3 |
| `rust-embed` | embed the UI bundle in the binary | 3 |
| `rusqlite` (`bundled`) | history store | 4 |

**Build-time only:** `prost-build`, used only when regenerating with `MM_REGEN_PROTO=1`.

**Rejected, and what we use instead**

| Rejected | Instead |
| --- | --- |
| `clap` | `std::env::args` (five subcommands) |
| `tracing-appender` | 40-line size-based writer (`tracing-appender` rotates by time, not size) |
| `serde_yaml` | archived, so the config moved to TOML |
| `inventory`, `linkme` (registration magic) | an explicit `collectors::all()` list |
| `aws-lc-rs` | `ring` |
| `zstd` | not needed ([ADR 0004](decisions/0004-wire-protocol-shape.md)) |
| a journald crate | `journalctl` subprocess (built 2026-11-17, §8a) |
| `wevtapi` through `windows`/`windows-sys` | `wevtutil` polled every 10 s: the subscription API needs `unsafe` FFI, and the codebase has none |

## Tooling

`rustfmt`, `clippy`, `cargo-zigbuild` (optional, for local Linux builds on a Mac).

## UI

| Package | Why |
| --- | --- |
| `svelte`, `vite`, `typescript` | frontend (brief) |
| `uplot` | charts (brief) |
| `openapi-typescript`, `openapi-fetch` | client generated from `api/openapi.yaml` |
| `tauri` 2, `@tauri-apps/cli`, `@tauri-apps/api` | desktop shell |

## Desktop app (Rust, `app/`)

| Crate | Why |
| --- | --- |
| `tauri`, `tauri-plugin-autostart` | the shell and start-at-login ([ADR 0011](decisions/0011-desktop-shell.md)) |
| `tauri-plugin-notification` | desktop notifications for alerts (Tauri's own plugin; architecture §8b) |
| `ureq` (no TLS), `serde`, `serde_json`, `toml` | talk to the local API, and read mm-core's port from its config |
| `hmac`, `sha2`, `getrandom` | sign requests and check mm-core's signed replies, so the token is never sent ([ADR 0017](decisions/0017-local-clients-never-send-the-token.md)). The same RustCrypto crates mm-core uses for pairing; `sha2` and `getrandom` were already in the app's build |
