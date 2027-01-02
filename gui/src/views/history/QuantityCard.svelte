<script lang="ts">
  // One quantity of several nodes: a line for each of them, and beside the chart the same in numbers, which
  // is its legend too.
  import { stats } from "../../lib/chart";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import TimeChart from "../../lib/components/TimeChart.svelte";
  import { followHistory } from "../../lib/history.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import { breaksAfter, decimalsOf, propIcon, shownText } from "../../lib/props";
  import type { Span } from "../../lib/span.svelte";
  import type { Node, Prop } from "../../lib/types";

  export interface Line {
    node: Node;
    prop: Prop;
    name: string;
    color: string;
  }

  let { title, lines, span, at = $bindable(null) }: { title: string; lines: Line[]; span: Span; at?: number | null } = $props();

  const POINTS = 400;
  const history = followHistory(() => ({
    series: lines.map((l) => ({ addr: l.node.addr_num, prop: l.prop.name })),
    span: span.seconds,
    end: span.end,
    points: POINTS,
  }));
  const rows = $derived(
    lines.flatMap((line) => {
      const values = history.of({ addr: line.node.addr_num, prop: line.prop.name });
      if (!values) return [];
      const points = values.points.filter((p) => p[0] >= history.window.from);
      return [{ ...line, values, stats: stats(points), last: points.at(-1)?.[1] }];
    }),
  );
  const drawn = $derived(rows.filter((r) => r.stats));
  const gap = $derived(Math.max(0, ...lines.map((l) => breaksAfter(l.node, span.seconds, POINTS))));
  const prop = $derived(lines[0].prop);
  const format = (v: number | undefined) => (v === undefined ? "-" : shownText(t(), prop, v));
  const bare = (v: number | undefined) => (v === undefined ? "-" : shownText(t(), { ...prop, unit: undefined }, v));
</script>

<section class="card quantity" data-quantity={prop.name}>
  <h2><Icon name={propIcon(prop.name)} size={15} />{title}</h2>
  {#if history.error !== null}
    <Failure error={history.error} />
  {:else if !drawn.length}
    <p class="none muted">{history.loading ? t().common.loading : t().history.nothing}</p>
  {:else}
    <div class={["both", { old: history.loading }]}>
      <TimeChart series={drawn} window={history.window} {gap} {format} decimals={(v) => decimalsOf(prop, v)} height={190} indent={72} label={title} bind:at />
      <table class="tabular">
        <thead>
          <tr>
            <th scope="col">{prop.unit ?? ""}</th>
            <th scope="col">{t().history.min}</th>
            <th scope="col">{t().history.mean}</th>
            <th scope="col">{t().history.max}</th>
            <th scope="col">{t().history.last}</th>
          </tr>
        </thead>
        <tbody>
          {#each drawn as r (`${r.node.addr_num}/${r.prop.name}`)}
            <tr>
              <th scope="row">
                <div class="who"><span class="key" style:background={r.color}></span><span class="name" title={r.name}>{r.name}</span></div>
              </th>
              <td>{bare(r.stats?.min)}</td>
              <td>{bare(r.stats?.mean)}</td>
              <td>{bare(r.stats?.max)}</td>
              <td class="last">{bare(r.last)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
    </div>
  {/if}
</section>

<style>
  .quantity {
    padding: 14px 16px 10px;
    container-type: inline-size;
  }
  h2 {
    display: flex;
    align-items: center;
    gap: 7px;
    margin-bottom: 8px;
    font-size: 14.5px;
  }
  h2 :global(svg) {
    color: var(--text-muted);
  }
  .both {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 360px;
    align-items: start;
    gap: 22px;
  }
  .old {
    opacity: 0.6;
  }
  .none {
    margin: 0;
    padding: 24px 0 30px;
    text-align: center;
  }
  table {
    width: 100%;
    border-collapse: collapse;
    table-layout: fixed;
    font-size: 13px;
  }
  th,
  td {
    padding: 5px 0 5px 8px;
    font-weight: 400;
    text-align: right;
    white-space: nowrap;
  }
  tr > :first-child {
    width: 34%;
    padding-left: 0;
    text-align: left;
  }
  thead th {
    color: var(--text-muted);
    font-size: 12px;
  }
  tbody tr {
    border-top: 1px solid var(--border);
  }
  .who {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .key {
    flex: none;
    width: 12px;
    height: 3px;
    border-radius: 2px;
  }
  .last {
    font-weight: 600;
  }
  @container (max-width: 720px) {
    .both {
      grid-template-columns: minmax(0, 1fr);
      gap: 6px;
    }
  }
</style>
