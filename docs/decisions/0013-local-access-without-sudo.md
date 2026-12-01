# 0013 — Everyday commands and the app need no sudo or Administrator shell

Status: Accepted · 2026-11-10 (supersedes the Linux `DynamicUser` note in ADR 0002) · Hardened by [ADR 0017](0017-local-clients-never-send-the-token.md): the token is never sent, the data folder is 0750, and Windows checks who owns it

**Context.** In phase 2 the local API token belonged to the service account. So every command needed `sudo` on Linux and an Administrator PowerShell on Windows, and the desktop app couldn't read the token at all.

**Decision.**

- **Linux:** the service runs as a static system user and group `mm` instead of a `DynamicUser`.
  - `mm-core install` creates the user if it's missing, and adds the user who ran `sudo` (`$SUDO_USER`) to group `mm`.
  - The token is mode 0640, group `mm`. `node.key` and `peers/` stay owner-only.
  - systemd moves the state directory back from `/var/lib/private/mm` to `/var/lib/mm` by itself when `DynamicUser` is switched off.
  - Group membership takes effect at the user's next login.
- **Windows:** `install` creates the token before starting the service, and grants the installing user read access to that one file. The key and peers stay LocalService/Administrators only.
- **macOS:** unchanged. The service already runs as you; the token stays mode 0600.
- **Still needs elevation:** `install`, `uninstall` and `update`, because they change system services.

**Alternatives.**

- A Unix-socket API authenticated by peer credentials: no token on Linux or macOS, but Windows would need named pipes and the browser path still needs tokens. That makes two auth paths instead of one.
- Making the token world-readable: then any local program could pair, revoke or change roles.

**Consequences.** Anyone in group `mm` (Linux), or the installing user (Windows), can drive the local API, including pairing and role changes. That's the intended set of people. Run `mm-core update` once per Linux machine to migrate from `DynamicUser`.
