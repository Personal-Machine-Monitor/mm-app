# 0008 — Rust instead of Go for mm-core

Status: Accepted · 2026-11-03

**Context.** The original brief chose Go. The hard constraints are:

- footprint on monitored machines: 15 MB RSS and a 15 MB binary;
- direct OS API work: IOKit temperatures, Win32, and later the Windows Event Log and journald.

The desktop shell is Tauri, which is Rust. The author is new to Rust but wants to learn it, and this is a home-lab project where that's a legitimate goal.

**Decision.** Write `mm-core` in Rust. Keep both briefs side by side, and keep the Go design frozen (in the private working repository; not published).

**Alternatives.** Go.

- **For Go:** faster to write; much easier for a beginner to review; trivial cross-compiling.
- **Against Go:** an estimated 10–14 MB agent RSS and 11–14 MB binary leave almost no headroom under either 15 MB limit, and OS calls need cgo or `purego`.

Rust is estimated at 3–6 MB RSS and 5–8 MB binary, with direct FFI.

**Consequences.**

- **Reviewing security code is the risk.** The pinning verifiers, SPAKE2 and the TLS accept loop are the hardest code for a beginner to judge. They're built test-first, with the attack cases from the architecture doc (section 5) written as tests.
- **Async stays at the edges.** Only `transport`, `api` and the scheduler are async. Collectors, the store, config and service code are plain synchronous Rust, and that's most of the code you'll read.
- **Cross-compiling** is avoided by building on native GitHub runners for each target (architecture doc, section 11). The remaining gotchas, musl for static Linux binaries and `ring` instead of `aws-lc-rs`, are already decided.
- **Exit point:** phase 1 has no network or security code, which makes it a cheap point to switch back. After phase 2, switching means porting real code. The Go docs don't track later changes.
