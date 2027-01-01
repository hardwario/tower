<script lang="ts">
  // Over-the-air pairing (docs/gui/design.md, *Nodes*): open a window, follow its countdown on
  // `gateway/pairing`, show the node that joined. The join is read from the retained topic, so a
  // join from another client or a late one shows here too.
  import { api } from "../../lib/api";
  import Icon from "../../lib/components/Icon.svelte";
  import { explain, remaining, shortAddr } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";

  let { onclose }: { onclose: () => void } = $props();

  const WINDOWS = [60, 120, 300, 600];
  let windowS = $state(120);
  /** Waiting for `start_pairing` to answer. */
  let running = $state(false);
  let cancelled = false;
  let cancelling = $state(false);
  /** The node that was refused and removed since: its turn to ask again. */
  let removed = $state<string | null>(null);
  let removing = $state(false);
  let expired = $state(false);
  let error = $state<string | null>(null);

  const open = $derived(live.pairing?.state === "open");
  const joined = $derived(live.join);
  /** A node that asked to join and is in the list already: the gateway refuses it until it is removed. */
  const refused = $derived(live.pairing?.refused ?? null);
  const refusedName = $derived(
    live.nodes.find((n) => n.addr === refused)?.name ?? (refused ? shortAddr(refused) : ""),
  );

  async function start() {
    error = null;
    expired = false;
    removed = null;
    running = true;
    cancelled = false;
    try {
      const r = await api.startPairing(windowS);
      if (!r.joined && !cancelled) expired = true;
    } catch (e) {
      error = explain(t(), e);
    } finally {
      running = false;
    }
  }

  async function cancel() {
    cancelled = cancelling = true;
    error = null;
    try {
      await api.cancelPairing();
    } catch (e) {
      error = explain(t(), e);
    } finally {
      cancelling = false;
    }
  }

  /** The node that asks is the one in the list: forget it, so that it can join again. */
  async function remove(addr: string) {
    removing = true;
    error = null;
    try {
      await api.removeNode(addr);
      removed = addr;
    } catch (e) {
      error = explain(t(), e);
    } finally {
      removing = false;
    }
  }

  /** Done and the X alike: an unacknowledged join would hold the panel open. */
  function close() {
    live.acknowledgeJoin();
    onclose();
  }
</script>

{#snippet steps()}
  <ol class="steps">
    <li>{t().pairing.stepHold}</li>
    <li>{t().pairing.stepRelease}</li>
    <li>{t().pairing.stepDone}</li>
  </ol>
  <p class="hint">{t().pairing.twoButtons}</p>
  <p class="hint">{t().pairing.nothing}</p>
{/snippet}

<section class="card pairing" aria-labelledby="pairing-title">
  <header>
    <h2 id="pairing-title">{t().pairing.title}</h2>
    {#if !open && !running}
      <button class="btn ghost icon" type="button" aria-label={t().common.close} onclick={close}>
        <Icon name="close" size={14} />
      </button>
    {/if}
  </header>

  {#if joined}
    <div class="joined" role="status">
      <Icon name="check" size={18} />
      <div>
        <div class="title">{fill(t().pairing.joinedTitle, { addr: shortAddr(joined) })}</div>
        <p>{t().pairing.joinedBody}</p>
      </div>
    </div>
    <div class="row">
      <button class="btn primary" type="button" onclick={close}>{t().pairing.done}</button>
    </div>
  {:else if open || running}
    {#if refused && refused === removed}
      <p class="refused" role="status">{fill(t().pairing.refusedRemoved, { name: shortAddr(refused) })}</p>
    {:else if refused}
      <div class="refused" role="alert">
        <span>{fill(t().pairing.refused, { name: refusedName })}</span>
        <button class="btn" type="button" data-action="remove-refused" disabled={removing} onclick={() => remove(refused)}>
          <Icon name="trash" size={14} />{t().pairing.refusedRemove}
        </button>
      </div>
    {:else}
      {@render steps()}
    {/if}
    {#if error}<p class="error" role="alert">{error}</p>{/if}
    <div class="row">
      <Icon name="loader" size={16} />
      <span>{t().pairing.waiting}</span>
      {#if open && live.pairing?.remaining != null}
        <span class="muted tabular">
          {fill(t().pairing.remaining, { time: remaining(t(), live.pairing.remaining) })}
        </span>
      {/if}
      <span class="grow"></span>
      <button class="btn" type="button" disabled={cancelling} onclick={cancel}>{t().common.cancel}</button>
    </div>
  {:else}
    {@render steps()}
    {#if expired}<p class="muted">{t().pairing.expired}</p>{/if}
    {#if error}<p class="error" role="alert">{fill(t().pairing.failed, { error })}</p>{/if}
    {#if !live.online}<p class="muted">{t().pairing.needsGateway}</p>{/if}
    <div class="row">
      <label class="window">
        <span>{t().pairing.window}</span>
        <select class="select" bind:value={windowS}>
          {#each WINDOWS as w (w)}
            <option value={w}>{remaining(t(), w)}</option>
          {/each}
        </select>
      </label>
      <button class="btn primary" type="button" disabled={!live.online} onclick={start}>
        <Icon name="radio" size={14} />
        {expired || error ? t().pairing.tryAgain : t().pairing.open}
      </button>
    </div>
  {/if}
</section>

<style>
  .pairing {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 16px 18px;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  h2 {
    font-size: 15px;
  }
  p {
    margin: 0;
  }
  .steps {
    margin: 0;
    padding-left: 20px;
    max-width: 70ch;
  }
  .steps li + li {
    margin-top: 4px;
  }
  .hint {
    color: var(--text-2);
    max-width: 70ch;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .grow {
    flex: 1;
  }
  .window {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .refused {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px 12px;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--warning-weak);
  }
  .joined {
    display: flex;
    gap: 10px;
    color: var(--good-text);
  }
  .joined p {
    color: var(--text-2);
    max-width: 70ch;
  }
  .joined .title {
    font-weight: 600;
    color: var(--text);
  }
</style>
