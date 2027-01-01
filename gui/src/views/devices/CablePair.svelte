<script lang="ts">
  // Pair by cable (docs/gui/design.md, *Devices*): the node on this port gets the gateway's
  // network and a fresh key over its cable, and the gateway registers it; the name is optional
  // (the bridge names an unnamed node after its firmware).
  import { boards, type Job } from "../../lib/boards.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { NAME_MAX_BYTES, nameBytes, shortAddr } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import type { Device } from "../../lib/types";

  let {
    device,
    job,
    onclose,
  }: {
    device: Device;
    /** The pairing under way, or how the last one ended. */
    job: Extract<Job, { kind: "pair" }> | null;
    onclose: () => void;
  } = $props();

  let name = $state("");

  const busy = $derived(job?.state === "running");
  const tooLong = $derived(nameBytes(name.trim()) > NAME_MAX_BYTES);
</script>

<form
  class="pair"
  onsubmit={(e) => {
    e.preventDefault();
    if (!busy && !tooLong && live.online && job?.state !== "done") void boards.pair(device, name.trim());
  }}
>
  <h3>{t().devices.pairTitle}</h3>
  {#if job?.state === "done"}
    <p class="ok" role="status">
      <Icon name="check" size={15} />{fill(t().devices.paired, { addr: shortAddr(job.addr ?? "") })}
    </p>
    <div class="buttons">
      <button class="btn primary" type="button" onclick={onclose}>{t().devices.close}</button>
    </div>
  {:else}
    <p class="muted">{t().devices.pairBody}</p>
    <label class="field">
      <span>{t().devices.pairName}</span>
      <input
        class={["input", { bad: tooLong }]}
        name="node-name"
        autocomplete="off"
        aria-invalid={tooLong}
        bind:value={name}
        disabled={busy}
      />
    </label>
    {#if tooLong}<p class="error small" role="alert">{t().nodes.nameTooLong}</p>{/if}
    {#if !live.online}<p class="muted">{t().devices.pairOffline}</p>{/if}
    {#if job?.state === "failed"}<Failure error={job.error} />{/if}
    <div class="buttons">
      <button class="btn ghost" type="button" disabled={busy} onclick={onclose}>{t().devices.cancel}</button>
      <button class="btn primary" type="submit" data-action="pair-now" disabled={busy || tooLong || !live.online}>
        <Icon name={busy ? "loader" : "link"} size={14} />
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
    font-size: 14px;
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
</style>
