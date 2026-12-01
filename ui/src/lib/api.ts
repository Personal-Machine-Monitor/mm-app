// The local API (api/openapi.yaml). Types are generated: `npm run gen`.
import createClient from "openapi-fetch";
import type { components, paths } from "./api.d";

// No cookies: the browser would send one for 127.0.0.1 to every port on it, where any program
// could collect it. The session lives in this page's storage, which browsers keep per port.
export const api = createClient<paths>({ baseUrl: "", credentials: "omit" });

const SESSION_KEY = "mm.session";

/** This page's session, or "" (storage can be unavailable, e.g. in a private window). */
export function session(): string {
  try {
    return localStorage.getItem(SESSION_KEY) ?? "";
  } catch {
    return memory;
  }
}
let memory = "";
function setSession(id: string) {
  memory = id;
  try {
    if (id) localStorage.setItem(SESSION_KEY, id);
    else localStorage.removeItem(SESSION_KEY);
  } catch {
    // kept in memory only: this tab stays logged in until it's reloaded
  }
}

/** Served by remote access (HTTPS from another computer): password login, viewing only. */
export const REMOTE = location.protocol === "https:";

/** Shown in the desktop app's window (app/src/main.rs), not a browser. */
export const IN_APP = navigator.userAgent.includes("MachineMonitorApp/");

/** Fired when the session is gone (mm-core restarted, or was updated): the app shows Login. */
export const UNAUTHORIZED = "mm-unauthorized";
api.use({
  onRequest({ request }) {
    const id = session();
    if (id) request.headers.set("Authorization", `Session ${id}`);
    return request;
  },
  onResponse({ request, response }) {
    if (response.status === 401 && !request.url.endsWith("/api/v1/session")) {
      setSession("");
      dispatchEvent(new Event(UNAUTHORIZED));
    }
  },
});

type S = components["schemas"];
export type MachineSummary = S["MachineSummary"];
export type MachineDetail = S["MachineDetail"];
export type MetricDesc = S["MetricDesc"];
export type Sample = S["Sample"];
export type SelfInfo = S["SelfInfo"];
export type Update = S["Update"];
export type History = S["History"];
export type SeriesHistory = S["SeriesHistory"];
export type StoredEvent = S["StoredEvent"];
export type AlertRule = S["Rule"];
export type Firing = S["Firing"];
export type Red = S["Red"];

/** Trades a one-time link code (`mm-core open`, the desktop app) or, over remote access, the
 * password for a session; the status code on failure. */
export async function login(body: { link?: string; password?: string }): Promise<number | true> {
  const { data, response } = await api.POST("/api/v1/session", { body });
  if (!data) return response.status;
  setSession(data.session);
  return true;
}
