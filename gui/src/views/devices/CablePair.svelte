<script lang="ts">
  // Pair by cable (docs/gui/design.md, *Devices*): the node on this port gets the gateway's
  // network and a fresh key over its cable, and the gateway registers it; the name is optional
  // (the bridge names an unnamed node after its firmware).
  import { api, errorMessage } from "../../lib/api";
  import Icon from "../../lib/components/Icon.svelte";
  import { NAME_MAX_BYTES, explain, nameBytes, shortAddr } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import type { Device } from "../../lib/types";

  let {
    device,
    onclose,
    ondone,
    onbusy,
  }: {
    device: Device;
    onclose: () => void;
    ondone: (addr: string) => void;
    onbusy: (busy: boolean) => void;
  } = $props();

  let name = $state("");
  let busy = $state(false);
  let paired = $state<string | null>(null);
  let error = $state<unknown>(null);

  const tooLong = $derived(nameBytes(name.trim()) > NAME_MAX_BYTES);

  async function pair() {
    busy = true;
    error = null;
    onbusy(true);
    try {
      paired = await api.pairByCable(device.port, name.trim());
      ondone(paired);
    } catch (e) {
      error = e;
    } finally {
      busy = false;
      onbusy(false);
    }
  }
</script>

<form
  class="pair"
  onsubmit={(e) => {
    e.preventDefault();
    if (!busy && !tooLong && live.online && !paired) pair();
  }}
>
  <h3>{t().devices.pairTitle}</h3>
  {#if paired}
    <p class="ok"><Icon name="check" size={15} />{fill(t().devices.paired, { addr: shortAddr(paired) })}</p>
    <div class="buttons">
      <button class="btn primary" type="button" onclick={onclose}>{t().devices.close}</button>
    </div>
  {:else}
    <p class="muted">{t().devices.pairBody}</p>
    <label class="field">
      <span>{t().devices.pairName}</span>
      <input class={["input", { bad: tooLong }]} name="node-name" autocomplete="off" bind:value={name} disabled={busy} />
    </label>
    {#if !live.online}<p class="muted">{t().devices.pairOffline}</p>{/if}
    {#if error}
      <p class="error" role="alert">{explain(t(), error)}</p>
      {#if explain(t(), error) !== errorMessage(error)}<p class="muted small mono">{errorMessage(error)}</p>{/if}
    {/if}
    <div class="buttons">
      <button class="btn ghost" type="button" disabled={busy} onclick={onclose}>{t().devices.cancel}</button>
      <button class="btn primary" type="submit" data-action="pair-now" disabled={busy || tooLong || !live.online}>
        {#if busy}<Icon name="loader" size={14} />{:else}<Icon name="link" size={14} />{/if}
        {t().devices.pairNow}
      </button>
    </div>
  {/if}
</form>

<style>
  .pair {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 14px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    box-shadow: inset 0 0 0 1px var(--border);
  }
  h3 {
    margin: 0;
    font-size: 14px;
    font-weight: 600;
  }
  p {
    margin: 0;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-width: 260px;
  }
  .field > span {
    font-size: 12px;
    font-weight: 500;
    color: var(--text-muted);
  }
  .input.bad {
    border-color: var(--critical);
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .ok {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--good-text);
    font-weight: 500;
  }
  .error {
    color: var(--critical);
  }
  .small {
    font-size: 12px;
    -webkit-user-select: text;
    user-select: text;
  }
</style>
