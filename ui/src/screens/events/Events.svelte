<script lang="ts">
  // Events from the fleet (docs/architecture.md §8a): messages programs sent with `mm-core send`,
  // and errors from each machine's OS log. Newest first; checks for new ones every 15 s. On a
  // host (not over remote access) events can be selected like files (click, Shift-click,
  // Cmd/Ctrl-click, Cmd/Ctrl+A) and deleted with the Delete key or the right-click menu, which
  // can also delete everything the filters match.
  import { onMount, untrack } from "svelte";
  import { api, REMOTE, type MachineSummary, type SelfInfo, type StoredEvent } from "../../lib/api";
  import { ask } from "../../lib/ask";
  import Tip from "../../widgets/Tip.svelte";

  let { me }: { me: SelfInfo } = $props();

  const REFRESH_MS = 15_000;

  /** A shown event; `uid` tells apart events that are otherwise identical. */
  type Row = StoredEvent & { uid: number };
  let uids = 0;
  const rows = (page: StoredEvent[]): Row[] => page.map((e) => ({ ...e, uid: ++uids }));

  let events = $state<Row[]>([]);
  let machines = $state<MachineSummary[]>([]);
  let error = $state("");
  let loaded = $state(false);
  let more = $state(false); // there may be older ones
  let open = $state(new Set<number>());
  let selected = $state(new Set<number>());
  let anchor = $state<number | null>(null); // where a Shift-click range starts
  let menu = $state<{ x: number; y: number } | null>(null);

  let search = $state("");
  let machine = $state("");
  let severity = $state("");
  let origin = $state("");
  let source = $state("");
  let from = $state(""); // YYYY-MM-DD, this browser's time zone
  let to = $state("");
  let notice = $state("");
  const canDelete = $derived(me.role !== "agent" && !REMOTE);
  const filtered = $derived(Boolean(search || machine || severity || origin || source || from || to));

  /** The severity choice as the API's pair: this and worse, this and milder. */
  const SEVERITIES: Record<string, { severity?: string; max_severity?: string; label: string }> = {
    "": { label: "Any severity" },
    "info-only": { max_severity: "info", label: "Info only" },
    "warning-down": { max_severity: "warning", label: "Warnings and milder" },
    warning: { severity: "warning", label: "Warnings and worse" },
    error: { severity: "error", label: "Errors and worse" },
    critical: { severity: "critical", label: "Critical only" },
  };
  const day = (d: string) => new Date(`${d}T00:00:00`).getTime(); // local midnight

  /** The filters as the API's query: the same for showing and deleting. */
  function filters() {
    const { severity: min, max_severity } = SEVERITIES[severity] ?? {};
    return {
      q: search.trim() || undefined,
      machine: machine || undefined,
      severity: min,
      max_severity,
      origin: origin || undefined,
      source: source.trim() || undefined,
      after: from ? day(from) : undefined,
      before: to ? day(to) + 86_400_000 : undefined,
    };
  }
  const sources = $derived([...new Set(events.map((e) => e.source))].sort());

  const PAGE = 100;
  const names = $derived(new Map(machines.map((m) => [m.id, m.name])));
  const key = (e: StoredEvent) => `${e.machine}/${e.ts_ms}/${e.source}/${e.message}`;

  async function fetchEvents(before?: number) {
    const f = filters();
    const query = { ...f, before: before !== undefined && f.before !== undefined ? Math.min(before, f.before) : (before ?? f.before), limit: PAGE };
    const { data, error: e } = await api.GET("/api/v1/events", { params: { query } });
    error = e?.error ?? "";
    return data ?? null;
  }

  /** The newest page, for new filters. */
  async function load() {
    const page = await fetchEvents();
    if (page) {
      events = rows(page);
      more = page.length === PAGE;
      selected = new Set();
      anchor = null;
    }
    loaded = true;
  }

  /** New events since the last look go on top; older pages already shown stay. */
  async function refresh() {
    const page = await fetchEvents();
    if (!page) return;
    const seen = new Set(events.map(key));
    const fresh = page.filter((e) => !seen.has(key(e)));
    if (fresh.length) events = [...rows(fresh), ...events];
  }

  async function older() {
    const page = await fetchEvents(events.at(-1)?.ts_ms);
    if (!page) return;
    events = [...events, ...rows(page)];
    more = page.length === PAGE;
  }

  function toggle(e: Row) {
    const next = new Set(open);
    if (!next.delete(e.uid)) next.add(e.uid);
    open = next;
  }

  /** Like a file list: a click picks one, Cmd/Ctrl-click adds or removes, Shift-click a range. */
  function pick(e: Row, ev: MouseEvent | KeyboardEvent) {
    if (!canDelete) return;
    if (ev.shiftKey && anchor !== null) {
      const ids = events.map((r) => r.uid);
      const [a, b] = [ids.indexOf(anchor), ids.indexOf(e.uid)].sort((x, y) => x - y);
      if (a >= 0) {
        selected = new Set([...(ev.metaKey || ev.ctrlKey ? selected : []), ...ids.slice(a, b + 1)]);
        return;
      }
    }
    if (ev.metaKey || ev.ctrlKey) {
      const next = new Set(selected);
      if (!next.delete(e.uid)) next.add(e.uid);
      selected = next;
    } else {
      selected = new Set([e.uid]);
    }
    anchor = e.uid;
  }

  function onmenu(e: Row, ev: MouseEvent) {
    if (!canDelete) return;
    ev.preventDefault();
    if (!selected.has(e.uid)) {
      selected = new Set([e.uid]);
      anchor = e.uid;
    }
    menu = { x: Math.min(ev.clientX, innerWidth - 260), y: Math.min(ev.clientY, innerHeight - 140) };
  }

  const plural = (n: number) => `${n.toLocaleString()} event${n === 1 ? "" : "s"}`;

  async function deleteSelected() {
    menu = null;
    const picked = events.filter((e) => selected.has(e.uid));
    if (!picked.length || !(await ask(`Delete ${plural(picked.length)}? This can't be undone.`, "Delete", true))) return;
    notice = error = "";
    const { data, error: e } = await api.POST("/api/v1/events/delete", {
      body: { events: picked.map(({ uid: _, ...stored }) => stored) },
    });
    if (e) {
      error = e.error;
      return;
    }
    events = events.filter((r) => !selected.has(r.uid));
    selected = new Set();
    anchor = null;
    notice = `Deleted ${plural(data.deleted)}.`;
  }

  async function deleteMatching() {
    menu = null;
    const what = filtered
      ? "every event that matches the filters, on all pages (not only the ones shown)"
      : "EVERY stored event, from every machine";
    if (!(await ask(`Delete ${what}? This can't be undone.`, "Delete all", true))) return;
    notice = "";
    const { data, error: e } = await api.DELETE("/api/v1/events", { params: { query: filters() } });
    error = e?.error ?? "";
    if (data) notice = `Deleted ${plural(data.deleted)}.`;
    await load();
  }

  function onkeydown(ev: KeyboardEvent) {
    if (ev.key === "Escape") {
      menu = null;
      selected = new Set();
      return;
    }
    // typing in the filters, or a dialog open: those keys aren't for the list
    const t = ev.target as HTMLElement;
    if (!canDelete || t.closest("input, select, textarea, dialog")) return;
    if ((ev.key === "Delete" || ev.key === "Backspace") && selected.size) {
      ev.preventDefault();
      void deleteSelected();
    } else if (ev.key.toLowerCase() === "a" && (ev.metaKey || ev.ctrlKey)) {
      ev.preventDefault();
      selected = new Set(events.map((e) => e.uid));
    } else if ((ev.key === "ArrowDown" || ev.key === "ArrowUp") && events.length) {
      ev.preventDefault();
      const at = events.findIndex((e) => e.uid === anchor);
      const next = events[Math.max(0, Math.min(events.length - 1, at + (ev.key === "ArrowDown" ? 1 : -1)))];
      pick(next, ev);
      document.getElementById(`event-${next.uid}`)?.scrollIntoView({ block: "nearest" });
    }
  }

  // filters reload, the search after a pause in typing
  let typing: ReturnType<typeof setTimeout> | undefined;
  $effect(() => {
    void [machine, severity, origin, from, to];
    untrack(load); // the search box has its own pause, below

  });
  function onsearch() {
    clearTimeout(typing);
    typing = setTimeout(load, 300);
  }

  onMount(() => {
    api.GET("/api/v1/machines").then(({ data }) => (machines = data ?? []));
    const timer = setInterval(refresh, REFRESH_MS);
    return () => clearInterval(timer);
  });

  function when(ms: number) {
    const d = new Date(ms);
    const today = new Date().toDateString() === d.toDateString();
    return today
      ? d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })
      : d.toLocaleString([], { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
  }
</script>

<div class="title-row">
  <h1>
    Events
    <Tip
      label="events"
      text="Messages from the machines in the fleet, newest first: errors from each machine's OS log, and messages programs send with mm-core send (for example a backup script reporting a failure; the source shown is whatever the program said it was). Hosts keep events for 30 days; to delete some sooner, filter to them and choose Delete matching."
    />
  </h1>
  <div class="tools">
    <input type="search" placeholder="Search events" aria-label="Search events" bind:value={search} oninput={onsearch} />
    <select bind:value={machine} aria-label="Machine">
      <option value="">All machines</option>
      {#each machines as m (m.id)}<option value={m.id}>{m.name}</option>{/each}
    </select>
    <select bind:value={severity} aria-label="Severity">
      {#each Object.entries(SEVERITIES) as [value, s] (value)}<option {value}>{s.label}</option>{/each}
    </select>
    <select bind:value={origin} aria-label="Type">
      <option value="">Any type</option>
      <option value="os">OS logs</option>
      <option value="local">Sent by programs</option>
    </select>
    <input class="source" placeholder="Source" aria-label="Source (exact)" list="event-sources" bind:value={source} oninput={onsearch} />
    <datalist id="event-sources">{#each sources as s (s)}<option value={s}></option>{/each}</datalist>
    <label class="date">From <input type="date" bind:value={from} max={to || undefined} /></label>
    <label class="date">To <input type="date" bind:value={to} min={from || undefined} /></label>
  </div>
</div>

{#if error}<p class="error" role="alert">{error}</p>{/if}
{#if notice}<p class="success" role="status">{notice}</p>{/if}
{#if canDelete && events.length}
  <p class="muted hint-row">
    {#if selected.size}
      {plural(selected.size)} selected ·
      <button class="link danger-text" onclick={deleteSelected}>Delete</button> ·
      <button class="link" onclick={() => (selected = new Set())}>Clear</button>
    {:else}
      Click to select, Shift- or {navigator.platform.startsWith("Mac") ? "⌘" : "Ctrl"}-click for more; then press Delete or right-click. Double-click shows all of one.
    {/if}
  </p>
{/if}

{#if events.length}
  <!-- svelte-ignore a11y_no_noninteractive_element_interactions (the list's keys are on the window) -->
  <ol class="panel list" role="listbox" aria-label="Events" aria-multiselectable={canDelete}>
    {#each events as e (e.uid)}
      {@const expanded = open.has(e.uid)}
      <!-- svelte-ignore a11y_click_events_have_key_events (arrow keys, Delete and Cmd+A on the window) -->
      <li
        id="event-{e.uid}"
        class="sev-{e.severity}"
        class:picked={selected.has(e.uid)}
        role="option"
        aria-selected={selected.has(e.uid)}
        onclick={(ev) => pick(e, ev)}
        oncontextmenu={(ev) => onmenu(e, ev)}
      >
        <button class="row" onclick={() => (canDelete ? null : toggle(e))} ondblclick={() => (canDelete ? toggle(e) : null)} aria-expanded={expanded}>
          <span class="sev">{e.severity}</span>
          <span class="what">
            <span class="headline">{e.title || e.message}</span>
            <span class="muted meta">
              {names.get(e.machine) ?? e.machine.slice(0, 8)} · {e.source}{e.origin === "local" ? " (sent by a program)" : ""}
            </span>
          </span>
          <time class="muted" datetime={new Date(e.ts_ms).toISOString()}>{when(e.ts_ms)}</time>
        </button>
        {#if e.title && e.message}
          <pre class:clamped={!expanded}>{e.message}</pre>
        {/if}
        {#if expanded && e.fields && Object.keys(e.fields).length}
          <dl>
            {#each Object.entries(e.fields) as [k, v] (k)}<dt>{k}</dt><dd>{v}</dd>{/each}
          </dl>
        {/if}
      </li>
    {/each}
  </ol>
  {#if more}<button class="older" onclick={older}>Show older</button>{/if}
  {#if menu}
    <div class="menu panel" role="menu" style:left="{menu.x}px" style:top="{menu.y}px">
      <button role="menuitem" class="danger-text" onclick={deleteSelected}>Delete {plural(selected.size)}</button>
      <button role="menuitem" onclick={() => ((selected = new Set(events.map((r) => r.uid))), (menu = null))}>Select all shown</button>
      <button role="menuitem" class="danger-text" onclick={deleteMatching}>
        {filtered ? "Delete everything matching the filters…" : "Delete every stored event…"}
      </button>
    </div>
  {/if}
{:else if loaded && !error}
  <section class="panel empty">
    {#if filtered}
      <p class="muted">No events match.</p>
    {:else}
      <p>No events yet.</p>
      <p class="muted">
        Errors from each machine's OS log appear here as they happen (see <a href="#/help">Help</a> to choose what's read).
        Programs on any machine in the fleet can send one too, for example at the end of a backup script:
      </p>
      <pre>mm-core send --source backup --severity error --title "Nightly backup" "Disk full"</pre>
      <p class="muted">Or pipe a program's output in, one event per line:</p>
      <pre>rsync -a /data /backup 2&gt;&amp;1 | mm-core send --source rsync</pre>
    {/if}
  </section>
{/if}

<svelte:window {onkeydown} onclick={() => (menu = null)} onscroll={() => (menu = null)} />

<style>
  .title-row {
    display: flex;
    align-items: baseline;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 12px;
    margin-bottom: 16px;
  }
  h1 {
    margin: 0;
  }
  .tools {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  input,
  select {
    padding: 4px 8px;
  }
  input {
    width: 180px;
  }
  input.source {
    width: 140px;
  }
  .date {
    display: flex;
    align-items: center;
    gap: 4px;
    font-size: 13px;
    color: var(--muted);
  }
  .date input {
    width: auto;
  }
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  li {
    border-top: 1px solid var(--border);
    border-left: 3px solid transparent;
    padding: 10px 14px;
  }
  li:first-child {
    border-top: 0;
  }
  li.sev-warning {
    border-left-color: var(--warn);
  }
  li.sev-error,
  li.sev-critical {
    border-left-color: var(--bad);
  }
  li.picked {
    background: color-mix(in srgb, var(--accent) 16%, transparent);
  }
  li {
    user-select: none;
  }
  li.picked pre,
  li pre {
    user-select: text;
  }
  .hint-row {
    margin: 0 0 8px;
    font-size: 12px;
  }
  .link {
    all: unset;
    cursor: pointer;
    text-decoration: underline;
  }
  .danger-text {
    color: var(--bad);
  }
  .menu {
    position: fixed;
    z-index: 20;
    display: flex;
    flex-direction: column;
    min-width: 240px;
    padding: 4px;
  }
  .menu button {
    all: unset;
    padding: 7px 10px;
    border-radius: 6px;
    cursor: pointer;
    font-size: 13px;
  }
  .menu button:hover,
  .menu button:focus-visible {
    background: var(--track);
  }
  .row {
    all: unset;
    box-sizing: border-box;
    display: flex;
    align-items: baseline;
    gap: 12px;
    width: 100%;
    cursor: pointer;
  }
  .row:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: 2px;
  }
  .sev {
    flex: none;
    width: 64px;
    font-size: 12px;
    text-transform: capitalize;
    color: var(--muted);
  }
  .sev-warning .sev {
    color: var(--warn);
  }
  .sev-error .sev,
  .sev-critical .sev {
    color: var(--bad);
    font-weight: 600;
  }
  .what {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .headline {
    font-weight: 500;
    overflow-wrap: anywhere;
  }
  .meta,
  time {
    font-size: 12px;
  }
  time {
    flex: none;
    white-space: nowrap;
  }
  pre {
    margin: 6px 0 0 76px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    font-size: 13px;
  }
  pre.clamped {
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  dl {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 2px 12px;
    margin: 8px 0 0 76px;
    font-size: 12px;
  }
  dt {
    color: var(--muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .older {
    margin-top: 12px;
  }
  .empty pre {
    margin: 4px 0 12px;
    padding: 8px 10px;
    background: var(--track);
    border-radius: 6px;
    overflow-x: auto;
    white-space: pre;
  }
  @media (max-width: 600px) {
    .sev {
      width: auto;
    }
    pre,
    dl {
      margin-left: 0;
    }
  }
</style>
