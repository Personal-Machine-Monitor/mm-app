// What the URL's hash asks for. Screens live in the hash (#/machine/<id>/cpu/24h), so a reload,
// Back and bookmarks all work without a server-side router.

export type Route =
  /** `q` is a search (#/fleet?q=web), so one can be bookmarked or shared. */
  | { screen: "fleet"; q?: string }
  | { screen: "events" }
  | { screen: "help" }
  | { screen: "pairing"; tab?: string }
  | { screen: "settings"; tab?: string }
  /** `script` picks the sub-tab on the My scripts tab (#/machine/<id>/scripts/<script>/<range>). */
  | { screen: "machine"; id: string; tab?: string; range?: string; script?: string }
  /** A one-time login link from `mm-core open` or the desktop app, and where to go after. */
  | { screen: "login"; code: string; to: string };

export function parseRoute(hash: string): Route {
  const login = hash.match(/^#login=([0-9a-f]+)(?:&to=(\/[\w/]*))?$/);
  if (login) return { screen: "login", code: login[1], to: login[2] ?? "/" };
  const machine = hash.match(/^#\/machine\/([0-9a-f]{64})(?:\/(\w+))?(?:\/([\w-]+))?(?:\/([\w-]+))?$/);
  if (machine) {
    const [, id, tab, third, fourth] = machine;
    if (tab === "scripts") return { screen: "machine", id, tab, script: third, range: fourth };
    if (!fourth) return { screen: "machine", id, tab, range: third };
  }
  if (hash === "#/events") return { screen: "events" };
  if (hash === "#/help") return { screen: "help" };
  const tabbed = hash.match(/^#\/(pairing|settings)(?:\/([\w-]+))?$/);
  if (tabbed) return { screen: tabbed[1] as "pairing" | "settings", tab: tabbed[2] };
  const search = hash.match(/^#\/fleet\?q=(.+)$/);
  if (search) return { screen: "fleet", q: safeDecode(search[1]) };
  return { screen: "fleet" };
}

function safeDecode(s: string): string {
  try {
    return decodeURIComponent(s);
  } catch {
    return s;
  }
}

/** The link to the fleet with a search, or without one. */
export function fleetHref(q: string): string {
  return q.trim() ? `#/fleet?q=${encodeURIComponent(q)}` : "#/";
}

/** The link to a machine's page, tab, time range and, on the My scripts tab, script. */
export function machineHref(id: string, tab?: string, range?: string, script?: string): string {
  const sub = tab === "scripts" ? script : undefined;
  return ["#/machine", id, tab, sub, tab && range && range !== "live" ? range : undefined].filter(Boolean).join("/");
}
