<script lang="ts">
  // "Use as the gateway" for one Radio Dongle (docs/gui/design.md, *The gateway's dongle*). When
  // another dongle is chosen, plugged in or not, it asks once first, as that one's nodes go out of
  // sight; otherwise one click does.
  import { api } from "../api";
  import { boards } from "../boards.svelte";
  import { explain } from "../format";
  import { t } from "../i18n/index.svelte";
  import { live } from "../live.svelte";
  import Icon from "./Icon.svelte";

  let { port, usbSerial }: { port: string; usbSerial: string } = $props();

  let step = $state<"idle" | "asking" | "checking">("idle");
  let error = $state<string | null>(null);

  async function choose() {
    step = "checking";
    error = null;
    try {
      // The board is not asked what it runs meanwhile: that would take its port from the check.
      await boards.hold(port, () => api.chooseDongle(usbSerial));
    } catch (e) {
      error = explain(t(), e);
    } finally {
      step = "idle";
    }
  }

  function click() {
    error = null;
    const chosen = live.settings?.gateway.dongle;
    if (chosen && chosen !== usbSerial) step = "asking";
    else void choose();
  }
</script>

<div class="use">
  {#if step === "checking"}
    <Icon name="loader" size={14} /><span class="muted">{t().useAsGateway.checking}</span>
  {:else if step === "asking"}
    <span>{t().useAsGateway.confirm}</span>
    <span class="answers">
      <button class="btn primary" type="button" onclick={choose}>{t().common.yes}</button>
      <button class="btn ghost" type="button" onclick={() => (step = "idle")}>{t().common.no}</button>
    </span>
  {:else}
    <button class="btn" type="button" data-action="use-as-gateway" onclick={click}>
      {t().useAsGateway.button}
    </button>
  {/if}
  {#if error}<span class="error" role="alert">{error}</span>{/if}
</div>

<style>
  .use {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px 10px;
    font-size: 13.5px;
  }
  .answers {
    display: flex;
    gap: 6px;
  }
</style>
