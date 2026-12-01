# 0014 — A fleet file: the fleet you want, applied like a config file

Status: Accepted · 2026-11-10

**Context.** You want to describe the whole fleet in one TOML file, the way people write a Compose file or an Ansible inventory, and have a command make it so. Pairing codes work, but they're imperative: one step per machine, done once and gone, with nothing to read back later.

**Decision.** `fleet.toml` lists machines by **node ID**. The same file is copied to every machine and applied there.

```toml
[[machine]]
name    = "web1"
id      = "7a6a509b…"        # full 64-hex node ID
role    = "both"             # agent | host | both
address = "192.168.0.50"     # optional; discovery finds it otherwise
```

- **`mm-core fleet export`** writes the file from a host's current pairings, plus that host itself. Nobody types an ID.
- **`mm-core fleet apply fleet.toml`** works out what this machine's own entry means:
  - sets this machine's role and display name;
  - pins every machine it should report to, and every machine that should report to it;
  - lists pairings that aren't in the file, and revokes them with `--prune`.

  Applying twice changes nothing.
- **`mm-core fleet status fleet.toml`** shows each machine: expected, pinned, online.

**Why it's safe without a secret.** A node ID is the SHA-256 of a certificate whose key never leaves its machine. Listing an ID means "trust the holder of that key", like an SSH `authorized_keys` line. The file is public data: a leaked copy lets nobody add a machine, because a stranger's ID isn't in it. Changing your own copy only affects machines you apply it on. Applying needs the local API, the same right as pairing.

**Alternatives.**

- A shared fleet secret in the file: one leaked copy compromises the fleet (ADR 0012 rejected this).
- Codes only: fine for one-off additions, and they stay. Both end up as the same pins.

**Consequences.**

- A new machine still has to be installed before its ID exists; the install prints the ID.
- Fleet pairing (ADR 0012) carries pins between co-hosts, so applying on one host is enough for hosts.
- Explicit `apply` clears a revocation for listed machines, as pairing with a code does.
