<script lang="ts">
  // What keeps the network from working, one banner per cause (docs/gui/design.md, *Banners*).
  import Banner from "../../lib/components/Banner.svelte";
  import Demo from "../../lib/components/Demo.svelte";
  import UseAsGateway from "../../lib/components/UseAsGateway.svelte";
  import { listens } from "../../lib/broker";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import { installHelps } from "../../lib/status";
  import { showMore } from "../settings/Connection.svelte";

  const g = $derived(live.gateway);
  const l = $derived(live.link);
  const b = $derived(live.broker);
  const chosen = $derived(live.settings?.gateway.dongle);
</script>

<div class="banners">
  {#if live.app?.simulated}<Demo />{/if}
  {#if g.state === "asking" && g.dongles.length === 0}
    <Banner kind="warning" title={t().banners.plugTitle}>
      {chosen ? fill(t().banners.plugChosen, { serial: chosen }) : t().banners.plugBody}
    </Banner>
  {:else if g.state === "asking"}
    <Banner kind="warning" title={t().banners.chooseTitle}>
      {chosen ? fill(t().banners.chooseOther, { serial: chosen }) : t().banners.chooseBody}
      <ul class="dongles">
        {#each g.dongles as d (d.port)}
          <li data-dongle={d.usb_serial}>
            <span class="which"><span class="mono">{d.port}</span>{` · ${d.usb_serial}`}</span>
            <UseAsGateway port={d.port} usbSerial={d.usb_serial} />
          </li>
        {/each}
      </ul>
    </Banner>
  {:else if g.state === "flashing"}
    <Banner title={t().banners.flashingTitle}>{t().banners.flashingBody}</Banner>
  {:else if g.state === "busy"}
    <Banner kind="warning" title={t().banners.busyTitle}>{fill(t().banners.busyBody, { error: g.error })}</Banner>
  {:else if g.state === "refused"}
    {const port = $derived(installHelps(g))}
    {#snippet install()}
      <button class="btn primary" type="button" data-action="install-gateway" onclick={() => port && nav.openBoard(port, "flash")}>
        {t().devices.installGateway}
      </button>
    {/snippet}
    <Banner
      kind="error"
      title={t().banners.refusedTitle}
      actions={port ? install : undefined}
    >
      {fill(t().banners.refused[g.why], { reason: g.reason })}
    </Banner>
  {:else if g.state === "lost" && !(g.why === "broker" && b.state === "error")}
    <!-- A broker that did not start says so itself, below. -->
    <Banner kind="error" title={t().banners.lostTitle}>{fill(t().banners.lost[g.why], { port: listens(live.settings?.broker.bind ?? "").port, error: g.error })}</Banner>
  {:else if g.state === "off" && live.status?.state === "degraded"}
    <Banner kind="warning" title={t().banners.degradedTitle}>{t().banners.degradedBody}</Banner>
  {/if}
  {#if b.state === "error"}
    {#snippet changePort()}
      <button class="btn" type="button" data-action="change-port" onclick={() => (showMore(), nav.open("settings"))}>{t().banners.changePort}</button>
    {/snippet}
    <Banner kind="error" title={t().banners.brokerTitle} actions={changePort}>
      {fill(t().banners.lost.broker, { port: listens(live.settings?.broker.bind ?? "").port, error: b.message })}
    </Banner>
  {/if}
  {#if l.state === "schema_mismatch"}
    <Banner kind="error" title={t().banners.mismatchTitle}>
      {fill(t().banners.mismatchBody, { theirs: l.theirs, ours: l.ours })}
    </Banner>
  {:else if l.state === "failed" || (l.state === "connecting" && l.error)}
    <Banner kind="warning" title={t().banners.linkTitle}>
      {fill(t().banners.linkBody, { target: l.target, error: l.error ?? "" })}
    </Banner>
  {/if}
</div>

<style>
  .banners {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .banners:not(:has(*)) {
    display: none;
  }
  .dongles {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin: 8px 0 0;
    padding: 0;
    list-style: none;
  }
  .dongles li {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px 12px;
  }
  .which {
    overflow-wrap: anywhere;
  }
</style>
