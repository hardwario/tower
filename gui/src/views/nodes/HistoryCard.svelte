<script lang="ts">
  // How a value of a node went over the last hours or days.
  import Failure from "../../lib/components/Failure.svelte";
  import HoursControl from "../../lib/components/HoursControl.svelte";
  import TimeChart from "../../lib/components/TimeChart.svelte";
  import { stats } from "../../lib/chart";
  import { followHistory } from "../../lib/history.svelte";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { breaksAfter, decimalsOf, propColor, shownText } from "../../lib/props";
  import { view } from "../../lib/view.svelte";
  import type { Node, Prop } from "../../lib/types";

  let { node, prop, name, now = false }: { node: Pick<Node, "addr_num" | "states">; prop: Prop; name: string; /** Say what it is now, too. */ now?: boolean } = $props();

  const POINTS = 400;
  const history = followHistory(() => ({ series: [{ addr: node.addr_num, prop: prop.name }], span: view.span, points: POINTS }));
  // What was asked for last; until the next answer the chart stays as it was.
  const values = $derived(history.of({ addr: node.addr_num, prop: prop.name }));
  const shown = $derived(values && stats(values.points.filter((p) => p[0] >= history.window.from)));
  const steps = $derived(prop.type === "bool");
  const drawn = $derived(values && (shown || (steps && values.before !== null)));
  const format = (v: number) => shownText(t(), prop, steps ? v >= 0.5 : v);
</script>

<section class="card chart">
  <header>
    <div>
      <h2>{name}</h2>
      {#if now}<p class="now">{shownText(t(), prop, node.states[prop.name]?.value)}</p>{/if}
      {#if shown && !steps}
        <p class="muted small tabular">
          {fill(t().node.stats, { min: format(shown.min), mean: format(shown.mean), max: format(shown.max) })}
        </p>
      {/if}
    </div>
    <HoursControl />
  </header>
  {#if history.error !== null}
    <Failure error={history.error} />
  {:else if drawn && values}
    <div class={{ old: history.loading }}>
      <TimeChart
        series={[{ values, name, color: propColor(prop.name) }]}
        window={history.window}
        gap={breaksAfter(node, view.span, POINTS)}
        {format}
        decimals={(v) => decimalsOf(prop, v)}
        step={steps}
        bool={steps}
        height={steps ? 110 : 220}
        label={name}
      />
    </div>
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
  .old {
    opacity: 0.6;
  }
</style>
