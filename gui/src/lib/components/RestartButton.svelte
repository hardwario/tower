<script lang="ts">
  // "Restart now", asked once more (the gateway then starts on what the settings choose, and the
  // nodes of the dongle it leaves are out of reach): the app starts again, its service stopped
  // first. Refused while the app is busy with a board or the pairing window.
  import { api } from "../api";
  import { explain } from "../format";
  import { t } from "../i18n/index.svelte";
  import Icon from "./Icon.svelte";

  let asking = $state(false);
  let restarting = $state(false);
  let error = $state<string | null>(null);

  async function restart() {
    restarting = true;
    try {
      await api.restartApp();
    } catch (e) {
      error = explain(t(), e);
      asking = false;
      restarting = false;
    }
  }
</script>

<span class="restart">
  {#if asking}
    <span>{t().common.restartAsk}</span>
    <button class="btn danger" type="button" data-action="restart" disabled={restarting} onclick={restart}>
      {t().common.yes}
    </button>
    <button class="btn ghost" type="button" disabled={restarting} onclick={() => (asking = false)}>{t().common.no}</button>
  {:else}
    <button class="btn" type="button" data-action="restart-ask" onclick={() => ((asking = true), (error = null))}>
      <Icon name="refresh" size={14} />{t().common.restartNow}
    </button>
  {/if}
  {#if error}<span class="error" role="alert">{error}</span>{/if}
</span>

<style>
  .restart {
    display: inline-flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .error {
    color: var(--critical);
  }
</style>
