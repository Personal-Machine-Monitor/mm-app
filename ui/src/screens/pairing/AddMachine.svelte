<script lang="ts">
  // Add a machine: a 6-digit code for 5 minutes, and the command to run with it. The panel notices
  // when a machine has used the code. On an agent the code is its host's (ADR 0015), and the new
  // machine joins the host's fleet.
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import PairCommands from "./PairCommands.svelte";

  let { relayed }: { relayed: boolean } = $props();

  let code = $state<string | null>(null);
  let host = $state(""); // whose code it is: this machine, or the host it relays to
  let until = $state(0);
  let now = $state(Date.now());
  let joined = $state("");
  let error = $state("");
  /** Who was already there when the code was made, to spot the newcomer. */
  let before: Set<string> | null = null;

  const left = $derived(Math.max(0, Math.round((until - now) / 1000)));
  const mmss = (s: number) => `${Math.floor(s / 60)}:${String(s % 60).padStart(2, "0")}`;

  async function newCode() {
    error = joined = "";
    const { data, error: e } = await api.POST("/api/v1/pairing/code");
    if (!data) return void (error = e?.error ?? "Couldn't open a pairing window.");
    code = data.code;
    host = data.host;
    until = Date.now() + data.expires_in_s * 1000;
    before = new Set((await present()).map((m) => m.id));
  }

  /** Who's here now: this machine's pairings, or, relayed, the host's fleet. */
  async function present(): Promise<{ id: string; name: string }[]> {
    if (relayed) return (await api.GET("/api/v1/machines")).data ?? [];
    return (await api.GET("/api/v1/pairing")).data?.peers ?? [];
  }

  async function watch() {
    if (!code) return;
    const list = await present();
    const fresh = list.find((m) => before && !before.has(m.id));
    if (fresh) {
      joined = fresh.name;
      code = null;
    }
    before = new Set(list.map((m) => m.id));
  }

  onMount(() => {
    const clock = setInterval(() => {
      now = Date.now();
      if (code && now > until) code = null;
    }, 1000);
    const poll = setInterval(watch, 3000);
    return () => {
      clearInterval(clock);
      clearInterval(poll);
    };
  });
</script>

<section class="panel">
  <h2 class="sr-only">Add a machine</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if code}
    <p>Pairing code, valid for <strong class="num">{mmss(left)}</strong>, for one machine:</p>
    <p class="code num" aria-label="Pairing code {code.split('').join(' ')}">{code}</p>
    <PairCommands {host} {code} />
    <p class="muted">If it can't find “{host}”, use {relayed ? "that host's" : "this machine's"} IP address instead. This page notices when it has joined.</p>
  {:else}
    {#if joined}<p class="success joined" role="status">✓ {joined} has joined.</p>{/if}
    <p class="muted">Get a 6-digit code, then run one command on the machine you're adding. If this host is paired both ways with another host, the one code joins both.</p>
    <button class="primary" onclick={newCode}>Get a pairing code</button>
  {/if}
</section>

<style>
  .code {
    font-size: 40px;
    font-weight: 650;
    letter-spacing: 0.12em;
    margin: 4px 0 12px;
  }
  .joined {
    font-weight: 600;
  }
</style>
