<script lang="ts">
  // The gateway at a glance (docs/gui/design.md, *Nodes*): its retained status and stats, a
  // reboot, and the log of what the service saw happen to it.
  import { onDestroy } from "svelte";
  import { api, on } from "../../lib/api";
  import Confirm from "../../lib/components/Confirm.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { explain, shortAddr, uptime } from "../../lib/format";
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";

  const LOG_KEPT = 200;
  /** A gateway that logs a lot is read this often. */
  const LOG_EVERY_MS = 250;

  let confirming = $state(false);
  let rebooting = $state(false);
  let restarting = $state(false);
  let error = $state.raw<unknown>(null);
  let showLog = $state(false);
  let log = $state.raw<string[] | null>(null);
  let copied = $state(false);
  let timers: ReturnType<typeof setTimeout>[] = [];
  onDestroy(() => timers.forEach(clearTimeout));

  function later(ms: number, what: () => void) {
    timers.push(setTimeout(what, ms));
  }

  const brokerAddr = $derived(live.broker.state === "listening" ? live.broker.addr : null);
  const port = $derived(
    live.status?.serial_port ?? ("port" in live.gateway && live.gateway.port ? live.gateway.port : null),
  );

  async function reboot() {
    rebooting = true;
    error = null;
    try {
      await api.rebootGateway();
      restarting = true;
      later(5000, () => (restarting = false));
    } catch (e) {
      error = e;
    } finally {
      rebooting = false;
      confirming = false;
    }
  }

  // The lines have no numbers, so what is new is read with what was there: both are in this process.
  $effect(() => {
    if (!showLog) return;
    let waits: ReturnType<typeof setTimeout> | undefined;
    const read = async () => {
      waits = undefined;
      try {
        log = await api.gatewayLog(LOG_KEPT);
      } catch (e) {
        error = e;
        showLog = false;
      }
    };
    const listening = on("gateway-log", () => (waits ??= setTimeout(read, LOG_EVERY_MS)));
    void listening.then(read);
    return () => {
      clearTimeout(waits);
      void listening.then((unlisten) => unlisten());
      log = null;
    };
  });

  /** The newest line stays in view, unless the user scrolled up to read. */
  function newestInView(el: HTMLPreElement) {
    const atEnd = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
    el.textContent = log?.length ? log.join("\n") : t().gateway.logEmpty;
    if (atEnd || !el.dataset.read) el.scrollTop = el.scrollHeight;
    el.dataset.read = "1";
  }

  async function copyLog() {
    try {
      await navigator.clipboard.writeText((log ?? []).join("\n"));
      copied = true;
      later(1500, () => (copied = false));
    } catch (e) {
      error = e;
    }
  }
</script>

<section class="card gateway" aria-labelledby="gateway-title">
  <header>
    <h2 id="gateway-title">{t().gateway.title}</h2>
    <div class="actions">
      <button class="btn ghost" type="button" aria-expanded={showLog} onclick={() => (showLog = !showLog)}>
        <Icon name="log" size={14} />
        {showLog ? t().gateway.hideLog : t().gateway.log}
      </button>
      {#if confirming}
        <Confirm yes={t().gateway.reboot} busy={rebooting} onyes={reboot} onno={() => (confirming = false)} />
      {:else}
        <button
          class="btn"
          type="button"
          data-action="reboot"
          disabled={!live.online}
          onclick={() => {
            confirming = true;
            error = null;
          }}
        >
          <Icon name="reset" size={14} />
          {t().gateway.reboot}
        </button>
      {/if}
    </div>
  </header>
  {#if confirming}<p class="note" role="status">{t().gateway.rebootConfirm}</p>{/if}
  {#if restarting}<p class="note" role="status">{t().gateway.rebooted}</p>{/if}
  {#if error !== null}<p class="error" role="alert">{explain(t(), error)}</p>{/if}

  <dl>
    {#if live.status}
      <div><dt>{t().gateway.address}</dt><dd class="mono">{shortAddr(live.status.addr)}</dd></div>
      <div>
        <dt>{t().gateway.firmware}</dt>
        <dd>{live.status.firmware} {live.status.firmware_version}</dd>
      </div>
    {/if}
    {#if port}<div><dt>{t().gateway.port}</dt><dd class="mono">{port}</dd></div>{/if}
    {#if live.stats}
      <div><dt>{t().gateway.uptime}</dt><dd class="tabular">{uptime(live.stats.uptime)}</dd></div>
      <div><dt>{t().gateway.uplinks}</dt><dd class="tabular">{live.stats.uplinks}</dd></div>
      <div><dt>{t().gateway.queued}</dt><dd class="tabular">{live.stats.queued}</dd></div>
      {#if live.stats.rssi != null}
        <div><dt>{t().gateway.rssi}</dt><dd class="tabular">{live.stats.rssi} dBm</dd></div>
      {/if}
    {/if}
    {#if brokerAddr}<div><dt>{t().gateway.broker}</dt><dd class="mono">{brokerAddr}</dd></div>{/if}
  </dl>

  {#if log}
    <div class="log">
      <!-- svelte-ignore a11y_no_noninteractive_tabindex (a list that scrolls is read with the arrow keys) -->
      <pre class="mono" aria-label={t().gateway.log} tabindex="0" {@attach newestInView}></pre>
      <button class="btn ghost icon" type="button" aria-label={t().common.copy} title={t().common.copy} onclick={copyLog}>
        <Icon name={copied ? "check" : "copy"} size={14} />
      </button>
    </div>
  {/if}
</section>

<style>
  .gateway {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 16px 18px;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-wrap: wrap;
    gap: 10px;
  }
  h2 {
    font-size: 15px;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .note {
    margin: 0;
    color: var(--text-2);
  }
  dl {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(170px, 1fr));
    gap: 10px 18px;
    margin: 0;
  }
  dt {
    font-size: 12px;
    color: var(--text-muted);
  }
  dd {
    margin: 0;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  .log {
    position: relative;
  }
  .log .btn {
    position: absolute;
    top: 6px;
    right: 12px;
    background: var(--surface-2);
  }
  pre {
    max-height: 260px;
    overflow: auto;
    margin: 0;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    white-space: pre-wrap;
    -webkit-user-select: text;
    user-select: text;
  }
</style>
