# 0017 — Local clients never send the token, and dashboard sessions aren't cookies

Status: Accepted · 2026-11-17 (amends ADR 0006 and ADR 0013)

**Context.** A whole-codebase security review found four ways around the local-access boundary that ADR 0013 draws. They all needed a second account on the same computer.

1. **Token sent to whatever held the port.** The CLI and the desktop app sent `Authorization: Bearer <token>` to whatever was listening on 127.0.0.1:47471. Any user can bind that port while mm-core isn't on it:
   - on a Mac, before the owner logs in;
   - anywhere, during an update, a crash, a stop, or the gap of an in-process restart.

   A program holding the port then got the token every 15 s. On Windows, the login code it sent back to `mm-core open` also went through `cmd`, which could run a command.
2. **Dashboard cookie sent to every port.** The session was a cookie for 127.0.0.1. Browsers send a host's cookies to every port on it, so a page on 127.0.0.1:8080 received it, and sessions never expired. Remote access's HTTPS cookie had the same problem on the LAN address.
3. **Windows install folder could be pre-created.** Any user can create `C:\ProgramData\mm` before install and stay its owner. An owner can always grant itself access again, and the install trusted whatever was already inside.
4. **Linux history and events readable outside the group.** They lived under a world-readable `/var/lib/mm`, around the API that guards them.

**Decision.**

- **Signed requests** (`core/src/api/sign.rs`; the app has a copy in `app/src/sign.rs` with the same test vector):
  - The CLI and the app send `Authorization: MM-HMAC <ts>.<nonce>.<mac>`, an HMAC-SHA256 over the method, path, time, nonce and body hash, keyed with the token.
  - mm-core accepts each one once, within 60 s of its time, and adds `X-MM-Proof`, an HMAC of the request's MAC, the status and the body hash.
  - Clients use a reply only if its proof checks out. A program holding the port learns nothing and is not believed.
  - `mm-core open` and the app also accept only a hex login code.
  - `Bearer` is still accepted, for scripts, and is documented as going to whatever holds the port.
  - `mm-core send` has no token by design (ADR 0009), so its events are unsigned.
- **Held port:** the API listener is bound once per process and kept across in-process restarts. No other program can take it in between.
- **Sessions:**
  - `POST /api/v1/session` takes only a one-time link (or the remote password) and returns `{session}` in the body.
  - Pages keep it in `localStorage`, which browsers keep separate per port. They send it as `Authorization: Session <id>`, and on WebSockets as the subprotocol `mm.session.<id>` next to `mm.v1`, which mm-core selects.
  - Local sessions end after 24 h unused (remote: 24 h after login) or when the process exits.
  - The paste-the-token login box is gone: a page on the port could be anyone's.
- **Windows:** `install` and `update` refuse a data folder containing anything not owned by SYSTEM, Administrators or LocalService, or anything they can't read. They then reset the permissions of everything inside, so it takes only the folder's.
- **Linux:** the data folder is 0750 `mm:mm` (`StateDirectoryMode`, reapplied at every start).

**Alternatives.**

- **A challenge before sending the token:** this still sends the token, and a port can change hands between the challenge and the request.
- **Unix sockets and named pipes:** two transport paths (ADR 0013 already turned this down), and browsers can't use them.
- **Cookies with a port-specific name or a `__Host-` prefix:** neither scopes a cookie to a port.
- **Taking ownership of a squatted Windows folder:** the files planted in it would still be trusted.

**Consequences.**

- A `localStorage` session is readable by script on the page, unlike an HttpOnly cookie. The strict CSP and the absence of `{@html}` keep script out.
- A program that holds the port while mm-core is down can still serve its own copy of the page. But it gets no token, and sessions die with the process, so any session it collects is useless.
- An older mm-core can't sign its replies, so the new CLI and app refuse it until it's updated. The CLI says so.
