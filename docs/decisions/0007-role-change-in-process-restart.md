# 0007 — Role and config changes restart the app inside the process

Status: Accepted · 2026-11-03

**Context.** The role must be changeable from the UI without reinstalling, and modules start and stop according to the role.

**Decision.** `main` loops:

```rust
loop {
    match app::run(cfg, CancellationToken::new()).await {
        Err(e) if e.is::<Restart>() => cfg = config::load()?,
        other => return other,
    }
}
```

When the role or config changes (through `PUT /self/role`, a `ConfigUpdate`, or a UI settings change), `mm-core` writes `config.toml` and cancels the token. Every task exits on cancellation, which tests need anyway.

**Alternatives.**

- Exit and let the service manager restart the process: relies on restart policies on three OSes, and doesn't work under `mm-core run`.
- Start and stop individual modules while running: a state machine nobody needs.

**Consequences.** The UI and agent connections drop for about 200 ms and reconnect, which they must handle anyway. A task that doesn't exit on cancel shows up as a test timeout, not as a silent leak.
