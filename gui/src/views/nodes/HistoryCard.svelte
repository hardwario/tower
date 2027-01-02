<script lang="ts">
  // How a value of a node went over the last hours or days.
  import Enlarge from "../../lib/components/Enlarge.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import HoursControl from "../../lib/components/HoursControl.svelte";
  import LevelButton from "../../lib/components/LevelButton.svelte";
  import NowButton from "../../lib/components/NowButton.svelte";
  import TimeChart from "../../lib/components/TimeChart.svelte";
  import { stats, within } from "../../lib/chart";
  import { followHistory } from "../../lib/history.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import { breaksAfter, decimalsOf, propColor, shownText } from "../../lib/props";
  import { movingHint } from "../../lib/moving";
  import { Span } from "../../lib/span.svelte";
  import { LEVELS } from "../../lib/view.svelte";
  import type { Node, Prop } from "../../lib/types";

  let {
    node,
    prop,
    name,
    now = false,
    span = new Span(),
  }: {
    node: Pick<Node, "addr_num" | "states">;
    prop: Prop;
    name: string;
    /** Say what it is now, too. */
    now?: boolean;
    /** The time that it shares with other charts of the page. */
    span?: Span;
  } = $props();

  const POINTS = 400;
  const history = followHistory(() => ({ series: [{ addr: node.addr_num, prop: prop.name }], span: span.seconds, end: span.end, points: POINTS }));
  // What was asked for last; until the next answer the chart stays as it was.
  const values = $derived(history.of({ addr: node.addr_num, prop: prop.name }));
  const shown = $derived(values && stats(within(values.points, history.window.from, history.window.to).shown));
  const steps = $derived(prop.type === "bool");
  const drawn = $derived(values && (shown || span.moved || (steps && values.before !== null)));
  const format = (v: number) => shownText(t(), prop, steps ? v >= 0.5 : v);
</script>

{#snippet levels()}
  {#if !steps}
    <div class="levels muted small tabular">
      {#each LEVELS as level (level)}<LevelButton {level}>{shown ? format(shown[level]) : "-"}</LevelButton>{/each}
    </div>
  {/if}
{/snippet}

{#snippet chart(height: number)}
  {#if values}
    <div class={{ old: history.loading }}>
      <TimeChart
        series={[{ values, name, color: propColor(prop.name) }]}
        {span}
        window={history.window}
        gap={breaksAfter(node, span.seconds, POINTS)}
        {format}
        decimals={(v) => decimalsOf(prop, v)}
        step={steps}
        bool={steps}
        {height}
        label={name}
      />
    </div>
  {/if}
{/snippet}

<section class="card chart">
  <header>
    <div>
      <h2>{name}</h2>
      {#if now}<p class="now">{shownText(t(), prop, node.states[prop.name]?.value)}</p>{/if}
      {@render levels()}
    </div>
    <div class="tools">
      <NowButton {span} />
      <HoursControl {span} />
      {#if values}<Enlarge title={name} {span} {chart} below={levels} />{/if}
    </div>
  </header>
  {#if history.error !== null}
    <Failure error={history.error} />
  {:else if drawn}
    {@render chart(steps ? 110 : 220)}
    <p class="muted small">{movingHint()}</p>
  {:else}
    <p class="none muted">{history.loading ? t().common.loading : t().node.collecting}</p>
  {/if}
</section>

<style>
  .chart {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 16px 10px;
  }
  header {
    display: flex;
    align-items: flex-start;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 8px 16px;
  }
  .tools {
    display: flex;
    align-items: center;
    gap: 4px;
  }
  .levels {
    display: flex;
    flex-wrap: wrap;
    margin: 2px 0 0 -6px;
  }
  h2 {
    font-size: 14.5px;
  }
  p {
    margin: 0;
  }
  .now {
    font-size: 25px;
    font-weight: 600;
    letter-spacing: -0.02em;
    line-height: 1.3;
  }
  .none {
    display: grid;
    place-items: center;
    height: 220px;
  }
</style>
