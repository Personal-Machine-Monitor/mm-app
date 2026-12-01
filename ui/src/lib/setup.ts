// Script and config files for a machine, made here and put there by hand: Settings → Script editor
// and Make a config. Nothing here changes any machine; it only makes text, and the commands to paste
// on the machine itself (docs/collectors.md). Pure functions, so setup.test.ts can check the text.

export type Os = "macos" | "linux" | "windows";
export const OS_LABEL: Record<Os, string> = { macos: "macOS", linux: "Linux", windows: "Windows" };

export type Role = "agent" | "host" | "both";
export const COLLECTORS = ["cpu", "mem", "disk", "net", "thermal", "system"] as const;
export const COLLECTOR_LABEL: Record<string, string> = {
  cpu: "CPU",
  mem: "Memory",
  disk: "Storage",
  net: "Network",
  thermal: "Temperatures",
  system: "System",
};

/** A script being written (kept in this browser only). */
export interface Draft {
  name: string;
  os: Os;
  body: string;
  args: string;
  interval_s: number;
  timeout_s: number;
  /** The systems it runs on, when it came from an example. */
  runs?: Os[];
}

export interface Example {
  file: string;
  body: string;
  /** Its first comment paragraph: what it measures. */
  about: string;
  runs: Os[];
}

/** An example script's description and systems, from its comments ("# Runs on: Linux, macOS"). */
export function exampleOf(file: string, body: string): Example {
  const lines = body.split("\n").filter((l) => !l.startsWith("#!"));
  const end = lines.findIndex((l) => !l.startsWith("#") || l.trim() === "#");
  const about = lines
    .slice(0, end < 0 ? undefined : end)
    .map((l) => l.replace(/^#\s?/, ""))
    .join(" ");
  const said = body.match(/^# Runs on: (.+)$/m)?.[1].split(",").map((s) => s.trim()) ?? [];
  const runs = (Object.keys(OS_LABEL) as Os[]).filter((o) => said.includes(OS_LABEL[o]));
  return { file, body, about, runs };
}

/** An [[exec]] entry. */
export interface Exec {
  name: string;
  command: string[];
  interval_s: number;
  timeout_s: number;
}

export interface Rule {
  metric: string;
  above?: number | null;
  below?: number | null;
  minutes: number;
  machines?: string[];
  severity?: string;
}

export interface ConfigForm {
  os: Os;
  /** macOS: the account mm-core runs as, for the absolute paths in the file */
  user: string;
  role: Role;
  name: string;
  discovery: boolean;
  dashboard: boolean;
  history_days: number;
  os_events: boolean;
  os_event_processes: string;
  syslog: boolean;
  /** disks not reported, one mount point a line (they may contain spaces) */
  ignore_disks: string;
  collectors: Record<string, { enabled: boolean; interval_s: string }>;
  exec: Exec[];
  /** hosts: rules carried over from a machine; null leaves mm-core's defaults */
  alerts: Rule[] | null;
}

export const INTERVAL = [5, 86_400] as const;
export const TIMEOUT = [1, 600] as const;
const HISTORY_DAYS = 365; // core/src/store KEEP_DAYS_DEFAULT

export function newConfig(os: Os): ConfigForm {
  return {
    os,
    user: "",
    role: "agent",
    name: "",
    discovery: true,
    dashboard: true,
    history_days: HISTORY_DAYS,
    os_events: true,
    os_event_processes: "",
    syslog: false,
    ignore_disks: "",
    collectors: Object.fromEntries(COLLECTORS.map((c) => [c, { enabled: true, interval_s: "" }])),
    exec: [],
    alerts: null,
  };
}

const home = (os: Os, user: string) => (os === "macos" ? `/Users/${user || "YOUR-NAME"}` : "");

/** Where scripts go: only an administrator can change them there (docs/collectors.md). */
export function scriptsDir(os: Os, user = ""): string {
  return { macos: `${home(os, user)}/Library/Application Support/mm/scripts`, linux: "/usr/local/lib/mm/scripts", windows: "C:\\ProgramData\\mm\\scripts" }[os];
}

export function configPath(os: Os, user = ""): string {
  return { macos: `${home(os, user)}/Library/Application Support/mm/config.toml`, linux: "/etc/mm/config.toml", windows: "C:\\ProgramData\\mm\\config.toml" }[os];
}

export const fileName = (d: Pick<Draft, "name" | "os">) => `${d.name || "script"}.${d.os === "windows" ? "ps1" : "sh"}`;

export function scriptPath(d: Pick<Draft, "name" | "os">, user = ""): string {
  return `${scriptsDir(d.os, user)}${d.os === "windows" ? "\\" : "/"}${fileName(d)}`;
}

/** Arguments as typed: split on spaces, "quoted" or 'quoted' kept together. */
export function splitArgs(s: string): string[] {
  return [...s.matchAll(/"([^"]*)"|'([^']*)'|(\S+)/g)].map((m) => m[1] ?? m[2] ?? m[3]);
}

/** The [[exec]] command: PowerShell scripts go through PowerShell; the script is its own argument. */
export function execOf(d: Draft, user = ""): Exec {
  const path = scriptPath(d, user);
  const args = splitArgs(d.args);
  const command = d.os === "windows" ? ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", path, ...args] : [path, ...args];
  return { name: d.name, command, interval_s: d.interval_s, timeout_s: d.timeout_s };
}

/** What's wrong with a draft, as mm-core would say, or "". */
/** What's wrong with a script name, saying which characters, or "". */
export function nameProblem(name: string): string {
  if (!name) return "Give the script a name: lowercase letters, digits, - and _.";
  if (/\.(sh|ps1)$/i.test(name)) return "Leave off the file ending: it's added for you.";
  if (name.length > 32) return "The name is at most 32 characters.";
  const bad = [...new Set(name.replace(/[a-z0-9_-]/g, ""))];
  if (!bad.length) return "";
  const shown = bad.map((c) => (c === " " ? "space" : `"${c}"`)).join(", ");
  return `The name can't have ${shown}: only lowercase letters, digits, - and _.`;
}

export function draftProblem(d: Draft): string {
  const n = nameProblem(d.name);
  if (n) return n;
  if (!(d.interval_s >= INTERVAL[0] && d.interval_s <= INTERVAL[1])) return "It runs every 5 to 86400 seconds.";
  if (!(d.timeout_s >= TIMEOUT[0] && d.timeout_s <= TIMEOUT[1]) || d.timeout_s > d.interval_s)
    return "It's stopped after 1 to 600 seconds, and no longer than it runs every.";
  if (!d.body.trim()) return "The script is empty.";
  return "";
}

/**
 * What mm-core would refuse in this config, or "". A file it can't read stops it starting, so the
 * page gives no install command until this is "".
 */
export function configProblem(f: ConfigForm): string {
  if (f.os === "macos" && f.user && !/^[\w.-]+$/.test(f.user)) return "A Mac user name is letters, digits, . - and _.";
  if (f.role !== "agent" && !(Number.isInteger(f.history_days) && f.history_days >= 1 && f.history_days <= 3650))
    return "History is kept for 1 to 3650 days.";
  if (diskList(f).some((m) => m.length > 1024)) return "A disk to ignore is at most 1024 characters.";
  for (const c of COLLECTORS) {
    const every = f.collectors[c]?.interval_s;
    if (every !== "" && every != null && !(Number.isInteger(Number(every)) && Number(every) >= 1))
      return `${COLLECTOR_LABEL[c]}: "every" is a whole number of seconds, or empty.`;
  }
  for (const e of f.exec) {
    const n = nameProblem(e.name);
    if (n) return `Script "${e.name}": ${n}`;
  }
  if (new Set(f.exec.map((e) => e.name)).size < f.exec.length) return "Two scripts have the same name.";
  return "";
}

/** A TOML basic string. JSON's escapes are TOML's too; TOML also wants DEL escaped. */
export const tomlString = (s: string) => JSON.stringify(s).replace(/\x7f/g, "\\u007f");
const tomlArray = (a: string[]) => `[${a.map(tomlString).join(", ")}]`;

export function execToml(e: Exec): string {
  return `[[exec]]\nname = ${tomlString(e.name)}\ncommand = ${tomlArray(e.command)}\ninterval_s = ${e.interval_s}\ntimeout_s = ${e.timeout_s}\n`;
}

function ruleToml(r: Rule): string {
  const parts = [`metric = ${tomlString(r.metric)}`];
  if (r.above != null) parts.push(`above = ${Number(r.above)}`);
  if (r.below != null) parts.push(`below = ${Number(r.below)}`);
  parts.push(`minutes = ${Math.round(r.minutes)}`);
  if (r.machines?.length) parts.push(`machines = ${tomlArray(r.machines)}`);
  if (r.severity) parts.push(`severity = ${tomlString(r.severity)}`);
  return `{ ${parts.join(", ")} }`;
}

/** The whole config.toml. Keys before tables, as TOML needs. */
const diskList = (f: ConfigForm) => [...new Set((f.ignore_disks ?? "").split("\n").map((m) => m.trim()).filter(Boolean))];

export function configToml(f: ConfigForm): string {
  const hosts = f.role !== "agent";
  const out = [`role = ${tomlString(f.role)}`];
  if (f.name.trim()) out.push(`name = ${tomlString(f.name.trim())}`);
  out.push(`discovery = ${f.discovery}`, `dashboard = ${f.dashboard}`, `os_events = ${f.os_events}`);
  const procs = f.os_event_processes.split(/[\s,]+/).filter(Boolean);
  if (f.os === "macos" && procs.length) out.push(`os_event_processes = ${tomlArray(procs)}`);
  out.push(`syslog = ${f.syslog}`);
  const disks = diskList(f);
  if (disks.length) out.push(`ignore_disks = ${tomlArray(disks)}`);
  if (hosts) {
    out.push(`history_days = ${Math.round(f.history_days)}`);
    if (f.alerts) out.push(`alerts = [${f.alerts.map(ruleToml).join(", ")}]`);
  }
  for (const c of COLLECTORS) {
    const set = f.collectors[c];
    const every = Number(set?.interval_s);
    if (!set || (set.enabled && !every)) continue;
    out.push("", `[collectors.${c}]`, `enabled = ${set.enabled}`);
    if (set.enabled && every > 0) out.push(`interval_s = ${Math.round(every)}`);
  }
  for (const e of f.exec) out.push("", execToml(e).trimEnd());
  return out.join("\n") + "\n";
}

/** A here-document end marker the text doesn't contain on a line of its own. */
function marker(text: string): string {
  const lines = new Set(text.split(/\r?\n/));
  let m = "MM_END";
  for (let n = 2; lines.has(m); n++) m = `MM_END${n}`;
  return m;
}

const withNewline = (s: string) => (s.endsWith("\n") ? s : s + "\n");
/** Double-quoted for sh; a leading $HOME is left to expand (macOS paths). */
const shQuote = (s: string) => {
  const [lead, rest] = s.startsWith("$HOME") ? ["$HOME", s.slice(5)] : ["", s];
  return `"${lead}${rest.replace(/(["\\$`])/g, "\\$1")}"`;
};
const psQuote = (s: string) => `'${s.replace(/'/g, "''")}'`;

