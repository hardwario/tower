<script lang="ts">
  // The gateway (docs/gui/design.md, *The gateway's page*): what it is, how it runs, a restart, and the log
  // of what the service saw happen to it.
  import { api, follow } from "../../lib/api";
  import { gatewayBand } from "../../lib/band.svelte";
  import ActionRow from "../../lib/components/ActionRow.svelte";
  import CopyButton from "../../lib/components/CopyButton.svelte";
  import Details from "../../lib/components/Details.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import NodeIcon from "../../lib/components/NodeIcon.svelte";
  import StatusPill from "../../lib/components/StatusPill.svelte";
  import { shortAddr, uptime } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import { enumName, number, propName } from "../../lib/props";
  import { NOISE, noiseOf } from "../../lib/radio";
  import GatewayBanners from "./GatewayBanners.svelte";
  import HistoryCard from "./HistoryCard.svelte";
  import Reach from "./Reach.svelte";

  const LOG_KEPT = 200;
  /** A gateway that logs a lot is read this often. */
  const LOG_EVERY_MS = 250;

  let error = $state.raw<unknown>(null);
  let log = $state.raw<string[] | null>(null);

  const port = $derived(
    live.status?.serial_port ?? ("port" in live.gateway && live.gateway.port ? live.gateway.port : null),
  );

  const bandName = (band: string) => enumName(t(), "band", band);

  $effect(() => {
    if (live.online) void gatewayBand.read();
  });

  // The lines have no numbers, so what is new is read with what was there: both are in this process.
  $effect(() => {
    let waits: ReturnType<typeof setTimeout> | undefined;
    const read = async () => {
      waits = undefined;
      try {
        log = await api.gatewayLog(LOG_KEPT);
      } catch (e) {
        error = e;
      }
    };
    const { ready, stop } = follow("gateway-log", () => (waits ??= setTimeout(read, LOG_EVERY_MS)));
    void ready.then(read);
    return () => {
      clearTimeout(waits);
      stop();
    };
  });

  /** The newest line stays in view, unless the user scrolled up to read. */
  function newestInView(el: HTMLPreElement) {
    const atEnd = el.scrollHeight - el.scrollTop - el.clientHeight < 40;
    el.textContent = log?.length ? log.join("\n") : t().gateway.logEmpty;
    if (atEnd || !el.dataset.read) el.scrollTop = el.scrollHeight;
    el.dataset.read = "1";
  }
</script>

<header>
  <button class="btn ghost back" type="button" data-action="back" onclick={() => nav.open("nodes")}>
    <Icon name="arrow-left" size={15} />{t().nodes.title}
  </button>
  <div class="head">
    <NodeIcon kind="gateway" size={52} />
    <div>
      <h1>{t().gateway.title}</h1>
      <StatusPill />
    </div>
  </div>
</header>

<GatewayBanners />

<Details
  items={[
    { label: t().gateway.address, value: live.status && shortAddr(live.status.addr), mono: true },
    { label: t().gateway.firmware, value: live.status && `${live.status.firmware} ${live.status.firmware_version}` },
    { label: t().gateway.port, value: port, mono: true },
    { label: t().gateway.band, value: gatewayBand.now && bandName(gatewayBand.now) },
    { label: t().gateway.uptime, value: live.stats && uptime(live.stats.uptime) },
    { label: t().gateway.uplinks, value: live.stats && number(live.stats.uplinks) },
    { label: t().gateway.queued, value: live.stats && number(live.stats.queued) },
    { label: t().gateway.rssi, value: live.stats?.rssi == null ? null : `${live.stats.rssi} dBm` },
    { label: t().gateway.broker, value: live.broker.state === "listening" ? live.broker.addr : null, mono: true },
  ]}
/>

{#if live.nodes.length}<Reach />{/if}
{#if live.status}<HistoryCard node={noiseOf(live.status.addr)} prop={NOISE} name={propName(t(), NOISE.name)} />{/if}

<div class="card rows">
  <ActionRow
    title={t().gateway.reboot}
    body={t().gateway.rebootBody}
    button={t().devices.reset}
    icon="reset"
    action="reboot"
    confirm={t().gateway.rebootConfirm}
    done={t().gateway.rebooted}
    disabled={!live.online}
    run={() => api.rebootGateway()}
  />
  {#if live.gateway.state !== "off"}
    <ActionRow
      title={t().gateway.changeBand}
      body={t().gateway.changeBandBody}
      button={bandName(gatewayBand.other)}
      icon="radio"
      action="band"
      confirm={fill(t().gateway.changeBandConfirm, { band: bandName(gatewayBand.other) })}
      done={t().gateway.bandChanged}
      disabled={!live.online || gatewayBand.now === null}
      run={() => gatewayBand.change(gatewayBand.other)}
    />
    <ActionRow
      title={t().gateway.another}
      body={t().gateway.anotherBody}
      button={t().gateway.openDevices}
      icon="usb"
      action="devices"
      run={async () => nav.open("devices")}
    />
  {/if}
</div>

<section>
  <h2>{t().gateway.log}</h2>
  <div class="card log">
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a list that scrolls is read with the arrow keys) -->
    <pre class="mono" aria-label={t().gateway.log} tabindex="0" {@attach newestInView}></pre>
    <CopyButton text={(log ?? []).join("\n")} label={t().gateway.log} />
  </div>
  {#if error !== null}<Failure {error} />{/if}
</section>

<style>
  header {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .back {
    align-self: flex-start;
    margin-left: -12px;
    color: var(--text-2);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 16px;
  }
  h1 {
    font-size: 22px;
    letter-spacing: -0.01em;
  }
  section {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  h2 {
    padding: 0 4px;
    font-size: 13px;
    color: var(--text-2);
  }
  .rows > :global(* + *) {
    border-top: 1px solid var(--border);
  }
  .log {
    position: relative;
  }
  .log :global(.btn) {
    position: absolute;
    top: 8px;
    right: 14px;
    background: var(--surface);
  }
  pre {
    max-height: 300px;
    overflow: auto;
    margin: 0;
    padding: 12px 16px;
    white-space: pre-wrap;
    -webkit-user-select: text;
    user-select: text;
  }
</style>
