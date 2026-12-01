<script lang="ts">
  // Logging in: with a password over remote access, with `mm-core open` on this machine, or, in
  // the desktop app, from its menu bar icon. There's no box for the API token: this page could be
  // served by any program that took the port while mm-core was down (ADR 0017).
  import { IN_APP, login, REMOTE } from "../lib/api";

  let { onlogin }: { onlogin: () => void } = $props();
  let password = $state("");
  let error = $state("");

  async function remoteLogin(e: SubmitEvent) {
    e.preventDefault();
    error = "";
    const result = await login({ password });
    if (result === true) return onlogin();
    error = result === 429 ? "Too many wrong passwords. Wait a minute, then try again." : "That password wasn't accepted.";
  }
</script>

<section>
  <h1>Machine Monitor</h1>
  {#if REMOTE}
    <p>Remote access to <strong>{location.hostname}</strong>. Log in with the password set by <code>mm-core set-password</code> on that machine.</p>
    <form onsubmit={remoteLogin}>
      <label for="password">Password</label>
      <!-- svelte-ignore a11y_autofocus -->
      <input id="password" type="password" autocomplete="current-password" autofocus bind:value={password} />
      <button class="primary" type="submit" disabled={!password}>Log in</button>
      {#if error}<p class="error" role="alert">{error}</p>{/if}
    </form>
  {:else if IN_APP}
    <p>This window was logged out (mm-core restarted, or it went unused for a day). Choose <strong>Open Machine Monitor</strong> from the menu bar icon to log in again.</p>
  {:else}
    <p>To open the dashboard, run this in a terminal on this machine:</p>
    <pre><code>mm-core open</code></pre>
    <p class="muted">It opens this page already logged in. The login link works once, for a minute, and the login lasts until it goes unused for a day.</p>

  {/if}
</section>

<style>
  section {
    max-width: 520px;
    margin: 12vh auto;
    padding: 28px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }
  pre {
    padding: 10px 14px;
    background: var(--bg);
    border-radius: 8px;
  }
  form {
    display: grid;
    gap: 8px;
    margin-top: 12px;
  }
  input {
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: 8px;
    background: var(--bg);
    color: var(--text);
  }
  button {
    justify-self: start;
    padding: 7px 16px;
    border: 0;
    border-radius: 8px;
    background: var(--accent);
    color: white;
    cursor: pointer;
  }
  button:disabled {
    opacity: 0.5;
    cursor: default;
  }
</style>
