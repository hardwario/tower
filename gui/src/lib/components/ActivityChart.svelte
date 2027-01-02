<script lang="ts">
  // How often something happened: a bar for each stretch of the time, and how many it was at the pointer. It is
  // moved and zoomed like the other charts.
  import { TICK_WIDTH, timeTicks } from "../chart";
  import { chartTimes } from "../format";
  import type { Window } from "../history.svelte";
  import { i18n, plural, t } from "../i18n/index.svelte";
  import type { Counted } from "../activity.svelte";
  import { movedByKey, moving } from "../moving";
  import type { Span } from "../span.svelte";

  let {
    activity,
    span,
    window,
    color = "var(--c2)",
    height = 96,
    label,
  }: { activity: Counted; span: Span; window: Window; color?: string; height?: number; /** What is counted. */ label: string } = $props();

  const BOTTOM = 20;
  const TOP = 4;

  let width = $state(0);
  let pointer = $state<number | null>(null);

  const x = $derived((ts: number) => ((ts - window.from) / (window.to - window.from)) * width);
  const most = $derived(Math.max(1, ...activity.counts.map(([, n]) => n)));
  const slot = $derived((activity.stretch / (window.to - window.from)) * width);
  const bar = $derived(Math.max(1.5, Math.min(14, slot - 2)));
  const bars = $derived(
    activity.counts.map(([ts, n]) => {
      const h = Math.max(3, (n / most) * (height - BOTTOM - TOP));
      return { ts, n, x: x(ts) + (slot - bar) / 2, y: height - BOTTOM - h, h };
    }),
  );
  const times = $derived(timeTicks(window.from, window.to, Math.max(2, Math.floor(width / TICK_WIDTH))));

  /** The stretch under the pointer, whether something happened in it or not. */
  const under = $derived.by(() => {
    if (pointer === null || !slot) return null;
    const ts = window.from + Math.floor(pointer / slot) * activity.stretch;
    return { ts, x: x(ts) + slot / 2, n: activity.counts.find((c) => c[0] === ts)?.[1] ?? 0 };
  });

  const time = $derived(chartTimes(i18n.locale));

  function onkeydown(e: KeyboardEvent) {
    const by = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (e.key === "Escape") pointer = null;
    if (movedByKey(span, e) || by === undefined) return;
    e.preventDefault();
    pointer = Math.min(width - 1, Math.max(0, (pointer ?? width) + by * slot));
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (the arrow keys move the pointer) -->
<div
  class="activity"
  role="img"
  aria-label={label}
  tabindex="0"
  {@attach moving(span, () => ({ left: 0, width, window }))}
  bind:clientWidth={width}
  onpointermove={(e) => (pointer = e.buttons ? null : e.clientX - e.currentTarget.getBoundingClientRect().left)}
  onpointerleave={() => (pointer = null)}
  onblur={() => (pointer = null)}
  {onkeydown}
>
  {#if width}
    <svg {width} {height}>
      {#if under}<rect class="under" x={under.x - slot / 2} y={TOP} width={slot} height={height - BOTTOM - TOP} />{/if}
      <line class="axis" x1="0" x2={width} y1={height - BOTTOM + 0.5} y2={height - BOTTOM + 0.5} />
      {#each bars as b (b.ts)}
        <rect x={b.x} y={b.y} width={bar} height={b.h} rx={Math.min(3, bar / 2)} fill={color} />
      {/each}
      {#each times.ticks as ts (ts)}
        {#if x(ts) > 14 && x(ts) < width - 14}
          <text class="tick" x={x(ts)} y={height - 5} text-anchor="middle">{time.tick(ts)}</text>
        {/if}
      {/each}
      {#if !bars.length}
        <text class="tick" x={width / 2} y={height / 2} text-anchor="middle">{t().history.nothing}</text>
      {/if}
      {#if span.choosing}
        <rect class="choosing" x={x(span.choosing.from)} y={TOP} width={x(span.choosing.to) - x(span.choosing.from)} height={height - BOTTOM - TOP} />
      {/if}
    </svg>
    {#if under}
      <div class={["tip", { flip: under.x > width / 2 }]} style:left="{under.x}px">
        <span class="muted">{time.moment(under.ts)}</span>
        <strong>{plural(t().dashboard.times, under.n)}</strong>
      </div>
    {/if}
  {/if}
</div>

<style>
  .activity {
    position: relative;
    min-width: 0;
    border-radius: var(--radius-sm);
    cursor: crosshair;
    touch-action: pan-y;
    -webkit-user-select: none;
    user-select: none;
  }
  .activity:global(.moving) {
    cursor: grabbing;
  }
  .choosing {
    fill: var(--series-band);
    stroke: var(--series);
  }
  svg {
    display: block;
  }
  .axis {
    stroke: var(--axis);
  }
  .under {
    fill: var(--hover);
  }
  .tick {
    fill: var(--text-muted);
    font-size: 11px;
    font-variant-numeric: tabular-nums;
  }
  .tip {
    position: absolute;
    top: 0;
    display: flex;
    flex-direction: column;
    transform: translateX(12px);
    padding: 6px 10px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-sm);
    background: var(--surface);
    box-shadow: 0 4px 14px rgba(10, 10, 20, 0.12);
    font-size: 12px;
    white-space: nowrap;
    pointer-events: none;
  }
  .tip.flip {
    transform: translateX(calc(-100% - 12px));
  }
</style>
