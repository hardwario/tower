<script lang="ts">
  // The days of the week, each on or off, after a time of day or two of them.
  import { t } from "../../lib/i18n/index.svelte";
  import { weekdays } from "../../lib/rules";
  import type { TimeOfDay } from "../../lib/types";

  let {
    times,
    days,
    onchange,
  }: {
    times: { word: string; at: TimeOfDay }[];
    days: number;
    onchange: (times: TimeOfDay[], days: number) => void;
  } = $props();

  const text = ({ hour, minute }: TimeOfDay) => `${String(hour).padStart(2, "0")}:${String(minute).padStart(2, "0")}`;

  /** WebKit on Linux has a plain field here. */
  function setTime(i: number, input: HTMLInputElement) {
    const [, hour, minute] = (/^([01]?\d|2[0-3]):([0-5]\d)$/.exec(input.value.trim()) ?? []).map(Number);
    if (hour === undefined) input.value = text(times[i].at);
    else onchange(times.map(({ at }, j) => (i === j ? { hour, minute } : at)), days);
  }
</script>

{#each times as { word, at }, i (i)}
  <label>{word}<input class="input tabular" type="time" value={text(at)} onchange={(e) => setTime(i, e.currentTarget)} /></label>
{/each}
<span class="days" role="group" aria-label={t().rules.days.every}>
  {#each weekdays() as day, i (i)}
    <button
      type="button"
      aria-pressed={(days & (1 << i)) !== 0}
      aria-label={day.long}
      title={day.long}
      onclick={() => onchange(times.map(({ at }) => at), days ^ (1 << i))}
    >
      {day.short}
    </button>
  {/each}
</span>

<style>
  label {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .days {
    display: inline-flex;
    gap: 3px;
  }
  button {
    min-width: 34px;
    height: 30px;
    padding: 0 5px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-sm);
    background: transparent;
    color: var(--text-muted);
    font-size: 12.5px;
    cursor: pointer;
  }
  button:hover {
    background: var(--hover);
  }
  button[aria-pressed="true"] {
    border-color: transparent;
    background: var(--accent-weak);
    color: var(--text);
    font-weight: 600;
  }
</style>
