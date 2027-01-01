<script lang="ts">
  // What keeps the network from working, one banner per cause (docs/gui/design.md, *Banners*).
  import Banner from "../../lib/components/Banner.svelte";
  import UseAsGateway from "../../lib/components/UseAsGateway.svelte";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";

  const g = $derived(live.gateway);
  const l = $derived(live.link);
  const b = $derived(live.broker);
  const chosen = $derived(live.settings?.gateway.dongle);
</script>

<div class="banners">
  {#if live.app?.simulated}
    <Banner title={t().banners.simulatedTitle}>{t().banners.simulatedBody}</Banner>
  {/if}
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
  {:else if g.state === "busy"}
    <Banner kind="warning" title={t().banners.busyTitle}>{fill(t().banners.busyBody, { error: g.error })}</Banner>
  {:else if g.state === "refused"}
    <Banner kind="error" title={t().banners.refusedTitle}>
      {fill(t().banners.refused[g.why], { reason: g.reason })}
    </Banner>
  {:else if g.state === "lost" && !(g.why === "broker" && b.state === "error")}
    <!-- A broker that did not start says so itself, below. -->
    <Banner kind="error" title={t().banners.lostTitle}>{fill(t().banners.lost[g.why], { error: g.error })}</Banner>
  {:else if g.state === "off" && live.status?.state === "degraded"}
    <Banner kind="warning" title={t().banners.degradedTitle}>{t().banners.degradedBody}</Banner>
  {/if}
  {#if b.state === "error"}
    <Banner kind="error" title={t().banners.brokerTitle}>{fill(t().banners.lost.broker, { error: b.message })}</Banner>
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
  .banners:empty {
    display: none;
  }
</style>
