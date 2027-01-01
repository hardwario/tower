<script lang="ts">
  // The Nodes page (docs/gui/design.md, *Nodes*): pair, list, rename, remove; the gateway card.
  import Icon from "../lib/components/Icon.svelte";
  import { fill, plural, t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import GatewayBanners from "./nodes/GatewayBanners.svelte";
  import GatewayCard from "./nodes/GatewayCard.svelte";
  import NodeTable from "./nodes/NodeTable.svelte";
  import PairingPanel from "./nodes/PairingPanel.svelte";

  let pairing = $state(false);

  const good = $derived(live.nodes.filter((n) => n.health === "good").length);
  /** A window opened elsewhere (the CLI, another client) or a join to confirm shows the panel too. */
  const showPairing = $derived(pairing || live.pairing?.state === "open" || live.join !== null);
</script>

<div class="view">
  <div class="page-head">
    <div>
      <h1>{t().nodes.title}</h1>
      {#if live.nodes.length}
        <p class="muted summary">
          {fill(t().nodes.summary, { count: plural(t().nodes.count, live.nodes.length), good })}
        </p>
      {/if}
    </div>
    {#if !showPairing}
      <button class="btn primary" type="button" disabled={!live.online} onclick={() => (pairing = true)}>
        <Icon name="plus" size={14} />
        {t().nodes.pair}
      </button>
    {/if}
  </div>

  <GatewayBanners />

  {#if showPairing}
    <PairingPanel onclose={() => (pairing = false)} />
  {/if}

  {#if live.nodes.length}
    <NodeTable />
  {:else}
    <div class="card empty">
      <Icon name="nodes" size={28} stroke={1.5} />
      <h2>{t().nodes.emptyTitle}</h2>
      <p class="muted">{live.online ? t().nodes.emptyBody : t().nodes.waitingGateway}</p>
    </div>
  {/if}

  {#if live.gateway.state === "running" || live.status}
    <GatewayCard />
  {/if}
</div>

<style>
  .summary {
    margin: 2px 0 0;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 32px 18px;
    text-align: center;
    color: var(--text-muted);
  }
  .empty h2 {
    font-size: 15px;
    color: var(--text);
  }
  .empty p {
    margin: 0;
    max-width: 52ch;
  }
</style>
