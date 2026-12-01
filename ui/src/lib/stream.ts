// The live stream (WS /api/v1/stream). While it's open the watched machines collect every second
// (live mode), so it closes whenever the page is hidden and reopens when it's visible again
// (ADR 0011). Updates are handed over at most once a second, to keep the UI's own CPU low.
import { session, type Update } from "./api";

const FLUSH_MS = 1000;
const RETRY_MS = 2000;

export function openStream(machines: string[] | null, onUpdates: (updates: Update[]) => void): () => void {
  let ws: WebSocket | null = null;
  let buffer: Update[] = [];
  let stopped = false;
  let retry: ReturnType<typeof setTimeout> | undefined;

  const url = () => {
    const q = machines ? `?machines=${machines.join(",")}` : "";
    return `${location.protocol === "https:" ? "wss" : "ws"}://${location.host}/api/v1/stream${q}`;
  };

  const connect = () => {
    if (stopped || document.hidden || ws) return;
    // browsers can't put headers on a WebSocket: the session rides as a subprotocol (mm-core
    // answers with mm.v1)
    ws = new WebSocket(url(), ["mm.v1", `mm.session.${session()}`]);
    ws.onmessage = (e) => buffer.push(JSON.parse(e.data) as Update);
    ws.onclose = () => {
      ws = null;
      if (!stopped && !document.hidden) retry = setTimeout(connect, RETRY_MS);
    };
  };

  const disconnect = () => {
    clearTimeout(retry);
    ws?.close();
    ws = null;
  };

  const onVisibility = () => (document.hidden ? disconnect() : connect());
  const timer = setInterval(() => {
    if (buffer.length) {
      const batch = buffer;
      buffer = [];
      onUpdates(batch);
    }
  }, FLUSH_MS);

  document.addEventListener("visibilitychange", onVisibility);
  connect();
  return () => {
    stopped = true;
    clearInterval(timer);
    document.removeEventListener("visibilitychange", onVisibility);
    disconnect();
  };
}
