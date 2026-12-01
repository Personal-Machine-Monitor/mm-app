import { describe, expect, it } from "vitest";
import { configProblem, exampleOf, configToml, draftProblem, execOf, installConfig, installScript, newConfig, splitArgs, testScript, tomlString, type Draft } from "./setup";

const ping: Draft = { name: "ping", os: "linux", body: "#!/bin/sh\necho hi\n", args: '192.168.0.1 "a b"', interval_s: 60, timeout_s: 30 };

describe("scripts", () => {
  it("splits arguments, keeping quoted ones together", () => {
    expect(splitArgs(`1.1.1.1  "two words" 'x y' z`)).toEqual(["1.1.1.1", "two words", "x y", "z"]);
  });

  it("makes the [[exec]] command for each OS", () => {
    expect(execOf(ping).command).toEqual(["/usr/local/lib/mm/scripts/ping.sh", "192.168.0.1", "a b"]);
    expect(execOf({ ...ping, os: "macos" }, "sam").command[0]).toBe("/Users/sam/Library/Application Support/mm/scripts/ping.sh");
    expect(execOf({ ...ping, os: "windows" }).command.slice(0, 7)).toEqual([
      "powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "C:\\ProgramData\\mm\\scripts\\ping.ps1", "192.168.0.1",
    ]);
  });

  it("checks what mm-core would refuse", () => {
    expect(draftProblem(ping)).toBe("");
    expect(draftProblem({ ...ping, name: "Ping!" })).toBe(`The name can't have "P", "!": only lowercase letters, digits, - and _.`);
    expect(draftProblem({ ...ping, name: "my ping" })).toMatch(/can't have space/);
    expect(draftProblem({ ...ping, name: "ping.sh" })).toMatch(/file ending/);
    expect(draftProblem({ ...ping, name: "" })).toMatch(/Give the script a name/);
    expect(draftProblem({ ...ping, name: "a".repeat(33) })).toMatch(/at most 32/);
    expect(draftProblem({ ...ping, timeout_s: 90 })).toMatch(/stopped/);
  });

  it("writes the script with a here-document that its text can't end early", () => {
    const cmd = installScript({ ...ping, body: "echo a\nMM_END\necho b\n" });
    expect(cmd).toContain("sudo tee \"/usr/local/lib/mm/scripts/ping.sh\" >/dev/null <<'MM_END2'\necho a\nMM_END\necho b\nMM_END2");
    expect(cmd).toContain('sudo chmod 755 "/usr/local/lib/mm/scripts/ping.sh"');
  });

  it("uses $HOME on a Mac and a here-string on Windows", () => {
    expect(installScript({ ...ping, os: "macos" }, "sam")).toContain('tee "$HOME/Library/Application Support/mm/scripts/ping.sh"');
    expect(installScript({ ...ping, os: "windows" })).toContain("[IO.File]::WriteAllText('C:\\ProgramData\\mm\\scripts\\ping.ps1', @'\n#!/bin/sh\necho hi\n'@)");
    expect(testScript(ping)).toBe('mm-core exec test "/usr/local/lib/mm/scripts/ping.sh" 192.168.0.1 "a b"');
  });
});

describe("config file", () => {
  it("writes keys before tables, and only collectors that differ", () => {
    const f = newConfig("linux");
    f.role = "host";
    f.name = 'Office "A"';
    f.collectors.thermal.enabled = false;
    f.collectors.disk.interval_s = "60";
    f.exec = [execOf(ping)];
    f.alerts = [{ metric: "offline", minutes: 10, severity: "warning" }];
    expect(configToml(f)).toBe(
      [
        'role = "host"',
        'name = "Office \\"A\\""',
        "discovery = true",
        "dashboard = true",
        "os_events = true",
        "syslog = false",
        "history_days = 365",
        'alerts = [{ metric = "offline", minutes = 10, severity = "warning" }]',
        "",
        "[collectors.disk]",
        "enabled = true",
        "interval_s = 60",
        "",
        "[collectors.thermal]",
        "enabled = false",
        "",
        "[[exec]]",
        'name = "ping"',
        'command = ["/usr/local/lib/mm/scripts/ping.sh", "192.168.0.1", "a b"]',
        "interval_s = 60",
        "timeout_s = 30",
        "",
      ].join("\n"),
    );
  });

  it("leaves history and alerts out on an agent", () => {
    const toml = configToml({ ...newConfig("linux"), alerts: [{ metric: "offline", minutes: 5 }] });
    expect(toml).not.toMatch(/history_days|alerts/);
  });

  it("refuses what would stop mm-core starting", () => {
    expect(configProblem(newConfig("linux"))).toBe("");
    expect(configProblem({ ...newConfig("linux"), role: "host", history_days: 0 })).toMatch(/History/);
    const f = newConfig("linux");
    f.collectors.cpu.interval_s = "-5";
    expect(configProblem(f)).toMatch(/CPU/);
    expect(configProblem({ ...newConfig("macos"), user: "a/b" })).toMatch(/user name/);
  });

  it("escapes Windows paths and DEL in strings", () => {
    expect(tomlString("C:\\x\x7f")).toBe('"C:\\\\x\\u007f"');
  });

  it("writes the disks to ignore, once each", () => {
    const f = { ...newConfig("macos"), ignore_disks: "/Volumes/Backup\n\n /Volumes/My Disk \n/Volumes/Backup" };
    expect(configToml(f)).toContain('ignore_disks = ["/Volumes/Backup", "/Volumes/My Disk"]\n');
    expect(configToml(newConfig("macos"))).not.toContain("ignore_disks");
  });

  it("backs up, writes and keeps the file mm's", () => {
    const cmd = installConfig(newConfig("linux")).split("\n");
    expect(cmd[0]).toBe('sudo cp "/etc/mm/config.toml" "/etc/mm/config.toml.bak" 2>/dev/null');
    expect(cmd.at(-1)).toBe('sudo chown mm:mm "/etc/mm/config.toml"');
  });
});

describe("examples", () => {
  it("reads what an example measures and where it runs", () => {
    const e = exampleOf("t.sh", "#!/bin/sh\n# Trash: how much\n# is in it.\n#\n# Runs on: Linux, macOS\n#\n#   [[exec]]\n");
    expect(e.about).toBe("Trash: how much is in it.");
    expect(e.runs).toEqual(["macos", "linux"]);
    expect(exampleOf("x.ps1", "# Ping (Windows)\n").runs).toEqual([]);
  });

  it("every example in the repo says where it runs", () => {
    const files = import.meta.glob("../../../examples/exec/*", { query: "?raw", import: "default", eager: true }) as Record<string, string>;
    expect(Object.keys(files).length).toBeGreaterThan(10);
    for (const [path, body] of Object.entries(files)) {
      const e = exampleOf(path, body);
      expect(e.runs.length, path).toBeGreaterThan(0);
      expect(e.runs.includes("windows"), path).toBe(path.endsWith(".ps1"));
      expect(e.about.length, path).toBeGreaterThan(20);
    }
  });
});
