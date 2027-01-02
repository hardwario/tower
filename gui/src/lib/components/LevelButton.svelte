<script lang="ts">
  // The least, the mean or the greatest of the values shown, which a click draws into the charts as a line. The
  // choice holds for every chart.
  import type { Snippet } from "svelte";
  import { t } from "../i18n/index.svelte";
  import { type Level, view } from "../view.svelte";

  let { level, children }: { level: Level; children?: Snippet } = $props();
</script>

<button type="button" data-level={level} aria-pressed={view.levels.includes(level)} title={t().charts.line} onclick={() => view.toggle(level)}>
  <span class={["sample", level]}></span>{t().history[level]} {@render children?.()}
</button>

<style>
  button {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 2px 6px;
    border: none;
    border-radius: 6px;
    background: transparent;
    color: inherit;
    font: inherit;
    white-space: nowrap;
    cursor: pointer;
  }
  button:hover {
    background: var(--hover);
    color: var(--text);
  }
  .sample {
    width: 13px;
    border-top: 2px dashed currentColor;
    opacity: 0.3;
  }
  .sample.mean {
    border-top-style: dotted;
  }
  [aria-pressed="true"] {
    color: var(--text);
  }
  [aria-pressed="true"] .sample {
    opacity: 1;
  }
</style>