/**
 * Writes `text` to `path` on the machine, to paste in its terminal. PowerShell's here-string
 * can't hold a line starting with '@; the editor says so rather than this guessing.
 */
function writeFile(os: Os, path: string, text: string, mode?: string): string {
  if (os === "windows") return `[IO.File]::WriteAllText(${psQuote(path)}, @'\n${withNewline(text)}'@)`;
  const end = marker(text);
  const p = os === "macos" ? path.replace(/^\/Users\/[^/]+/, "$HOME") : path;
  const sudo = os === "linux" ? "sudo " : "";
  const write = `${sudo}tee ${shQuote(p)} >/dev/null <<'${end}'\n${withNewline(text)}${end}`;
  return mode ? `${write}\n${sudo}chmod ${mode} ${shQuote(p)}` : write;
}

export function psHereStringProblem(text: string): string {
  return /^'@/m.test(text) ? "A line can't start with '@ in a script pasted into PowerShell." : "";
}

/** Puts the script in its folder on the machine. */
export function installScript(d: Draft, user = ""): string {
  const dir = scriptsDir(d.os, user);
  const path = scriptPath(d, user);
  if (d.os === "windows") return `New-Item -ItemType Directory -Force ${psQuote(dir)} | Out-Null\n${writeFile("windows", path, d.body)}`;
  const mkdir = d.os === "linux" ? `sudo mkdir -p ${shQuote(dir)}` : `mkdir -p ${shQuote(dir.replace(/^\/Users\/[^/]+/, "$HOME"))}`;
  return `${mkdir}\n${writeFile(d.os, path, d.body, "755")}`;
}

