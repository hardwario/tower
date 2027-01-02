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
  import { nav } from "../../lib/nav.svelte";
  import { nodeName } from "../../lib/props";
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
  /** The node that was paired, once it is in the list. */
  const node = $derived(job?.addr ? live.nodes.find((n) => n.addr === job.addr) : undefined);

  const focus = (el: HTMLInputElement) => el.focus();
</script>

{#if job?.state === "done"}
  <div class="end">
    <div class="text">
      <p class="ok" role="status">
        <Icon name="check" size={16} />{fill(t().devices.paired, { name: node ? nodeName(t(), node) : shortAddr(job.addr ?? "") })}
      </p>
      <p class="muted small">{t().devices.pairedBody}</p>
    </div>
    <button class="btn ghost" type="button" data-action="close" onclick={onclose}>{t().devices.close}</button>
    {#if node}
      <button
        class="btn primary"
        type="button"
        data-action="open-node"
        onclick={() => {
          // Closing forgets the job, and with it which node it paired.
          const { addr_num } = node;
          onclose();
          nav.openNode(addr_num);
        }}
      >
        {t().devices.next.open_node}
      </button>
    {/if}
  </div>
{:else}
  <form
    onsubmit={(e) => {
      e.preventDefault();
      if (!busy && !tooLong && live.online) void boards.pair(device, name.trim());
    }}
  >
    <div>
      <h3>{t().devices.pairTitle}</h3>
      <p class="muted">{t().devices.pairBody}</p>
    </div>
    <div class="end">
      <label>
        <span>{t().devices.pairName}</span>
        <input
          class={["input", { bad: tooLong }]}
          name="node-name"
          autocomplete="off"
          placeholder={t().devices.pairNameHint}
          aria-invalid={tooLong}
          bind:value={name}
          disabled={busy}
          {@attach focus}
        />
      </label>
      <span class="text"></span>
      <button class="btn ghost" type="button" disabled={busy} onclick={onclose}>{t().devices.cancel}</button>
      <button class="btn primary" type="submit" data-action="pair-now" disabled={busy || tooLong || !live.online}>
        <Icon name={busy ? "loader" : "link"} size={14} />
        {t().devices.pairNow}
      </button>
    </div>
    {#if tooLong}<p class="error small" role="alert">{t().nodes.nameTooLong}</p>{/if}
    {#if !live.online}<p class="warn-text small">{t().devices.pairOffline}</p>{/if}
    {#if job?.state === "failed"}<Failure error={job.error} />{/if}
  </form>
{/if}

<style>
  form {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  h3 {
    font-size: 14.5px;
  }
  p {
    margin: 0;
  }
  label {
    display: flex;
    align-items: center;
    gap: 8px;
    font-weight: 500;
  }
  label .input {
    width: 200px;
  }
  .input.bad {
    border-color: var(--critical);
  }
  .end {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .text {
    flex: 1 1 0;
  }
  div.text {
    flex-basis: 260px;
  }
  .ok {
    display: flex;
    align-items: center;
    gap: 7px;
    font-weight: 600;
  }
  .ok :global(svg) {
    color: var(--good);
  }
</style>
