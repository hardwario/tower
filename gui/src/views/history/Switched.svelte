<script lang="ts">
  // What was on and when: a strip for each relay and for each thermostat that heats.
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { heldOn, TICK_WIDTH, timeTicks } from "../../lib/chart";
  import { chartTimes, runningFor } from "../../lib/format";
  import { followHistory } from "../../lib/history.svelte";
  import { fill, i18n, t } from "../../lib/i18n/index.svelte";
  import { moving } from "../../lib/moving";
  import type { Span } from "../../lib/span.svelte";
  import type { Snippet } from "svelte";
  import type { Line } from "./QuantityCard.svelte";

  /** `tools`: what stands beside the title. */
  let { lines, span, tools }: { lines: Line[]; span: Span; tools?: Snippet } = $props();

  const history = followHistory(() => ({
    series: lines.map((l) => ({ addr: l.node.addr_num, prop: l.prop.name })),
    span: span.seconds,
    end: span.end,
    points: 1000,
  }));
  let width = $state(0);
  const { from, to } = $derived(history.window);
  /** Where the strips are: under each other, as is the axis below them. */
  let axis = $state<HTMLElement>();
  const plot = () => ({ left: axis?.offsetLeft ?? 0, width, window: history.window });
  const share = $derived((ts: number) => (100 * (ts - from)) / (to - from));
  const rows = $derived(
    lines.flatMap((line) => {
      const values = history.of({ addr: line.node.addr_num, prop: line.prop.name });
      if (!values) return [];
      const on = heldOn(values, from, to);
      return [{ ...line, on, total: on.reduce((sum, [a, b]) => sum + b - a, 0) }];
    }),
  );
  const times = $derived(timeTicks(from, to, Math.max(2, Math.floor(width / TICK_WIDTH))).ticks);
  const said = $derived(chartTimes(i18n.locale));
</script>

<section class="card switched">
  <header>
    <h2><Icon name="power" size={15} />{t().history.switched}</h2>
    {@render tools?.()}
  </header>
  {#if history.error !== null}
    <Failure error={history.error} />
  {:else}
    <ul class={{ old: history.loading }} {@attach moving(span, plot)}>
      {#each rows as r (`${r.node.addr_num}/${r.prop.name}`)}
        <li>
          <span class="name" title={r.name}>{r.name}</span>
          <span class="strip">
            {#each r.on as [a, b] (a)}
              <span
                class="on"
                style:left="min({share(a)}%, 100% - 2px)"
                style:width="{share(b) - share(a)}%"
                style:background={r.color}
                title={fill(t().history.between, { from: said.moment(a), to: said.moment(b) })}
              ></span>
            {/each}
            {#if span.choosing}
              <span class="choosing" style:left="{share(span.choosing.from)}%" style:width="{share(span.choosing.to) - share(span.choosing.from)}%"></span>
            {/if}
          </span>
          <span class="total muted tabular">{r.total ? runningFor(t(), r.total) : t().history.notOn}</span>
        </li>
      {/each}
      <li class="axis" aria-hidden="true">
        <span class="name"></span>
        <span class="times" bind:this={axis} bind:clientWidth={width}>
          {#each times as ts (ts)}
            {#if share(ts) > 3 && share(ts) < 97}
              <span class="tick" style:left="{share(ts)}%">{said.tick(ts)}</span>
            {/if}
          {/each}
        </span>
        <span class="total"></span>
      </li>
    </ul>
  {/if}
</section>

<style>
  .switched {
    padding: 14px 16px 12px;
  }
  header {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 8px 16px;
    margin-bottom: 10px;
  }
  h2 {
    display: flex;
    align-items: center;
    gap: 7px;
    font-size: 14.5px;
  }
  h2 :global(svg) {
    color: var(--text-muted);
  }
  ul {
    position: relative;
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 0;
    padding: 0;
    list-style: none;
    cursor: crosshair;
    touch-action: pan-y;
    -webkit-user-select: none;
    user-select: none;
  }
  ul:global(.moving) {
    cursor: grabbing;
  }
  .choosing {
    position: absolute;
    inset: 0 auto;
    background: var(--series-band);
    outline: 1px solid var(--series);
  }
  li {
    display: flex;
    align-items: center;
    gap: 14px;
  }
  .name {
    flex: none;
    width: 150px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .strip,
  .times {
    position: relative;
    flex: 1;
    min-width: 0;
    height: 16px;
  }
  .strip {
    overflow: hidden;
    border-radius: 4px;
    background: var(--hover);
  }
  .on {
    position: absolute;
    top: 0;
    bottom: 0;
    min-width: 2px;
  }
  .total {
    flex: none;
    width: 84px;
    font-size: 12.5px;
    text-align: right;
  }
  .axis {
    margin-top: -4px;
  }
  .tick {
    position: absolute;
    transform: translateX(-50%);
    color: var(--text-muted);
    font-size: 11px;
    white-space: nowrap;
  }
</style>
