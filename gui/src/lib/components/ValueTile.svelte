<script lang="ts">
  // A value that a node measures, as a tile: what it is, how much, and how it went over the last day. A
  // click shows it in the chart.
  import type { Window } from "../history.svelte";
  import { t } from "../i18n/index.svelte";
  import { propColor, propIcon, quantityName, shown } from "../props";
  import type { Prop, Values } from "../types";
  import Icon from "./Icon.svelte";
  import Sparkline from "./Sparkline.svelte";

  let {
    prop,
    value,
    history,
    window,
    gap,
    chosen = false,
    onclick,
  }: {
    prop: Prop;
    value: unknown;
    history?: Values;
    window: Window;
    gap: number;
    chosen?: boolean;
    onclick?: () => void;
  } = $props();

  const now = $derived(shown(t(), prop, value));
</script>

<button
  type="button"
  class={["value", { chosen }]}
  data-prop={prop.name}
  aria-pressed={chosen}
  style:--line={propColor(prop.name)}
  {onclick}
>
  <span class="name"><span class="icon"><Icon name={propIcon(prop.name)} size={15} /></span>{quantityName(t(), prop.name)}</span>
  <span class="now">{now.text}{#if now.unit}<span class="unit">{now.unit}</span>{/if}</span>
  <Sparkline values={history} {window} {gap} step={prop.type === "bool"} />
</button>

<style>
  .value {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    padding: 12px 14px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--surface);
    box-shadow: var(--shadow);
    text-align: left;
    cursor: pointer;
  }
  .value:hover {
    border-color: var(--border-strong);
  }
  .value.chosen {
    border-color: var(--line);
    box-shadow: 0 0 0 1px var(--line);
  }
  .name {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--text-2);
    font-size: 12.5px;
    font-weight: 500;
  }
  .icon {
    display: flex;
    color: var(--line);
  }
  .now {
    font-size: 25px;
    font-weight: 600;
    letter-spacing: -0.02em;
    line-height: 1.2;
  }
  .unit {
    margin-left: 4px;
    color: var(--text-muted);
    font-size: 14px;
    font-weight: 500;
    letter-spacing: 0;
  }
</style>
