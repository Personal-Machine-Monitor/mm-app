<script lang="ts">
  // Remote access: the dashboard over HTTPS from other computers, behind a password.
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import type { components } from "../../lib/api.d";

  type RemoteInfo = components["schemas"]["RemoteInfo"];

  let remote = $state<RemoteInfo | null>(null);
  let password = $state("");
  let again = $state("");
  let error = $state("");
  let saved = $state("");

  async function load() {
    remote = (await api.GET("/api/v1/remote")).data ?? null;
  }
  onMount(load);

  /** Turning it on or off restarts the HTTPS listener: give it a moment, then look again. */
  async function set(enabled: boolean, newPassword?: string) {
    error = saved = "";
    const { error: err } = await api.PUT("/api/v1/remote", { body: { enabled, password: newPassword } });
    if (err) return void (error = err.error);
    password = again = "";
    saved = enabled ? "Remote access is starting…" : "Remote access is off.";
    setTimeout(() => {
      load();
      if (enabled) saved = "Remote access is on.";
    }, 2500);
  }

  function savePassword(e: SubmitEvent) {
    e.preventDefault();
    if (password !== again) return void (error = "The two passwords differ.");
    set(true, password);
  }
</script>

<section class="panel">
  <h2 class="sr-only">Remote access</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if saved}<p class="success" role="status">{saved}</p>{/if}
  <p class="hint muted">The dashboard over HTTPS from other computers on your network, behind a password. For machines with no screen, like a server. Viewing and pairing codes only: settings stay here.</p>

  {#if remote?.enabled && remote.fingerprint}
    <p>On. From another computer, open:</p>
    <ul>
      {#each remote.addresses as a (a)}<li><code>https://{a}:{remote.port}/</code></li>{/each}
    </ul>
    <p class="hint muted">The browser warns about the certificate the first time. To check it's this machine, its SHA-256 fingerprint is <code class="fingerprint">{remote.fingerprint}</code></p>
    <button onclick={() => set(false)}>Turn off</button>
  {:else if remote?.enabled}
    <p class="error">On, but not running: see the mm-core log.</p>
    <button onclick={() => set(false)}>Turn off</button>
  {:else if remote?.password_set}
    <p class="muted">Off. A password is set.</p>
    <button class="primary" onclick={() => set(true)}>Turn on</button>
  {/if}

  <form onsubmit={savePassword}>
    <label for="pw">{remote?.password_set ? "New password" : "Password"} <span class="muted">(at least 10 characters)</span></label>
    <input id="pw" type="password" autocomplete="new-password" bind:value={password} />
    <label for="pw2">Same again</label>
    <input id="pw2" type="password" autocomplete="new-password" bind:value={again} />
    <button type="submit" disabled={password.length < 10 || !again}>{remote?.enabled ? "Change password" : "Set password and turn on"}</button>
  </form>
  <p class="hint muted">Changing the password or turning it off logs out everyone using remote access.</p>
</section>

<style>
  form {
    display: grid;
    gap: 6px;
    justify-items: start;
    margin-top: 12px;
  }
  input {
    width: 280px;
  }
  .fingerprint {
    overflow-wrap: anywhere;
    font-size: 12px;
  }
</style>
