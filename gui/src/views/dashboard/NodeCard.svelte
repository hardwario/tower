<script lang="ts">
  // A node on the dashboard (docs/gui/design.md, *Dashboard*), made of its own property table: what it
  // measures with a chart, or what happens at it and how often, and what it can be told to do.
  import ActivityChart from "../../lib/components/ActivityChart.svelte";
  import Enlarge from "../../lib/components/Enlarge.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import LevelButton from "../../lib/components/LevelButton.svelte";
  import NodeIcon from "../../lib/components/NodeIcon.svelte";
  import PropRow from "../../lib/components/PropRow.svelte";
  import Signal from "../../lib/components/Signal.svelte";
  import TimeChart from "../../lib/components/TimeChart.svelte";
  import { followActivity } from "../../lib/activity.svelte";
  import { changed } from "../../lib/cards";
  import { stats, within } from "../../lib/chart";
  import { ago } from "../../lib/format";
  import { followHistory } from "../../lib/history.svelte";
  import { plural, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import {
    breaksAfter,
    decimalsOf,
    eventText,
    grouped,
    healthText,
    mainEvent,
    nodeName,
    propColor,
    propIcon,
    quantityName,
    shown,
    shownText,
  } from "../../lib/props";
  import { recent } from "../../lib/recent.svelte";
  import type { Node } from "../../lib/types";
  import type { Span } from "../../lib/span.svelte";
  import { LEVELS } from "../../lib/view.svelte";

  let { node, span }: { node: Node; /** The time that the charts share. */ span: Span } = $props();

  /** The chart is as large as the window. */
  let large = $state(false);
  const points = $derived(large ? 400 : 160);
  const BARS = 48;
  /** The controls that fit a card; the page of the node has them all. */
  const CONTROLS = 4;

  const table = $derived(live.tableOf(node));
  const groups = $derived(table && grouped(table));
  const values = $derived(groups?.values ?? []);
  const controls = $derived(
    [...(groups?.controls ?? [])]
      // The switches first.
      .sort((a, b) => Number(b.type === "bool") - Number(a.type === "bool"))
      .slice(0, CONTROLS),
  );
  /** Of a node that is there for what happens at it: a button, a motion detector. */
  const happens = $derived(table && mainEvent(table));
  const last = $derived(recent.of(node.addr_num));
  /** Of a node that does something and measures no more than its own temperature. */
  const does = $derived(controls.length > 0 && values.length < 2);

  /** The value in the chart: the one that was clicked here last. */
  const shows = $derived(live.cards.find((c) => c.addr === node.addr_num)?.shows);
  const chosen = $derived(values.find((p) => p.name === shows) ?? values[0]);
  const now = $derived(chosen && shown(t(), chosen, node.states[chosen.name]?.value));
  const steps = $derived(chosen?.type === "bool");

  const history = followHistory(() => ({
    series: chosen && !happens && !does ? [{ addr: node.addr_num, prop: chosen.name }] : [],
    span: span.seconds,
    end: span.end,
    points,
  }));
  const line = $derived(chosen && history.of({ addr: node.addr_num, prop: chosen.name }));
  const shownStats = $derived(line && stats(within(line.points, history.window.from, history.window.to).shown));
  const activity = followActivity(() => ({
    series: happens ? [{ addr: node.addr_num, prop: happens.name }] : [],
    span: span.seconds,
    end: span.end,
    points: large ? 2 * BARS : BARS,
  }));
  function pick(shows: string) {
    live.arrange(changed(live.cards, { addr: node.addr_num, shows }));
  }

  const sentence = $derived(healthText(t(), node, live.nowMs));
</script>

{#snippet bars(height = 96)}
  {#if activity.activity}
    <ActivityChart activity={activity.activity} {span} window={activity.window} {height} color={node.kind === "button" ? "var(--c7)" : "var(--c2)"} label={nodeName(t(), node)} />
  {/if}
{/snippet}

{#snippet times()}<p class="muted small">{plural(t().dashboard.times, activity.total)}</p>{/snippet}

{#snippet chart(height: number)}
  {#if chosen && line}
    <TimeChart
      series={[{ values: line, name: quantityName(t(), chosen.name), color: propColor(chosen.name) }]}
      {span}
      window={history.window}
      gap={breaksAfter(node, span.seconds, points)}
      format={(v) => shownText(t(), chosen, steps ? v >= 0.5 : v)}
      decimals={(v) => decimalsOf(chosen, v)}
      step={steps}
      bool={steps}
      {height}
      label="{nodeName(t(), node)}: {quantityName(t(), chosen.name)}"
    />
  {/if}
{/snippet}

{#snippet levels()}
  {#if chosen && !steps}
    <div class="levels muted small tabular">
      {#each LEVELS as level (level)}<LevelButton {level}>{shownStats ? shownText(t(), { ...chosen, unit: undefined }, shownStats[level]) : "-"}</LevelButton>{/each}
    </div>
  {/if}
{/snippet}

<section class="card node" data-addr={node.addr}>
  <button class="head" type="button" onclick={() => nav.openNode(node.addr_num)}>
    <NodeIcon kind={node.kind} health={node.health} size={36} />
    <span class="who">
      <span class="name">{nodeName(t(), node)}</span>
      <span class={["sub", node.health === "lost" ? "error" : node.health === "late" ? "warn-text" : "muted"]}>{sentence}</span>
    </span>
    {#if does && chosen}
      <span class="side tabular"><span style:color={propColor(chosen.name)}><Icon name={propIcon(chosen.name)} size={14} /></span>{shownText(t(), chosen, node.states[chosen.name]?.value)}</span>
    {/if}
    <Signal rssi={node.rssi} />
    <span class="chevron"><Icon name="chevron-right" size={16} /></span>
  </button>

  {#if !groups}
    <p class="muted none">{t().node.noTable}</p>
  {:else if happens}
    <div class="now-row">
      <span class="happened">
        {#if last}{eventText(t(), last.prop, last.value)} <span class="muted">{ago(t(), last.ts, live.nowMs)}</span>{:else}<span class="muted">{t().dashboard.nothingYet}</span>{/if}
      </span>
      {#if chosen}
        <span class="side tabular"><span style:color={propColor(chosen.name)}><Icon name={propIcon(chosen.name)} size={14} /></span>{shownText(t(), chosen, node.states[chosen.name]?.value)}</span>
      {/if}
    </div>
    {#if activity.activity && (activity.total || span.moved || large)}
      <div class="chart">
        {@render bars()}
        <div class="under">{@render times()}<Enlarge title={nodeName(t(), node)} {span} chart={bars} below={times} bind:open={large} /></div>
      </div>
    {/if}
  {:else if chosen && now && !does}
    <div class="now-row">
      <span class={["now", { muted: node.health === "lost" || node.health === "unknown" }]}>{now.text}{#if now.unit}<span class="unit">{now.unit}</span>{/if}</span>
      {#if values.length > 1}
        <span class="others">
          {#each values as p (p.name)}
            <button
              type="button"
              class="pick tabular"
              aria-pressed={p === chosen}
              title={quantityName(t(), p.name)}
              onclick={() => pick(p.name)}
            >
              <span style:color={propColor(p.name)}><Icon name={propIcon(p.name)} size={14} /></span>
              {shownText(t(), p, node.states[p.name]?.value)}
            </button>
          {/each}
        </span>
      {/if}
    </div>
    <div class={["chart", { old: history.loading }]}>
      {#if line && (shownStats || span.moved || large || (steps && line.before !== null))}
        {@render chart(controls.length ? 110 : 140)}
        <div class="under">
          {@render levels()}
          <Enlarge title="{nodeName(t(), node)}: {quantityName(t(), chosen.name)}" {span} {chart} below={levels} bind:open={large} />
        </div>
      {:else if !history.loading}
        <p class="muted none">{t().node.collecting}</p>
      {/if}
    </div>
  {:else if !controls.length}
    <p class="muted none">{t().node.noValues}</p>
  {/if}

  {#if controls.length}
    <div class="controls">
      {#each controls as p (p.name)}<PropRow {node} prop={p} brief />{/each}
    </div>
  {/if}
</section>

<style>
  .node {
    display: flex;
    flex-direction: column;
    min-width: 0;
    overflow: hidden;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 14px 14px 8px 16px;
    border: none;
    background: transparent;
    text-align: left;
    cursor: pointer;
  }
  .head:hover .name {
    text-decoration: underline;
    text-decoration-color: var(--border-strong);
    text-underline-offset: 3px;
  }
  .head:focus-visible {
    outline-offset: -3px;
    border-radius: var(--radius);
  }
  .who {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
  }
  .name {
    overflow: hidden;
    font-weight: 600;
    font-size: 14.5px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub {
    font-size: 12.5px;
  }
  .chevron {
    display: flex;
    color: var(--text-muted);
  }
  .now-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 4px 12px;
    min-height: 42px;
    padding: 0 16px;
  }
  .now {
    font-size: 30px;
    font-weight: 600;
    letter-spacing: -0.025em;
    line-height: 1.25;
  }
  .unit {
    margin-left: 4px;
    color: var(--text-muted);
    font-size: 16px;
    font-weight: 500;
    letter-spacing: 0;
  }
  .happened {
    font-size: 17px;
    font-weight: 600;
  }
  .happened .muted {
    font-size: 13px;
    font-weight: 400;
  }
  .side,
  .pick {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 13px;
  }
  .pick span,
  .side span {
    display: flex;
  }
  .others {
    display: flex;
    flex-wrap: wrap;
    gap: 2px;
    margin-right: -8px;
  }
  .pick {
    height: 26px;
    padding: 0 8px;
    border: none;
    border-radius: 13px;
    background: transparent;
    color: var(--text-2);
    cursor: pointer;
  }
  .pick:hover {
    background: var(--hover);
  }
  .pick[aria-pressed="true"] {
    background: var(--hover);
    color: var(--text);
  }
  .chart {
    padding: 6px 12px 10px 16px;
  }
  .chart p {
    margin: 0;
  }
  .under {
    display: flex;
    align-items: center;
    justify-content: space-between;
    min-height: 28px;
  }
  .under > :global(:only-child) {
    margin-left: auto;
  }
  .under .levels {
    margin-left: -6px;
  }
  .none {
    margin: 0;
    padding: 12px 16px 18px;
  }
  .controls {
    margin-top: 6px;
  }
  .controls > :global(*) {
    border-top: 1px solid var(--border);
  }
</style>
