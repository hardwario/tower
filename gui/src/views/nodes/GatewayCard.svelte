<script lang="ts">
  // The gateway at a glance (docs/gui/design.md, *Nodes*): its retained status and stats, a
  // reboot, and the log of what the service saw happen to it.
  import { onDestroy } from "svelte";
  import { api, on } from "../../lib/api";
  import Icon from "../../lib/components/Icon.svelte";
  import { explain, shortAddr, uptime } from "../../lib/format";
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";

  const LOG_KEPT = 200;

  let confirming = $state(false);
  let rebooting = $state(false);
  let message = $state<{ error: boolean; text: string } | null>(null);
  let log = $state<string[] | null>(null);
  let unlisten: (() => void) | null = null;

  const brokerAddr = $derived(live.broker.state === "listening" ? live.broker.addr : null);
  const port = $derived(
    live.status?.serial_port ?? ("port" in live.gateway && live.gateway.port ? live.gateway.port : null),
  );

  async function reboot() {
    rebooting = true;
    try {
      await api.rebootGateway();
      message = { error: false, text: t().gateway.rebooted };
    } catch (e) {
      message = { error: true, text: explain(t(), e) };
    } finally {
      rebooting = false;
      confirming = false;
    }
  }

  async function toggleLog() {
    if (log) {
      log = null;
      unlisten?.();
      unlisten = null;
      return;
    }
    // Subscribe first, so nothing between the fetch and the subscription is lost twice or missed.
    const early: string[] = [];
    let loaded = false;
    unlisten = await on("gateway-log", (line) => {
      if (loaded && log) log = [...log, line].slice(-LOG_KEPT);
      else early.push(line);
    });
    const lines = await api.gatewayLog(LOG_KEPT);
    log = [...lines, ...early.filter((l) => !lines.includes(l))].slice(-LOG_KEPT);
    loaded = true;
  }

  onDestroy(() => unlisten?.());
</script>

<section class="card gateway" aria-labelledby="gateway-title">
  <header>
    <h2 id="gateway-title">{t().gateway.title}</h2>
    <div class="actions">
      <button class="btn ghost" type="button" onclick={toggleLog}>
        <Icon name="log" size={14} />
        {log ? t().gateway.hideLog : t().gateway.log}
      </button>
      {#if confirming}
        <button class="btn danger" type="button" disabled={rebooting} onclick={reboot}>{t().common.yes}</button>
        <button class="btn ghost" type="button" onclick={() => (confirming = false)}>{t().common.no}</button>
      {:else}
        <button class="btn" type="button" disabled={!live.online} onclick={() => ((confirming = true), (message = null))}>
          <Icon name="refresh" size={14} />
          {t().gateway.reboot}
        </button>
      {/if}
    </div>
  </header>
  {#if confirming}<p class="note">{t().gateway.rebootConfirm}</p>{/if}
  {#if message}<p class={["note", { error: message.error }]} role="status">{message.text}</p>{/if}

  <dl>
    {#if live.status}
      <div><dt>{t().gateway.address}</dt><dd class="mono">{shortAddr(live.status.gateway)}</dd></div>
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
    <pre class="log mono">{log.length ? log.join("\n") : t().gateway.logEmpty}</pre>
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
    gap: 10px;
  }
  h2 {
    font-size: 15px;
  }
  .actions {
    display: flex;
    gap: 6px;
  }
  .note {
    margin: 0;
    color: var(--text-2);
  }
  .note.error {
    color: var(--critical);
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
    -webkit-user-select: text;
    user-select: text;
  }
  .btn.danger {
    background: var(--critical);
    border-color: var(--critical);
    color: #fff;
  }
  .log {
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
