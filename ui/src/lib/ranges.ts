// The time ranges a machine's charts can show. "Live" is the last few minutes from the stream;
// the others read the host's history (ADR 0016), which picks raw, minute or hour values to suit.

const HOUR = 3_600_000;
const DAY = 24 * HOUR;

/** How far back live charts reach: what the stream keeps (lib/recent.ts KEEP, one a second). */
export const LIVE_MS = 5 * 60_000;

export interface Range {
  key: string;
  label: string;
  /** How far back from now; 0 for live. */
  ms: number;
}

export const RANGES: Range[] = [
  { key: "live", label: "Live", ms: 0 },
  { key: "1h", label: "1 h", ms: HOUR },
  { key: "24h", label: "24 h", ms: DAY },
  { key: "7d", label: "7 d", ms: 7 * DAY },
  { key: "30d", label: "30 d", ms: 30 * DAY },
  { key: "1y", label: "1 y", ms: 365 * DAY },
];

/** The range a URL names; live if it names none (or one that doesn't exist). */
export function rangeOf(key: string | undefined): Range {
  return RANGES.find((r) => r.key === key) ?? RANGES[0];
}
