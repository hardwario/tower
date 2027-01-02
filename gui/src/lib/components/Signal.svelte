<script lang="ts">
  // How well a node is heard: four bars, and the number behind them.
  import { t } from "../i18n/index.svelte";
  import { bars } from "../props";

  let { rssi }: { rssi: number | null } = $props();

  const n = $derived(bars(rssi));
  const text = $derived(n ? `${t().nodes.signal[n]} (${rssi} dBm)` : t().nodes.signal.none);
</script>

<svg class={{ weak: n === 1 }} width="18" height="14" viewBox="0 0 18 14" role="img" aria-label={text}>
  <title>{text}</title>
  {#each [1, 2, 3, 4] as bar (bar)}
    <rect x={(bar - 1) * 4.7} y={14 - bar * 3.5} width="3" height={bar * 3.5} rx="1" class={{ on: bar <= n }} />
  {/each}
</svg>

<style>
  svg {
    flex: none;
  }
  rect {
    fill: var(--border-strong);
  }
  .on {
    fill: var(--text-2);
  }
  .weak .on {
    fill: var(--warning);
  }
</style>
