<script lang="ts">
  // What a node measures now and how it went, what it can be told to do, what happened at it.
  import EventList from "../../lib/components/EventList.svelte";
  import HoursControl from "../../lib/components/HoursControl.svelte";
  import NowButton from "../../lib/components/NowButton.svelte";
  import PropRow from "../../lib/components/PropRow.svelte";
  import ValueTile from "../../lib/components/ValueTile.svelte";
  import { followHistory } from "../../lib/history.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { breaksAfter, grouped, mainEvent, propName, quantityName, shownText } from "../../lib/props";
  import type { Node } from "../../lib/types";
  import { Span } from "../../lib/span.svelte";
  import { soFar } from "../../lib/view.svelte";
  import Switched from "../history/Switched.svelte";
  import HistoryCard from "./HistoryCard.svelte";
  import NodeRules from "./NodeRules.svelte";

  let { node }: { node: Node } = $props();

  const DAY = 86_400;
  const SPARK_POINTS = 60;

  const table = $derived(live.tableOf(node));
  const groups = $derived(table && grouped(table));
  const values = $derived(groups?.values ?? []);
  const others = $derived(groups?.others ?? []);
  const controls = $derived(groups?.controls ?? []);

  const tiles = $derived(values.length > 1);
  /** It is there for what happens at it, or for what it does. */
  const doesFirst = $derived(controls.length > 0 || !values.length || (table && mainEvent(table)) !== undefined);

  let wanted = $state<string | null>(null);
  const chosen = $derived(
    [...values, ...others, ...controls].find((p) => p.name === wanted) ?? values.find((p) => p.type === "number") ?? values[0],
  );
  /** Of the charts: one for the whole page. The tiles show the last day. */
  const span = new Span();
  const day = $derived(soFar(DAY));
  const sparks = followHistory(() => ({
    series: values.map((p) => ({ addr: node.addr_num, prop: p.name })),
    span: day,
    points: SPARK_POINTS,
  }));
  const gap = $derived(breaksAfter(node, day, SPARK_POINTS));
  const switches = $derived(
    controls
      .filter((p) => p.type === "bool")
      .map((prop, i) => ({ node, prop, name: propName(t(), prop.name), color: `var(--c${i + 1})` })),
  );
</script>

{#snippet chart()}
  {#if chosen}
    <HistoryCard
      {node}
      prop={chosen}
      name={values.includes(chosen) ? quantityName(t(), chosen.name) : propName(t(), chosen.name)}
      now={!tiles}
      {span}
    />
  {/if}
{/snippet}

{#snippet happened()}
  {#if groups?.events.length}
    <section>
      <h2>{t().node.events}</h2>
      <div class="card"><EventList of={{ addrs: [node.addr_num] }} limit={controls.length ? 6 : 8} /></div>
    </section>
  {/if}
{/snippet}

{#if !groups}
  <div class="card empty"><p>{t().node.noTable}</p></div>
{:else}
  {#if tiles}
    <div class="tiles">
      {#each values as p (p.name)}
        <ValueTile
          prop={p}
          value={node.states[p.name]?.value}
          history={sparks.of({ addr: node.addr_num, prop: p.name })}
          window={sparks.window}
          {gap}
          chosen={p === chosen}
          onclick={() => (wanted = p.name)}
        />
      {/each}
    </div>
  {:else if !values.length && !controls.length}
    <div class="card empty"><p>{t().node.noValues}</p></div>
  {/if}

  <!-- A node that measures shows that first; one that does something, what it does. -->
  {#if !doesFirst}{@render chart()}{/if}

  <div class="two">
    <div class="column">
      {#if controls.length}
        <section>
          <h2>{t().node.controls}</h2>
          <div class="card rows">
            {#each controls as p (p.name)}<PropRow {node} prop={p} />{/each}
          </div>
        </section>
      {:else}
        {@render happened()}
      {/if}
    </div>
    <div class="column">
      {#if controls.length}{@render happened()}{/if}
      <section>
        <h2>{t().rules.title}</h2>
        <div class="card rows"><NodeRules {node} /></div>
      </section>
      {#if others.length}
        <section>
          <h2>{t().node.others}</h2>
          <div class="card rows">
            {#each others as p (p.name)}
              <button class="other" type="button" aria-pressed={p === chosen} onclick={() => (wanted = p.name)}>
                <span>{propName(t(), p.name)}</span>
                <span class="tabular">{shownText(t(), p, node.states[p.name]?.value)}</span>
              </button>
            {/each}
          </div>
        </section>
      {/if}
    </div>
  </div>

  {#if switches.length}
    {#snippet hours()}<div class="hours"><NowButton {span} /><HoursControl {span} /></div>{/snippet}
    <Switched lines={switches} {span} tools={hours} />
  {/if}
  {#if doesFirst}{@render chart()}{/if}
{/if}

<style>
  .hours {
    display: flex;
    gap: 8px;
  }
  .tiles {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(138px, 1fr));
    gap: 12px;
  }
  .two {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(360px, 100%), 1fr));
    align-items: start;
    gap: 16px;
  }
  .column {
    display: flex;
    flex-direction: column;
    gap: 16px;
    min-width: 0;
  }
  section {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
  }
  h2 {
    padding: 0 4px;
    font-size: 13px;
    color: var(--text-2);
  }
  .rows > :global(* + *) {
    border-top: 1px solid var(--border);
  }
  .rows {
    overflow: hidden;
  }
  .other {
    display: flex;
    justify-content: space-between;
    gap: 16px;
    width: 100%;
    padding: 10px 16px;
    border: none;
    background: transparent;
    text-align: left;
    cursor: pointer;
  }
  .other:hover,
  .other[aria-pressed="true"] {
    background: var(--hover);
  }
  .other:focus-visible {
    outline-offset: -2px;
  }
</style>
