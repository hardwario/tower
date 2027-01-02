<script lang="ts">
  // Over-the-air pairing (docs/gui/design.md, *Nodes*): what to do on the node, the countdown of the gateway's
  // window on `gateway/pairing`, the node that joined. The join is read from the retained topic, so a join
  // from another client or a late one shows here too.
  import { gatewayBand } from "../../lib/band.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { explain, remaining, shortAddr } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { overAir, WINDOWS } from "../../lib/pairing.svelte";
  import PairingGuide from "./PairingGuide.svelte";

  /** The node that was refused and removed since: its turn to ask again. */
  let removed = $state<string | null>(null);
  let removing = $state(false);
  let notRemoved = $state.raw<unknown>(null);

  const waits = $derived(live.pairs || overAir.asked);
  const joined = $derived(live.join);
  const error = $derived(notRemoved ?? overAir.error);
  /** A node that asked to join and is in the list already: the gateway refuses it until it is removed. */
  const refused = $derived(live.pairing?.refused ?? null);
  const refusedName = $derived(
    live.nodes.find((n) => n.addr === refused)?.name ?? (refused ? shortAddr(refused) : ""),
  );

  $effect(() => {
    if (live.online) void gatewayBand.read();
  });

  /** The node that asks is the one in the list: forget it, so that it can join again. */
  async function remove(addr: string) {
    [removing, notRemoved] = [true, null];
    try {
      await live.removeNode(addr);
      removed = addr;
    } catch (e) {
      notRemoved = e;
    } finally {
      removing = false;
    }
  }
</script>

<section class="card pairing" aria-labelledby="pairing-title">
  <header>
    <h2 id="pairing-title">{t().pairing.title}</h2>
    {#if !waits}
      <button class="btn ghost icon" type="button" aria-label={t().common.close} onclick={() => overAir.close()}>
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
      <button class="btn primary" type="button" onclick={() => overAir.close()}>{t().pairing.done}</button>
      <button class="btn" type="button" data-action="another" disabled={!live.online} onclick={() => overAir.start()}>{t().pairing.another}</button>
    </div>
  {:else if waits}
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
      <PairingGuide />
    {/if}
    {#if error !== null}<p class="error" role="alert">{explain(t(), error)}</p>{/if}
    <div class="row">
      <Icon name="loader" size={16} />
      <span>{t().pairing.waiting}</span>
      {#if live.pairs && live.pairing?.remaining != null}
        <span class="muted tabular">
          {fill(t().pairing.remaining, { time: remaining(t(), live.pairing.remaining) })}
        </span>
      {/if}
      <span class="grow"></span>
      <button class="btn" type="button" disabled={overAir.cancelling} onclick={() => overAir.cancel()}>{t().common.cancel}</button>
    </div>
  {:else}
    {#if overAir.expired}<p role="status">{t().pairing.expired}</p>{/if}
    {#if error !== null}<p class="error" role="alert">{fill(t().pairing.failed, { error: explain(t(), error) })}</p>{/if}
    {#if !live.online}<p class="muted">{t().pairing.needsGateway}</p>{/if}
    <PairingGuide />
    <div class="row">
      <label class="window">
        <span>{t().pairing.window}</span>
        <select class="select" bind:value={overAir.seconds}>
          {#each WINDOWS as w (w)}
            <option value={w}>{remaining(t(), w)}</option>
          {/each}
        </select>
      </label>
      <button class="btn primary" type="button" data-action="try-again" disabled={!live.online} onclick={() => overAir.start()}>
        <Icon name="radio" size={14} />{t().pairing.tryAgain}
      </button>
    </div>
  {/if}
</section>

<style>
  .pairing {
    display: flex;
    flex-direction: column;
    gap: 14px;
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
