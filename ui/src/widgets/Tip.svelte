<script lang="ts">
  // A "?" that explains something on hover or keyboard focus (and on tap: tapping focuses it).
  // The tip is placed when it shows, inside the window: fixed, so a hidden one near the right
  // edge doesn't widen the page (it did, and the page scrolled sideways).
  let { text, label }: { text: string; label: string } = $props();
  const id = `tip-${Math.random().toString(36).slice(2, 9)}`;
  const GAP = 8;

  let tip: HTMLSpanElement;
  let pos = $state({ left: 0, top: 0 });

  function place(e: Event) {
    const b = (e.currentTarget as HTMLElement).getBoundingClientRect();
    const t = tip.getBoundingClientRect();
    // the page's visible size: innerWidth would count the scrollbar
    const { clientWidth: w, clientHeight: h } = document.documentElement;
    const left = Math.max(GAP, Math.min(b.left - GAP, w - t.width - GAP));
    // below the "?", or above it if there's no room below
    const below = b.bottom + 6;
    const top = below + t.height + GAP <= h ? below : Math.max(GAP, b.top - 6 - t.height);
    pos = { left, top };
  }
</script>

<span class="tip">
  <button type="button" aria-label="About {label}" aria-describedby={id} onpointerenter={place} onfocus={place}>?</button>
  <span role="tooltip" {id} bind:this={tip} style:left="{pos.left}px" style:top="{pos.top}px">{text}</span>
</span>

<style>
  .tip {
    display: inline-flex;
    vertical-align: middle;
  }
  button {
    width: 16px;
    height: 16px;
    padding: 0;
    border-radius: 50%;
    border: 1px solid var(--border);
    background: transparent;
    color: var(--muted);
    font-size: 11px;
    line-height: 1;
    cursor: help;
  }
  [role="tooltip"] {
    position: fixed;
    z-index: 10;
    width: max-content;
    max-width: min(280px, calc(100vw - 16px));
    padding: 8px 10px;
    border-radius: 8px;
    border: 1px solid var(--border);
    background: var(--surface);
    color: var(--text);
    box-shadow: 0 4px 16px light-dark(rgba(16, 24, 40, 0.12), rgba(0, 0, 0, 0.5));
    font-size: 12px;
    font-weight: 400;
    line-height: 1.45;
    white-space: normal;
    visibility: hidden;
    opacity: 0;
    transition: opacity 0.12s;
  }
  .tip:hover [role="tooltip"],
  .tip:focus-within [role="tooltip"] {
    visibility: visible;
    opacity: 1;
  }
</style>
