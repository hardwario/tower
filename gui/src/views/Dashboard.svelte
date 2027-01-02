<script lang="ts">
  // The Dashboard (docs/gui/design.md, *Dashboard*): every node at a glance, with no setting up: pairing a
  // node makes its card. Until there is one, the way to it.
  import { arranged } from "../lib/cards";
  import EventList from "../lib/components/EventList.svelte";
  import Failure from "../lib/components/Failure.svelte";
  import HoursControl from "../lib/components/HoursControl.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import NowButton from "../lib/components/NowButton.svelte";
  import PageHead from "../lib/components/PageHead.svelte";
  import { t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import { countText } from "../lib/props";
  import { Span } from "../lib/span.svelte";
  import type { Node } from "../lib/types";
  import Arrange from "./dashboard/Arrange.svelte";
  import FirstSteps from "./dashboard/FirstSteps.svelte";
  import NodeCard from "./dashboard/NodeCard.svelte";
  import GatewayBanners from "./nodes/GatewayBanners.svelte";
  import NoNodes from "./nodes/NoNodes.svelte";

  const nodes = $derived(live.nodes);
  const hidden = $derived(live.cards.filter((c) => c.hidden).map((c) => c.addr));
  const cards = $derived(arranged(nodes, live.cards).filter((n) => !hidden.includes(n.addr_num)));
  let arranging = $state(false);
  /** The charts move together. */
  const span = new Span();

  const CARD = 380;
  const GAP = 16;
  let width = $state(0);
  /** The cards are not of one height: each goes to the column that is the shortest so far. */
  const columns = $derived.by(() => {
    const all = Array.from({ length: Math.max(1, Math.floor((width + GAP) / (CARD + GAP))) }, () => ({
      height: 0,
      nodes: [] as Node[],
    }));
    for (const node of cards) {
      const shortest = all.reduce((best, c) => (c.height < best.height ? c : best));
      shortest.nodes.push(node);
      shortest.height += about(node);
    }
    return all;
  });
  /** The events go below the shortest. */
  const last = $derived(columns.reduce((best, c) => (c.height < best.height ? c : best)));

  /** The height of a card, about: its head, a chart, a row for each control. */
  function about(node: Node): number {
    const table = live.tableOf(node);
    const controls = (table?.props ?? []).filter((p) => p.access === "control").length;
    return (controls && node.kind === "actuator" ? 90 : 300) + Math.min(controls, 4) * 56;
  }

  /** Whoever had nodes before is not shown the way to the first one, unless there really is none left. */
  let settled = $state(false);
  const first = $derived(!nodes.length && live.gateway.state !== "off" && (live.hadNodes === false || settled));
  $effect(() => {
    settled = false;
    if (!live.online || live.nodes.length) return;
    // The nodes come right after the gateway.
    const wait = setTimeout(() => (settled = true), 1000);
    return () => clearTimeout(wait);
  });

  /** The steps say it themselves. */
  const stepsSayIt = $derived(first && live.gateway.state === "asking" && live.broker.state !== "error");
</script>

<div class="view wide">
  <PageHead page="dashboard" sub={countText(t(), nodes, live.online)}>
    {#if arranging && nodes.length}
      <button class="btn primary" type="button" data-action="arranged" onclick={() => (arranging = false)}>{t().dashboard.arranged}</button>
    {:else if nodes.length}
      <NowButton {span} />
      <button class="btn ghost" type="button" data-action="arrange" onclick={() => (arranging = true)}>
        <Icon name="grid" size={14} />{t().dashboard.arrange}
      </button>
      <HoursControl {span} />
    {/if}
  </PageHead>

  {#if !stepsSayIt}<GatewayBanners />{/if}
  {#if live.cardsError !== null}<Failure error={live.cardsError} />{/if}

  {#if arranging && nodes.length}
    <Arrange {nodes} />
  {:else if nodes.length}
    {#if !cards.length}<p class="muted">{t().dashboard.allHidden}</p>{/if}
    <div class="cards">
      <!-- Measured beside the cards: a height that changes with the number of columns would be told again. -->
      <div class="width" bind:clientWidth={width}></div>
      {#each columns as column, i (i)}
        <div class="column">
          {#each column.nodes as node (node.addr)}<NodeCard {node} {span} />{/each}
          {#if column === last}
            <section class="card events">
              <h2>{t().node.events}</h2>
              <EventList named limit={7} />
            </section>
          {/if}
        </div>
      {/each}
    </div>
  {:else if first}
    <FirstSteps />
  {:else if live.gateway.state === "off" || !live.online}
    <NoNodes />
  {/if}
</div>

<style>
  .cards {
    position: relative;
    display: flex;
    gap: 16px;
  }
  .width {
    position: absolute;
    inset: 0 0 auto;
  }
  .column {
    display: flex;
    flex: 1 1 0;
    flex-direction: column;
    gap: 16px;
    min-width: 0;
  }
  .events h2 {
    padding: 16px 16px 4px;
    font-size: 14.5px;
  }
</style>
