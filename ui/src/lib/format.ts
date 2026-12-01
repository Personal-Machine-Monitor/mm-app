// Values for people, by UCUM unit: SI prefixes for rates, IEC for sizes (brief: UI behaviour).
// Same rules as the CLI (core/src/cli.rs `fmt`).

function scaled(x: number, base: number, units: string[]): string {
  let i = 0;
  while (Math.abs(x) >= base && i + 1 < units.length) {
    x /= base;
    i++;
  }
  return `${x.toFixed(i === 0 && Number.isInteger(x) ? 0 : 1)} ${units[i]}`;
}

export function fmt(value: number | null | undefined, unit: string): string {
  if (value == null || !Number.isFinite(value)) return "–";
  switch (unit) {
    case "%":
      return `${value.toFixed(1)}%`;
    case "Cel":
      return `${value.toFixed(0)}°C`;
    case "By/s":
      return scaled(value, 1000, ["B/s", "kB/s", "MB/s", "GB/s"]);
    case "By":
      return scaled(value, 1024, ["B", "KiB", "MiB", "GiB", "TiB"]);
    case "bit/s":
      return scaled(value, 1000, ["bit/s", "kbit/s", "Mbit/s", "Gbit/s"]);
    case "s":
      return duration(value);
    default: {
      // any other unit (a script's "ms", "h") is shown after the number
      const n = Number.isInteger(value) || Math.abs(value) >= 100 ? value.toFixed(0) : value.toFixed(2);
      return unit && unit !== "1" ? `${n} ${unit}` : n;
    }
  }
}

/** Uptime-style: "3d 4h", "5h 12m", "42m". */
export function duration(secs: number): string {
  const d = Math.floor(secs / 86400);
  const h = Math.floor((secs % 86400) / 3600);
  const m = Math.floor((secs % 3600) / 60);
  if (d > 0) return `${d}d ${h}h`;
  if (h > 0) return `${h}h ${m}m`;
  return `${m}m`;
}

/** A series key: metric id plus labels, in a stable order. */
export function seriesKey(id: string, labels: Record<string, string>): string {
  const parts = Object.keys(labels)
    .sort()
    .map((k) => `${k}=${labels[k]}`);
  return parts.length ? `${id}{${parts.join(",")}}` : id;
}

export function labelText(labels: Record<string, string>): string {
  return Object.keys(labels)
    .sort()
    .map((k) => labels[k])
    .join(" · ");
}

/** Higher is worse: "bad" at `crit`, "warn" at `warn` (a metric's levels), else "ok". */
export function level(value: number | null | undefined, warn?: number | null, crit?: number | null): "ok" | "warn" | "bad" {
  if (value == null) return "ok";
  if (crit != null && value >= crit) return "bad";
  if (warn != null && value >= warn) return "warn";
  return "ok";
}

const OS_NAME: Record<string, string> = { macos: "macOS", linux: "Linux", windows: "Windows" };

export function osName(os: string): string {
  return OS_NAME[os] ?? os;
}

/** "macOS 26.6.2", but "Windows 10 Pro" as it is: that version already names its OS. */
export function osLine(os: string, version: string): string {
  const name = osName(os);
  return version.toLowerCase().startsWith(name.toLowerCase()) ? version : `${name} ${version}`;
}