export function testScript(d: Draft, user = ""): string {
  const path = scriptPath(d, user);
  const args = splitArgs(d.args);
  if (d.os === "windows") return ["mm-core", "exec", "test", path, ...args].map((a) => (/[\s'"]/.test(a) ? psQuote(a) : a)).join(" ");
  const p = d.os === "macos" ? path.replace(/^\/Users\/[^/]+/, "$HOME") : path;
  return ["mm-core exec test", shQuote(p), ...args.map((a) => (/^[\w./:@=+-]+$/.test(a) ? a : shQuote(a)))].join(" ");
}

/** Keeps the old file as config.toml.bak and writes the new one; mm-core sees it and restarts with it. */
export function installConfig(f: ConfigForm): string {
  const text = configToml(f);
  const path = configPath(f.os, f.user);
  if (f.os === "windows")
    return [`Copy-Item ${psQuote(path)} ${psQuote(path + ".bak")} -ErrorAction SilentlyContinue`, writeFile("windows", path, text)].join("\n");
  const p = f.os === "macos" ? path.replace(/^\/Users\/[^/]+/, "$HOME") : path;
  const sudo = f.os === "linux" ? "sudo " : "";
  const lines = [`${sudo}cp ${shQuote(p)} ${shQuote(p + ".bak")} 2>/dev/null`, writeFile(f.os, path, text)];
  // mm-core saves its own settings changes into the file, as the mm user
  if (f.os === "linux") lines.push(`sudo chown mm:mm ${shQuote(p)}`);
  return lines.join("\n");
}

/** Saves text as a file (the browser's downloads; the desktop app's Downloads folder). */
export function saveFile(name: string, text: string) {
  const url = URL.createObjectURL(new Blob([text], { type: "text/plain" }));
  const a = Object.assign(document.createElement("a"), { href: url, download: name });
  document.body.append(a);
  a.click();
  a.remove();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}

/** Reads a value kept in this browser; storage can be unavailable (a private window). */
export function load<T>(key: string, fallback: T): T {
  try {
    const raw = localStorage.getItem(key);
    return raw ? (JSON.parse(raw) as T) : fallback;
  } catch {
    return fallback;
  }
}

export function keep(key: string, value: unknown) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // kept until the page is closed
  }
}
