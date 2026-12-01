# 0002 — Service install/run via service-manager and windows-service

Status: Accepted · 2026-11-03

**Context.** `install`, `uninstall`, `run` and `status` have to work under systemd, launchd and the Windows Service Control Manager (SCM). On Windows, a service binary must also hand control to the SCM when it starts.

**Decision.**

- **macOS and Linux:** `service-manager` handles install, uninstall, start, stop and status. On macOS it installs a per-user LaunchAgent. On Linux we pass our own systemd unit, which uses `DynamicUser=yes`, `StateDirectory=mm` and `ConfigurationDirectory=mm`: systemd creates an unprivileged user and the directories, so `mm-core install` creates no accounts.
- **Windows:** `windows-service` does everything: registration through the SCM API (account `NT AUTHORITY\LocalService`, restart on failure), and the run side (the SCM dispatcher, plus a control handler that cancels the root `CancellationToken`). `service-manager`'s Windows backend shells out to `sc.exe` and can set neither the account nor restart actions, so it isn't used on Windows.
- The packages (deb/rpm postinst, MSI, pkg) create the `mm` user and group, set file ACLs and add firewall rules. `mm-core install` doesn't.

**Alternatives.**

- Hand-written unit, plist and SCM code: about 500 lines, with tests needed on each OS.
- `service-manager` alone: it doesn't implement the Windows run side.

**Consequences.** Two small crates, one per platform family. The Linux `DynamicUser` choice is revisited in phase 3, when the desktop UI's user needs group access to `api.token`. A systemd hardening directive that `service-manager` can't express gets a custom unit file shipped by the deb/rpm packages instead.
