<script lang="ts" module>
  import type { Values } from "../types";

  export interface ChartSeries {
    values: Values;
    name: string;
    /** A CSS colour. */
    color: string;
  }
</script>

<script lang="ts">
  // Values over time: a line for each series, and what it was at the pointer. A single line has its least
  // and greatest values around it where a point stands for many; a value that is reported when it changes
  // (a relay) goes in steps. It is moved and zoomed in place (`moving.ts`).
  import { holding, linePath, nearest, pieces, stats, TICK_WIDTH, timeTicks, valueTicks, within } from "../chart";
  import { chartTimes } from "../format";
  import type { Window } from "../history.svelte";
  import { i18n, t } from "../i18n/index.svelte";
  import { movedByKey, moving, timeAt } from "../moving";
  import type { Span } from "../span.svelte";
  import { LEVELS, view } from "../view.svelte";

  let {
    series,
    span,
    window,
    gap,
    format,
    decimals,
    step = false,
    bool = false,
    height = 220,
    indent = 14,
    label,
  }: {
    series: ChartSeries[];
    /** The time that the charts of the page share. */
    span: Span;
    /** What there are values for of it. */
    window: Window;
    /** A line breaks where nothing was said for this long (seconds). */
    gap: number;
    format: (value: number) => string;
    /** How many decimals `format` shows of a number. */
    decimals: (value: number) => number;
    step?: boolean;
    /** Only two values: on and off. */
    bool?: boolean;
    height?: number;
    /** The least room beside the plot: with the same, charts one above another line up. */
    indent?: number;
    /** What the chart shows, for a screen reader. */
    label: string;
  } = $props();

  const TOP = 10;
  const BOTTOM = 24;
  const RIGHT = 12;

  let width = $state(0);
  /** The pointer is over this chart, or the keyboard is on it. */
  let mine = $state(false);

  const visible = $derived(
    series.map((s) => {
      const { shown, drawn } = within(s.values.points, window.from, window.to);
      return { ...s, points: shown, drawn, before: holding(s.values, window.from) };
    }),
  );
  const ticks = $derived.by(() => {
    if (bool) return [0, 1];
    // Between two points far apart, zoomed in, there is only the line from one to the other.
    const all = visible.flatMap((s) => (s.points.length ? s.points : pieces(s.drawn, gap).filter((p) => p.length > 1).flat()));
    const held = step ? visible.flatMap((s) => (s.before === null ? [] : [s.before])) : [];
    const low = Math.min(...all.map((p) => p[2]), ...held);
    const high = Math.max(...all.map((p) => p[3]), ...held);
    const fine = decimals(Math.max(Math.abs(low), Math.abs(high)));
    return Number.isFinite(low) ? valueTicks(low, high, height > 150 ? 4 : 2, fine) : [];
  });
  /** Room for the longest number beside the axis. */
  const left = $derived(Math.max(indent, 14 + 7 * Math.max(0, ...ticks.map((v) => format(v).length))));
  const plot = $derived({ w: Math.max(width - left - RIGHT, 10), h: height - TOP - BOTTOM });
  const x = $derived((ts: number) => left + ((ts - window.from) / (window.to - window.from)) * plot.w);
  const y = $derived.by(() => {
    const [low, high] = [ticks[0], ticks.at(-1) ?? 1];
    // On and off keep off the edges.
    const pad = bool ? plot.h * 0.2 : 0;
    return (v: number) => TOP + pad + (1 - (v - low) / (high - low || 1)) * (plot.h - 2 * pad);
  });
  const times = $derived(timeTicks(window.from, window.to, Math.max(2, Math.floor(plot.w / TICK_WIDTH))));

  const lines = $derived(
    (ticks.length ? visible : []).map((s) => {
      let points = step ? s.points : s.drawn;
      if (step) {
        // It holds from before the beginning, and until now.
        if (s.before !== null) points = [[window.from, s.before, s.before, s.before], ...points];
        const last = points.at(-1);
        if (last) points = [...points, [window.to, last[3], last[3], last[3]]];
      }
      const parts = step ? [points] : pieces(points, gap);
      const band = series.length === 1 && !step && points.some((p) => p[3] > p[2]);
      return {
        color: s.color,
        line: parts.map((piece) => linePath(piece.map((p) => [x(p[0]), y(step ? p[3] : p[1])]), step)),
        /** A point with nothing around it is no line: a dot. */
        dots: parts.filter((piece) => piece.length === 1).map(([p]) => [x(p[0]), y(p[1])]),
        band: band
          ? parts.map((piece) => {
              const upper = linePath(piece.map((p) => [x(p[0]), y(p[3])]));
              const lower = linePath([...piece].reverse().map((p) => [x(p[0]), y(p[2])]));
              return `${upper}L${lower.slice(1)}Z`;
            })
          : [],
      };
    }),
  );

  /** The lines at the least, the mean and the greatest value of each. */
  const levels = $derived(
    step
      ? []
      : visible.flatMap((s) => {
          const of = stats(s.points);
          return of ? LEVELS.filter((l) => view.levels.includes(l)).map((l) => ({ level: l, y: y(of[l]), color: s.color })) : [];
        }),
  );

  /** What each series was at the time pointed at, which is that of the nearest thing said. */
  const under = $derived.by(() => {
    const ts = span.at;
    if (ts === null || ts < window.from || ts > window.to) return null;
    const near = visible.map((s) => nearest(s.points, ts)?.[0]).filter((t) => t !== undefined);
    if (!near.length && !step) return null;
    const moment = step ? ts : near.reduce((best, n) => (Math.abs(n - ts) < Math.abs(best - ts) ? n : best));
    const rows = visible.map((s) => {
      const p = nearest(s.points, moment);
      const value = step ? holding(s.values, moment) : p && Math.abs(p[0] - moment) <= gap ? p[1] : null;
      return { name: s.name, color: s.color, value };
    });
    return { at: moment, x: x(moment), rows: rows.filter((r) => r.value !== null) };
  });

  const place = () => ({ left, width: plot.w, window });

  function onpointermove(e: PointerEvent & { currentTarget: HTMLElement }) {
    if (e.buttons) return;
    mine = true;
    span.at = timeAt(e.currentTarget, place(), e.clientX);
  }

  function leave() {
    mine = false;
    span.at = null;
  }

  function onkeydown(e: KeyboardEvent) {
    const by = { ArrowLeft: -1, ArrowRight: 1 }[e.key];
    if (movedByKey(span, e)) return;
    if (by === undefined) return;
    e.preventDefault();
    mine = true;
    const ts = (span.at ?? window.to) + (by * (window.to - window.from)) / 60;
    span.at = Math.min(window.to, Math.max(window.from, ts));
  }

  const time = $derived(chartTimes(i18n.locale));
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex, a11y_no_noninteractive_element_interactions (the arrow keys move the pointer) -->
<div
  class="chart"
  role="img"
  aria-label={label}
  tabindex="0"
  {@attach moving(span, place)}
  bind:clientWidth={width}
  {onpointermove}
  onpointerleave={leave}
  onblur={leave}
  {onkeydown}
