<script lang="ts">
  // The widget for a value of a property, by its type: a switch, a choice, a slider, a number, a colour.
  import { t } from "../i18n/index.svelte";
  import { enumName, propName, stepOf } from "../props";
  import type { Prop } from "../types";
  import SegmentedControl from "./SegmentedControl.svelte";
  import Toggle from "./Toggle.svelte";

  let {
    prop,
    value,
    label = propName(t(), prop.name),
    disabled = false,
    slides = false,
    onchange,
  }: {
    prop: Prop;
    value: unknown;
    label?: string;
    disabled?: boolean;
    /** A number with both ends gets a slider too. */
    slides?: boolean;
    onchange: (v: boolean | number | string) => void;
  } = $props();

  const SWATCHES = ["#ff0000", "#ff7a00", "#ffd000", "#00c853", "#00b8d4", "#2962ff", "#aa00ff", "#ffffff"];

  const names = $derived(prop.names ?? []);
  /** A slider that somebody can hit a value with: a meter's count has two thousand million of them. */
  const MAX_STEPS = 10_000;
  const sliding = $derived(
    slides &&
      prop.min !== undefined &&
      prop.max !== undefined &&
      (prop.max - prop.min) / stepOf(prop) <= MAX_STEPS,
  );

  /** The number while it is being typed or dragged. */
  let draft = $state<number | null>(null);
  const number = $derived(draft ?? (typeof value === "number" ? value : null));

  function commit(input: HTMLInputElement) {
    draft = null;
    const n = input.valueAsNumber;
    if (Number.isNaN(n)) {
      input.value = String(value ?? "");
      return;
    }
    const to = Math.min(prop.max ?? n, Math.max(prop.min ?? n, Number(n.toFixed(prop.decimals ?? 0))));
    input.value = String(to);
    if (to !== value) onchange(to);
  }
</script>

{#if prop.type === "bool"}
  <Toggle bare checked={value === true} {label} {disabled} {onchange} />
{:else if prop.type === "enum" && names.length <= 4}
  <SegmentedControl
    options={names.map((name) => ({ value: name, label: enumName(t(), prop.name, name) }))}
    value={String(value)}
    {label}
    {disabled}
    {onchange}
  />
{:else if prop.type === "enum"}
  <select class="select" aria-label={label} {disabled} value={value ?? ""} onchange={(e) => onchange(e.currentTarget.value)}>
    {#if value === null}<option value="" disabled></option>{/if}
    {#each names as name (name)}<option value={name}>{enumName(t(), prop.name, name)}</option>{/each}
  </select>
{:else if prop.type === "color"}
  <span class="colors">
    {#each SWATCHES as color (color)}
      <button
        type="button"
        class={["swatch", { chosen: value === color }]}
        style:background={color}
        aria-label={color}
        {disabled}
        onclick={() => onchange(color)}
      ></button>
    {/each}
    <input
      type="color"
      aria-label={label}
      title={t().node.ownColor}
      {disabled}
      value={typeof value === "string" ? value : "#ffffff"}
      onchange={(e) => onchange(e.currentTarget.value)}
    />
  </span>
{:else}
  <span class="number">
    {#if sliding}
      <input
        type="range"
        aria-label={label}
        min={prop.min}
        max={prop.max}
        step={stepOf(prop)}
        {disabled}
        value={number ?? prop.min}
        style:--at="{((number ?? prop.min ?? 0) - (prop.min ?? 0)) / ((prop.max ?? 1) - (prop.min ?? 0))}"
        oninput={(e) => (draft = e.currentTarget.valueAsNumber)}
        onchange={(e) => commit(e.currentTarget)}
      />
    {/if}
    <input
      class="input num"
      type="number"
      aria-label={label}
      min={prop.min}
      max={prop.max}
      step={stepOf(prop)}
      {disabled}
      value={number ?? ""}
      onchange={(e) => commit(e.currentTarget)}
      onkeydown={(e) => e.key === "Enter" && e.currentTarget.blur()}
    />
    <span class="unit muted">{prop.unit ?? ""}</span>
  </span>
{/if}

<style>
  .number,
  .colors {
    display: inline-flex;
    align-items: center;
    gap: 8px;
  }
  .input.num {
    width: 84px;
  }
  .unit {
    min-width: 24px;
    font-size: 13px;
  }
  .colors {
    flex-wrap: wrap;
    gap: 6px;
  }
  .swatch {
    width: 22px;
    height: 22px;
    padding: 0;
    border: 1px solid var(--border-strong);
    border-radius: 50%;
    cursor: pointer;
  }
  .swatch.chosen {
    outline: 2px solid var(--text);
    outline-offset: 2px;
  }
  .swatch:disabled {
    opacity: 0.5;
    cursor: default;
  }
  input[type="color"] {
    width: 34px;
    height: 24px;
    padding: 0;
    border: none;
    background: none;
    cursor: pointer;
  }
  input[type="range"] {
    -webkit-appearance: none;
    appearance: none;
    width: 150px;
    height: 20px;
    margin: 0;
    background: transparent;
    cursor: pointer;
  }
  input[type="range"]::-webkit-slider-runnable-track {
    height: 4px;
    border-radius: 2px;
    background: linear-gradient(
      to right,
      var(--accent) calc(var(--at) * 100%),
      var(--border-strong) calc(var(--at) * 100%)
    );
  }
  input[type="range"]::-webkit-slider-thumb {
    -webkit-appearance: none;
    appearance: none;
    width: 16px;
    height: 16px;
    margin-top: -6px;
    border: 1px solid var(--border-strong);
    border-radius: 50%;
    background: #fff;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.2);
  }
  input[type="range"]:disabled {
    opacity: 0.5;
    cursor: default;
  }
</style>
