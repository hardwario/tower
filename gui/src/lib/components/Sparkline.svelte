<script lang="ts">
  // The course of a value over a day, as a small line without numbers: whether it rises or falls.
  import { linePath, pieces, stats, type Point } from "../chart";
  import type { Window } from "../history.svelte";
  import type { Values } from "../types";

  let {
    values,
    window,
    gap,
    step = false,
    height = 28,
  }: { values: Values | undefined; window: Window; gap: number; step?: boolean; height?: number } = $props();

  const WIDTH = 120;
  const PAD = 2;

  const shown = $derived.by((): Point[] => {
    const points = (values?.points ?? []).filter((p) => p[0] >= window.from);
    if (!step || !values) return points;
    // It holds from before the beginning, and until now.
    const first = values.before ?? points[0]?.[1];
    const last = points.at(-1)?.[3] ?? first;
    return first == null || last == null ? [] : [[window.from, first, first, first], ...points, [window.to, last, last, last]];
  });
  const range = $derived.by(() => {
    const s = stats(shown);
    if (!s) return null;
    // A value that hardly moves is a flat line in the middle, not a mountain range.
    const room = Math.max((s.max - s.min) * 0.05, Math.abs(s.mean) * 0.002, 0.05);
    return { min: s.min - room, max: s.max + room };
  });
  const paths = $derived.by(() => {
    if (!range || shown.length < 2) return [];
    const x = (ts: number) => ((ts - window.from) / (window.to - window.from)) * WIDTH;
    const y = (v: number) => PAD + (1 - (v - range.min) / (range.max - range.min)) * (height - 2 * PAD);
    return (step ? [shown] : pieces(shown, gap)).map((piece) => linePath(piece.map(([ts, mean, , max]) => [x(ts), y(step ? max : mean)]), step));
  });
</script>

<svg viewBox="0 0 {WIDTH} {height}" {height} preserveAspectRatio="none" aria-hidden="true">
  {#each paths as d (d)}<path {d} />{/each}
</svg>

<style>
  svg {
    display: block;
    width: 100%;
  }
  path {
    fill: none;
    stroke: var(--line, var(--c1));
    stroke-width: 1.5;
    stroke-linejoin: round;
    stroke-linecap: round;
    vector-effect: non-scaling-stroke;
  }
</style>