>
  {#if width}
    <svg {width} {height}>
      {#each ticks as v (v)}
        <line class="grid" x1={left} x2={left + plot.w} y1={y(v)} y2={y(v)} />
        <text class="tick" x={left - 8} y={y(v)} dy="0.35em" text-anchor="end">{format(v)}</text>
      {/each}
      {#each times.ticks as ts (ts)}
        {#if x(ts) > left + 14 && x(ts) < left + plot.w - 10}
          <text class="tick" x={x(ts)} y={height - 7} text-anchor="middle">{time.tick(ts)}</text>
        {/if}
      {/each}
      <!-- The lines go on beside the plot, which cuts them. -->
      <svg x={left - 1} width={plot.w + 2} {height} viewBox="{left - 1} 0 {plot.w + 2} {height}">
        {#each lines as l, i (i)}
          {#each l.band as d (d)}<path class="band" {d} fill={l.color} />{/each}
          {#each l.line as d (d)}<path class="line" {d} stroke={l.color} />{/each}
          {#each l.dots as [cx, cy] (cx)}<circle {cx} {cy} r="2.5" fill={l.color} />{/each}
        {/each}
      </svg>
      {#each levels as l, i (i)}
        <line class={["level", l.level]} x1={left} x2={left + plot.w} y1={l.y} y2={l.y} stroke={l.color} />
      {/each}
      {#if !ticks.length}
        <text class="tick" x={left + plot.w / 2} y={TOP + plot.h / 2} text-anchor="middle">{t().history.nothing}</text>
      {/if}
      {#if span.choosing}
        {const from = $derived(Math.max(left, x(span.choosing.from)))}
        <rect class="choosing" x={from} y={TOP} width={Math.max(0, Math.min(left + plot.w, x(span.choosing.to)) - from)} height={plot.h} />
      {/if}
      {#if under}
        <line class="cross" x1={under.x} x2={under.x} y1={TOP} y2={TOP + plot.h} />
        {#each under.rows as row, i (i)}
          <circle class="at" cx={under.x} cy={y(row.value ?? 0)} r="4.5" fill={row.color} />
        {/each}
      {/if}
    </svg>
    {#if mine && under?.rows.length}
      <div class={["tip", { flip: under.x > width / 2 }]} style:left="{under.x}px">
        <div class="when">{time.moment(under.at)}</div>
        {#each under.rows as row, i (i)}
          <div class="row">
            <span class="key" style:background={row.color}></span>
            <strong>{format(row.value ?? 0)}</strong>
            {#if series.length > 1}<span class="muted">{row.name}</span>{/if}
          </div>
        {/each}
      </div>
    {/if}
  {/if}
</div>

<style>
  .chart {
    position: relative;
    min-width: 0;
    border-radius: var(--radius-sm);
    cursor: crosshair;
    touch-action: pan-y;
    -webkit-user-select: none;
    user-select: none;
  }
  /* (The class comes with a drag, from `moving.ts`.) */
  .chart:global(.moving) {
    cursor: grabbing;
  }
  svg {
    display: block;
  }
  .grid {
    stroke: var(--grid);
  }
  .tick {
    fill: var(--text-muted);
    font-size: 11px;
    font-variant-numeric: tabular-nums;
  }
  .line {
    fill: none;
    stroke-width: 2;
    stroke-linejoin: round;
    stroke-linecap: round;
  }
  .band {
    opacity: 0.12;
  }
  .level {
    stroke-width: 1.25;
    stroke-dasharray: 6 3;
  }
  .level.mean {
    stroke-width: 1.5;
    stroke-dasharray: 1.5 3;
  }
  .choosing {
    fill: var(--series-band);
    stroke: var(--series);
  }
  .cross {
    stroke: var(--axis);
  }
  .at {
    stroke: var(--surface);
    stroke-width: 2;
  }
  .tip {
    position: absolute;
    top: 8px;
    transform: translateX(12px);
    padding: 7px 10px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-sm);
    background: var(--surface);
    box-shadow: 0 4px 14px rgba(10, 10, 20, 0.12);
    font-size: 12.5px;
    white-space: nowrap;
    pointer-events: none;
  }
  .tip.flip {
    transform: translateX(calc(-100% - 12px));
  }
  .when {
    color: var(--text-muted);
    font-size: 11.5px;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 7px;
  }
  .key {
    width: 10px;
    height: 2px;
    border-radius: 1px;
  }
</style>
