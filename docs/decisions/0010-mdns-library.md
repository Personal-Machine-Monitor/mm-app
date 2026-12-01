# 0010 — mDNS with mdns-sd

Status: Accepted · 2026-11-09. Ubuntu 24.04 (desktop and server) confirmed 2026-11-10: both found the Mac host by name. Windows is not yet checked.

**Context.** Hosts advertise `_mmhost._tcp` and agents browse for it (brief: discovery). Each OS already runs its own mDNS responder on UDP 5353: mDNSResponder on macOS, dnscache on Windows, and usually avahi on Linux. A pure-Rust library has to share that port, not replace the responder.

**Decision.** Use `mdns-sd` 0.21.

- It's pure Rust and runs one thread with no async runtime of its own. It advertises with every interface's addresses (`enable_addr_auto`).
- Advertisements carry the node ID and display name in TXT records (`v=1`, `id`, `name`).
- Agents only use a discovered address for a host they have already pinned, and the TLS pin still decides. A spoofed advertisement can at worst cause a failed connection.
- If the responder can't start, mm-core logs a warning and carries on without discovery. Pairing by `address[:port]` always works.

**Spike result (macOS, 2026-11-09).**

- A host advertised while mDNSResponder was running, and macOS's own `dns-sd -B _mmhost._tcp` listed it on three interfaces.
- A second process on the same Mac found it within a second, and paired using its name (`mm-core pair spike-host <code>`).
- Address choice: the browser prefers LAN addresses over link-local and loopback ones.

**Alternatives.**

- `libp2p/zeroconf`: a fork of an unmaintained library, last checked for the Go design.
- Using each OS's own responder through FFI (dns_sd, DNS-SD on Windows, avahi): three code paths, and avahi isn't always installed.

**Consequences.**

- One small dependency.
- Windows and Linux coexistence is confirmed in the real-machine runs.
- Networks that block multicast (some Wi-Fi, VLANs, Docker bridges) need the address form of `mm-core pair`.
