<script lang="ts">
  // What keeps the network from working, one banner per cause (docs/gui/design.md, *Banners*).
  import Banner from "../../lib/components/Banner.svelte";
  import RestartButton from "../../lib/components/RestartButton.svelte";
  import { chosenAsGateway } from "../../lib/devices";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import type { SeenDongle } from "../../lib/types";

  const g = $derived(live.gateway);
  const l = $derived(live.link);
  const b = $derived(live.broker);
  let choosing = $state(false);

  /**
   * The search lists the dongles to choose between: make one the gateway's (applies at once; a
   * failed save shows in the app's save bar).
   */
  async function use(d: SeenDongle, all: SeenDongle[]) {
    choosing = true;
    try {
      await live.useAsGateway(d, all);
    } finally {
      choosing = false;
    }
  }
</script>

<div class="banners">
  {#if live.app?.simulated}
    <Banner title={t().banners.simulatedTitle}>{t().banners.simulatedBody}</Banner>
  {/if}
  {#if live.restartPending}
    <Banner title={t().banners.restartTitle}>
      {t().banners.restartBody}
      {#snippet actions()}<RestartButton />{/snippet}
    </Banner>
  {/if}
  {#if g.state === "searching"}
    <Banner title={t().banners.notFoundTitle}>
      {fill(t().banners.notFoundBody, { reason: g.reason })}
      {#if g.dongles.length}
        <ul class="dongles">
          {#each g.dongles as d (d.port)}
            <li>
              <span class="mono">{d.usb_serial ?? d.port}</span>
              {#if d.usb_serial}<span class="muted">{d.port}</span>{/if}
              {#if !(live.settings && chosenAsGateway(d, g.dongles, live.settings.gateway))}
                <button class="btn" type="button" data-action="use-as-gateway" disabled={choosing} onclick={() => use(d, g.dongles)}>
                  {t().devices.useAsGateway}
                </button>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </Banner>
  {:else if g.state === "busy"}
    <Banner kind="warning" title={t().banners.busyTitle}>{fill(t().banners.busyBody, { error: g.error })}</Banner>
  {:else if g.state === "refused"}
    <Banner kind="error" title={t().banners.refusedTitle}>{fill(t().banners.refusedBody, { reason: g.reason })}</Banner>
  {:else if g.state === "lost"}
    <Banner kind="error" title={t().banners.lostTitle}>{fill(t().banners.lostBody, { error: g.error })}</Banner>
  {:else if g.state === "running" && live.status?.state === "degraded"}
    <Banner kind="warning" title={t().banners.degradedTitle}>{t().banners.degradedBody}</Banner>
  {/if}
  {#if b.state === "error"}
    <Banner kind="error" title={t().banners.brokerTitle}>{b.message}</Banner>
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
  .banners:empty {
    display: none;
  }
  .dongles {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 8px 0 0;
    padding: 0;
    list-style: none;
  }
  .dongles li {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }

</style>
