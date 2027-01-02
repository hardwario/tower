<script lang="ts">
  // How long: a number and its unit.
  import { t } from "../../lib/i18n/index.svelte";
  import { inUnit, typed, UNITS, type Unit } from "../../lib/rules";

  let { ms, label, onchange }: { ms: number; label: string; onchange: (ms: number) => void } = $props();

  /** The unit that was chosen: 0, and 60 of a smaller one, would have another. */
  let chosen = $state<Unit | null>(null);
  const unit = $derived(chosen ?? (ms === 0 ? "min" : inUnit(ms).unit));
  const n = $derived(ms / UNITS[unit]);

  function set(n: number, unit: Unit) {
    chosen = unit;
    onchange(Math.round(n * UNITS[unit]));
  }
</script>

<span>
  <input
    class="input num"
    type="number"
    min="0"
    step="any"
    aria-label={`${label}: ${t().rules.amount}`}
    value={n}
    onchange={(e) => set(typed(e.currentTarget, 0), unit)}
  />
  <select class="select" aria-label={`${label}: ${t().rules.unit}`} value={unit} onchange={(e) => set(n, e.currentTarget.value as Unit)}>
    {#each Object.keys(UNITS) as u (u)}<option value={u}>{u}</option>{/each}
  </select>
</span>

<style>
  span {
    display: inline-flex;
    gap: 6px;
  }
  .input.num {
    width: 64px;
  }
</style>
