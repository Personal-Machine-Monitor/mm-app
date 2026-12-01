<script lang="ts">
  // The page: the top bar and whichever screen the URL asks for.
  import { onMount } from "svelte";
  import Header from "./Header.svelte";
  import { api, login, UNAUTHORIZED, type SelfInfo } from "./lib/api";
  import { parseRoute } from "./lib/route";
  import Events from "./screens/events/Events.svelte";
  import Fleet from "./screens/fleet/Fleet.svelte";
  import Help from "./screens/Help.svelte";
  import Login from "./screens/Login.svelte";
  import Machine from "./screens/machine/Machine.svelte";
  import Pairing from "./screens/pairing/Pairing.svelte";
  import Settings from "./screens/settings/Settings.svelte";

  let me = $state<SelfInfo | null>(null);
  let needLogin = $state(false);
  let hash = $state(location.hash);
  const route = $derived(parseRoute(hash));

  /** Logs in from a one-time link if the URL has one, then finds out who this machine is. */
  async function start() {
    const link = parseRoute(location.hash);
    if (link.screen === "login") {
      await login({ link: link.code });
      hash = `#${link.to}`;
      history.replaceState(null, "", hash); // the code works once: drop it from the URL
    }
    const { data, response } = await api.GET("/api/v1/self");
    needLogin = response.status === 401;
    me = data ?? null;
  }

  /**
   * Checks who this machine is every few seconds: a hand edit of config.toml restarts mm-core with
   * it (a new name or role shows here), and one with a mistake is reported.
   */
  async function recheck() {
    if (!me) return;
    try {
      const { data } = await api.GET("/api/v1/self");
      if (data && JSON.stringify(data) !== JSON.stringify(me)) me = data;
    } catch {
      // mm-core is restarting: next time
    }
  }

  function onhashchange() {
    hash = location.hash;
    if (route.screen === "login") start(); // a login link opened in a tab that's already here
  }

  onMount(() => {
    start();
    // the session is gone (mm-core restarted, or was updated): show Login
    const loggedOut = () => {
      needLogin = true;
      me = null;
    };
    addEventListener(UNAUTHORIZED, loggedOut);
    const timer = setInterval(recheck, 10_000);
    return () => {
      removeEventListener(UNAUTHORIZED, loggedOut);
      clearInterval(timer);
    };
  });
</script>

<svelte:window {onhashchange} />

{#if needLogin}
  <Login onlogin={start} />
{:else if me}
  <Header {me} screen={route.screen} />
  <main>
    {#if me.config_problem}
      <p class="panel problem" role="alert">
        <strong>config.toml has a mistake,</strong> so mm-core is still using its settings from before the edit. Fix the file and
        it's picked up within a few seconds; until then, mm-core won't start with it after a restart.
        <code>{me.config_problem}</code>
      </p>
    {/if}
    {#if route.screen === "pairing"}
      <Pairing {me} tab={route.tab} />
    {:else if route.screen === "settings"}
      <Settings {me} tab={route.tab} onchange={start} />
    {:else if route.screen === "help"}
      <Help {me} />
    {:else if !me.fleet}
      <section class="note">
        <h1>{me.name} isn't paired with a host yet</h1>
        <p class="muted">Pair it with a host on <a href="#/pairing">Pairing</a> to see the fleet here, or make it a host itself in <a href="#/settings">Settings</a>.</p>
      </section>
    {:else if route.screen === "events"}
      <Events {me} />
    {:else if route.screen === "machine"}
      <!-- a different machine is a fresh page: its live values and history start over -->
      {#key route.id}
        <Machine id={route.id} tab={route.tab} range={route.range} script={route.script} />
      {/key}
    {:else}
      <!-- a search typed into the address starts the page over with it -->
      {#key route.screen === "fleet" && route.q}
        <Fleet q={route.screen === "fleet" ? route.q : ""} />
      {/key}
    {/if}
  </main>
{/if}

<style>
  main {
    max-width: 1280px;
    margin: 0 auto;
    padding: 24px;
  }
  .problem {
    border-color: var(--bad);
  }
  .problem code {
    display: block;
    margin-top: 8px;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .note {
    max-width: 560px;
  }
  .note h1 {
    font-size: 20px;
  }
</style>
