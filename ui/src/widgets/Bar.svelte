<script lang="ts">
  // How full something is, for gauges with a known range (the brief's "Gauge with Min/Max").
  import { level as levelOf } from "../lib/format";

  // warn/crit: the metric's levels (higher is worse); without them the bar stays neutral
  let { value, min = 0, max = 100, warn, crit, label }: { value: number | null | undefined; min?: number; max?: number; warn?: number | null; crit?: number | null; label: string } = $props();

  const pct = $derived(value == null ? 0 : Math.max(0, Math.min(100, ((value - min) / (max - min)) * 100)));
  const level = $derived(levelOf(value, warn, crit));
</script>

<div class="bar" role="meter" aria-label={label} aria-valuemin={min} aria-valuemax={max} aria-valuenow={value ?? undefined}>
  <div class="fill {level}" style:width="{pct}%"></div>
</div>

<style>
  .bar {
    height: 6px;
    border-radius: 3px;
    background: var(--track);
    overflow: hidden;
  }
  .fill {
    height: 100%;
    border-radius: 3px;
    transition: width 0.4s ease;
  }
  .ok {
    background: var(--accent);
  }
  .warn {
    background: var(--warn);
  }
  .bad {
    background: var(--bad);
  }
</style>
