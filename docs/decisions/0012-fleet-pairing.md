# 0012 — One pairing code joins every host in the fleet

Status: Accepted · 2026-11-10

**Context.** With two hosts, every machine needs a code per host: four machines and two hosts meant six pairings in phase 2. You want setup to be easy to think about.

**Decision.** Hosts paired with each other in both directions are **co-hosts** and form a fleet. Pairing a machine with any co-host pairs it with all of them. Revoking a machine on one co-host revokes it on all of them.

- **On pairing,** the host sends the new agent its co-host list (ID, name, last address) in the final pairing message. That message travels on the channel the code just authenticated, so the agent pins those hosts with the same confidence as the first.
- **Host to host,** the host also sends each co-host a `Vouch { agent id, name }` over the connection it already has to that co-host as its agent. A host accepts a `Vouch` **only from a co-host**, a peer pinned both ways. Any other sender is ignored and logged, so an ordinary agent can't add machines.
- **When two hosts first become co-hosts,** each vouches for all its existing agents to the other, and each tells its agents about the other host in `Welcome`. That means the setup you have now joins up by itself after the update.
- **Revoking** an agent on a co-host sends `Revoke { id }` to the other co-hosts. Revoking a co-host itself only affects the machine you do it on, so it can't cascade.
- **Protocol:** two new envelope messages (`Vouch`, `Revoke`) and a co-host list in `Welcome`. These are additive, so the protocol goes to 1.1, and 1.0 peers ignore them.

**Alternatives.**

- A code per host (as now): each host decides alone, at the cost of N × M pairings.
- A shared fleet key or certificate authority: more machinery, and one leaked file compromises every machine.

**Consequences.** Trust between co-hosts is total: either can add or remove machines on the other. That is the point, and it only exists between hosts you deliberately paired both ways. Tests: one code joins both hosts; a `Vouch` from a plain agent is refused; a revoke spreads; revoking a co-host doesn't cascade.
