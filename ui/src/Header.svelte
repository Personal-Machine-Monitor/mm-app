<script lang="ts">
  // The top bar: the screens, and which machine this is. It stays put while the page scrolls.
  import type { SelfInfo } from "./lib/api";
  import type { Route } from "./lib/route";

  let { me, screen }: { me: SelfInfo; screen: Route["screen"] } = $props();

  const LINKS = [
    { href: "#/", label: "Fleet", screens: ["fleet", "machine"] },
    { href: "#/events", label: "Events", screens: ["events"] },
    { href: "#/pairing", label: "Pairing", screens: ["pairing"] },
    { href: "#/settings", label: "Settings", screens: ["settings"] },
    { href: "#/help", label: "Help", screens: ["help"] },
  ];
</script>

<header>
  <a class="brand" href="#/">Machine Monitor</a>
  <nav>
    {#each LINKS as link (link.href)}
      <a href={link.href} aria-current={link.screens.includes(screen) ? "page" : undefined}>{link.label}</a>
    {/each}
  </nav>
  <span class="muted me">{me.name} · {me.short_id} · {me.role} · v{me.version}</span>
</header>

<style>
  header {
    position: sticky;
    top: 0;
    z-index: 10;
    display: flex;
    align-items: baseline;
    gap: 16px;
    padding: 14px 24px;
    border-bottom: 1px solid var(--border);
    background: var(--surface);
  }
  .brand {
    font-weight: 650;
    text-decoration: none;
  }
  nav {
    display: flex;
    gap: 4px;
  }
  nav a {
    padding: 4px 10px;
    border-radius: 6px;
    text-decoration: none;
    color: var(--muted);
  }
  nav a:hover {
    color: var(--text);
  }
  nav a[aria-current="page"] {
    color: var(--text);
    background: var(--accent-soft);
  }
  .me {
    margin-left: auto;
  }
</style>
