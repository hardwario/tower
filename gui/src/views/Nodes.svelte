<script lang="ts">
  // The Nodes page (docs/gui/design.md, *Nodes*): the gateway and its nodes as a list, a page of its own for
  // each of them, and pairing.
  import Icon from "../lib/components/Icon.svelte";
  import PageHead from "../lib/components/PageHead.svelte";
  import { t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import { nav } from "../lib/nav.svelte";
  import { overAir } from "../lib/pairing.svelte";
  import { countText } from "../lib/props";
  import GatewayBanners from "./nodes/GatewayBanners.svelte";
  import GatewayPage from "./nodes/GatewayPage.svelte";
  import NodeList from "./nodes/NodeList.svelte";
  import NodePage from "./nodes/NodePage.svelte";
  import NoNodes from "./nodes/NoNodes.svelte";
  import PairingPanel from "./nodes/PairingPanel.svelte";

  const open = $derived(typeof nav.node === "number" ? live.nodes.find((n) => n.addr_num === nav.node) : undefined);
  /** A window opened elsewhere (the CLI, another client) or a join to confirm shows the panel too. */
  const showPairing = $derived(overAir.shown || live.pairs || live.join !== null);
</script>

<div class="view">
  {#if nav.node === "gateway"}
    <GatewayPage />
  {:else if open}
    {#key open.addr}<NodePage node={open} />{/key}
  {:else}
    <PageHead page="nodes" sub={countText(t(), live.nodes, live.online)}>
      {#if !showPairing}
        <button class="btn primary" type="button" data-action="pair" disabled={!live.online} onclick={() => overAir.start()}>
          <Icon name="plus" size={14} />{t().nodes.pair}
        </button>
      {/if}
    </PageHead>

    {#if nav.node !== null}<p class="muted gone" role="status">{t().node.missing}</p>{/if}
    <GatewayBanners />
    {#if showPairing}<PairingPanel />{/if}
    <NodeList />
    {#if !live.nodes.length && !showPairing}
      <NoNodes />
    {/if}
  {/if}
</div>

<style>
  .gone {
    margin: 2px 0 0;
  }
</style>
