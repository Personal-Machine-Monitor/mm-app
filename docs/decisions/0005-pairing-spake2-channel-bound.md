# 0005 — Pairing: SPAKE2 bound to the TLS session, pin the handshake certificates

Status: Accepted · 2026-11-09 (built in phase 2; proposed 2026-11-03)

**Context.** A 6-digit code carries only 20 bits of entropy. Any scheme that sends a MAC or hash of the code lets a man in the middle brute-force it offline in milliseconds, which is why the brief asks for a PAKE. There's a second risk: a relay that terminates TLS separately with each side and passes the PAKE messages through untouched. Unless the PAKE is bound to the TLS session, both sides would end up pinning the attacker's certificates.

**Decision.**

- Use SPAKE2 from RustCrypto's `spake2` crate, with the Ed25519 group.
- Run it over `wss://host:47470/v1/pair`, where both sides present their long-term node certificates.
- **Binding to the TLS session**, which defeats the relay:
  - The SPAKE2 identities are the two node IDs as seen in this TLS session.
  - The key-confirmation MACs (HMAC-SHA256 over the role name plus the 32-byte TLS exporter `"mm pairing v1"`) cover the exporter.
- **Pinning:** after confirmation, each side pins the certificate its peer presented in that same handshake. No separate certificate exchange is needed.
- **Limits:** three failures void the code, and a code lasts 5 minutes.
- **Storage:** pins live in `peers/<node_id>.json`, and revoking a pairing deletes the file.

The full flow is in the architecture doc, section 5.

**Alternatives.**

- CPace: a better-specified modern PAKE, but there's no maintained, widely used Rust crate yet.
- OPAQUE (`opaque-ke`, audited): it's built for client/server password login, not for pairing two peers with a one-time code. Heavier than we need.
- A longer code (10 base32 characters) with an HMAC: no PAKE needed, but the brief fixes 6 digits, and longer codes are worse to type.

**As built (phase 2).**

- **Node ID:** the node ID is the SHA-256 of the node's certificate, not of its public key. The certificate is generated once and never reissued, so it's just as stable, and our code never has to parse certificates. rustls still checks every handshake signature against the key inside the certificate. A test presents a pinned peer's certificate without its key and is refused.
- **Peer files:** a peer file stores the node ID as the pin, not the certificate.
- **Tag order:** the host sends its confirmation tag first. Any attempt that ends without success after the agent's first message counts against the code, including hanging up after reading the host's tag; otherwise a guesser could test guesses offline for free. There's a test for this.
- **Review of the `spake2` crate (0.4.0), 2026-11-09.** The crate states it has never had an independent audit. I read its key path (`lib.rs`, `ed25519.rs`, about 1,000 lines):
  - standard SPAKE2 A/B with separate blinding points M and N;
  - the scalar from the system random number generator (`OsRng`);
  - point decoding through `curve25519-dalek` 4, which rejects malformed encodings;
  - message length and side marker checked before use;
  - the final key is SHA-256 over the code's hash, both identities' hashes, both messages and the shared point, the same transcript as python-spake2 and magic-wormhole.

  It doesn't explicitly reject small-subgroup points. That doesn't matter here: the tags still depend on the code and on our secret scalar.

  No problems found. This review is not an audit, so revisit if the crate is ever audited or replaced.

**Consequences.**

- An attacker gets at most 3 online guesses per code, about a 3-in-10⁶ chance.
