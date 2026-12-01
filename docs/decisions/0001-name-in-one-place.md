# 0001 — Project name lives in one place

Status: Accepted · 2026-11-03

**Context.** The brief calls `machine-monitor` a placeholder. The name shows up in binary names, the mDNS service type, data paths, the launchd label and the ports.

**Decision.** `core/src/app/name.rs` holds every value derived from the name:

```rust
pub const NAME: &str = "machine-monitor";
pub const SHORT: &str = "mm";                 // binaries mm-core/mm-ui, data dir "mm", service "mm-core"
pub const MDNS_SERVICE: &str = "_mmhost._tcp.local.";
pub const AGENT_PORT: u16 = 47470;
pub const API_PORT: u16 = 47471;
pub const REMOTE_PORT: u16 = 47472;           // see 0006
pub const SERVICE_QUALIFIER: &str = "io.github.atchett";   // reverse-DNS of the GitHub owner
pub const SERVICE_APP: &str = "mm-core";                   // systemd unit mm-core.service
pub const SERVICE_ID: &str = "io.github.atchett.mm-core";  // launchd label, Windows service name
```

The Cargo package names and the Tauri, CI and installer files can't import Rust constants, so CI greps them for the same values.

The GitHub repository is `Personal-Machine-Monitor/mm-app`. Its name is independent of `NAME`, so a product rename doesn't require renaming the repository. It moved there from `Atchett/mm-app` (2026-11-30); `SERVICE_QUALIFIER` keeps the first owner's `io.github.atchett`, because installed services are found by it.

**Alternatives.** A config value. Rejected: the name never changes at runtime.

**Consequences.** A rename touches this file, the Cargo manifests, and whatever the CI grep flags.
