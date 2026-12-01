# 0011 — Desktop shell: Tauri 2, loading the UI from the local mm-core

Status: Accepted · 2026-11-10 (proposed in architecture §9 in phase 1)

**Context.** The brief wants a desktop app with a tray/menu-bar icon on all three OSes that exits fully when quit, and a frontend that is also served to browsers by headless hosts. Wails was the Go-era alternative and doesn't apply to Rust.

**Decision.** Tauri 2, with the window opening `http://127.0.0.1:47471/`, the frontend that `mm-core` already serves.

- **Login:** an initialization script hands the frontend the local API token, and the frontend trades it for a session cookie (ADR 0006). There's one frontend, embedded in `mm-core`, so the app and the service can never disagree about versions, and there's no CORS to configure.
- **The shell itself** is about 150 lines of Rust: window, tray, token, and a remote capability for `127.0.0.1:47471`.
- **Closing the window hides it,** and the frontend closes its live stream when hidden, so agents return to idle. Quitting from the tray exits the whole process tree.
- **Tray summary:** the hidden frontend polls `/api/v1/machines` every 30 s and pushes the summary to the tray ("4 of 4 online") through a Tauri command.
- **Builds:** the macOS app builds on a Mac. Linux (`.deb`, AppImage) and Windows (NSIS, via `cargo-xwin`) build on a Linux build machine. Tauri marks the Windows cross-build experimental; building on Windows is the fallback.

**Alternatives.**

- Bundling the frontend inside the app: two copies to keep in step, plus CORS to the local API.
- Native apps per OS (SwiftUI, WinUI): allowed later against the same API, but three UIs for v1 is too many.

**Consequences.** The app works only where a local `mm-core` is running, which is always true once installed. An agent-only machine's app shows only that machine; ADR 0015 changed that.

**Update 2026-11-10.** As built, the window logs in with a one-time link minted with `{"app": true}`, not an injected token, so page code never sees the token and needs no Tauri capability. The tray's numbers come from the Rust side polling the local API. Browsers can be shut out per machine (`mm-core dashboard off`) while the app keeps working (architecture §9).

**Update 2026-11-11.** The consequence above, that an agent's app shows only that machine, is replaced by [ADR 0015](0015-fleet-view-through-a-host.md): an agent's `mm-core` relays the fleet view from its host, so the app shows the whole fleet on any paired desktop.
