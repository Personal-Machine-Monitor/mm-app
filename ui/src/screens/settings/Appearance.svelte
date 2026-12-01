<script lang="ts">
  // Light, dark, or the system's choice; saved for this browser (or app) only.
  import { IN_APP } from "../../lib/api";

  let theme = $state(document.documentElement.dataset.theme ?? "system");

  function apply() {
    const root = document.documentElement;
    if (theme === "system") delete root.dataset.theme;
    else root.dataset.theme = theme;
    try {
      if (theme === "system") localStorage.removeItem("mm-theme");
      else localStorage.setItem("mm-theme", theme);
    } catch {
      // storage blocked: applies until this window closes
    }
  }
</script>

<section class="panel">
  <h2 class="sr-only">Appearance</h2>
  <div class="row">
    <label for="theme">Theme</label>
    <select id="theme" bind:value={theme} onchange={apply}>
      <option value="system">Same as the system</option>
      <option value="light">Light</option>
      <option value="dark">Dark</option>
    </select>
  </div>
  <p class="hint muted">Saved for this {IN_APP ? "app" : "browser"} only.</p>
</section>

<style>
  .row {
    display: flex;
    align-items: center;
    gap: 10px;
  }
</style>
