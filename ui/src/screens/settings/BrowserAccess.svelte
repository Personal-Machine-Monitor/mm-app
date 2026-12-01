<script lang="ts">
  // Whether browsers on this machine may open the dashboard (the desktop app always can).
  import { ask } from "../../lib/ask";
  import { api, IN_APP } from "../../lib/api";

  let { enabled, onchange }: { enabled: boolean; onchange: () => void } = $props();

  let error = $state("");

  async function set(on: boolean) {
    error = "";
    const warning = "Browsers, this one included, will be logged out and can't open the dashboard until it's turned back on (mm-core dashboard on). The desktop app keeps working. Continue?";
    if (!on && !IN_APP && !(await ask(warning, "Turn off"))) return;
    const { response } = await api.PUT("/api/v1/self/dashboard", { body: { enabled: on } });
    if (response.ok) onchange();
    else error = "Couldn't change browser access.";
  }
</script>

<section class="panel">
  <h2 class="sr-only">Browser access</h2>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  <label class="choice">
    <input type="checkbox" checked={enabled} onchange={(e) => set(e.currentTarget.checked)} />
    Let browsers on this machine open the dashboard
  </label>
  <p class="hint muted">With this off, only the desktop app can show it. Same as <code>mm-core dashboard on|off</code>.</p>
</section>
