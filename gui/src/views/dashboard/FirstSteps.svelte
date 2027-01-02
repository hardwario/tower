<script lang="ts">
  // The way from an empty desk to the first node (docs/gui/design.md, *The first start*): three steps, each
  // of which sees by itself that it is done.
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import { DEFAULT_BAND, gatewayBand, inNorthAmerica } from "../../lib/band.svelte";
  import { boards } from "../../lib/boards.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import UseAsGateway from "../../lib/components/UseAsGateway.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import { notices } from "../../lib/notices.svelte";
  import { overAir } from "../../lib/pairing.svelte";
  import { installHelps } from "../../lib/status";
  import BoardMissing from "../devices/BoardMissing.svelte";

  onMount(() => boards.watch());

  const dongle = $derived(boards.list.find((d) => d.board === "radio_dongle"));
  const spare = $derived(live.gateway.state === "asking" ? live.gateway.dongles : []);
  const gateway = $derived(live.online);
  /** On its way: nothing to do but wait for a moment. */
  const coming = $derived(["starting", "running", "flashing"].includes(live.gateway.state));
  const toInstall = $derived(installHelps(live.gateway));
  /** A Core Module on USB that runs the firmware of a node. */
  const node = $derived(
    boards.list.find((d) => {
      const said = boards.info[d.port]?.described;
      return said?.state === "tower" && said.role === "node";
    }),
  );
  const core = $derived(boards.list.find((d) => d.board !== "radio_dongle"));
  const ready = $derived(node !== undefined || live.nodes.length > 0);

  const at = $derived(!gateway ? 0 : !ready ? 1 : 2);

  function pairOverAir() {
    nav.open("nodes");
    void overAir.start();
  }

  /** Radios use another band here than the boards come set for. */
  const otherBand = $derived(inNorthAmerica() && gatewayBand.now === DEFAULT_BAND);
  $effect(() => {
    if (gateway) void gatewayBand.read();
  });
</script>

<section class="card first" aria-labelledby="first-title">
  <header>
    <h2 id="first-title">{t().first.title}</h2>
    <p class="muted">{t().first.intro}</p>
  </header>
  <ol>
    <li class={{ done: gateway, now: at === 0 }}>
      <span class="mark">{#if gateway}<Icon name="check" size={15} />{:else}1{/if}</span>
      <div class="text">
        <h3>{t().first.gateway}</h3>
        <p class="muted">
          {#if gateway}{t().first.gatewayDone}
          {:else if coming}{t().first.gatewayComes}
          {:else if spare.length || toInstall}{t().first.gatewayFound}
          {:else if dongle}{t().first.gatewayHeld}
          {:else}{t().first.gatewayBody}{/if}
        </p>
        {#if gateway && otherBand}
          <p>{t().first.band}</p>
          <button class="btn" type="button" data-action="first-band" onclick={() => nav.openNode("gateway")}>{t().gateway.changeBand}</button>
        {/if}
        {#if at === 0 && spare.length}
          {#each spare as d (d.port)}<UseAsGateway port={d.port} usbSerial={d.usb_serial} primary={spare.length === 1} />{/each}
        {:else if at === 0 && toInstall}
          <button class="btn primary" type="button" data-action="first-gateway" onclick={() => nav.openBoard(toInstall, "flash")}>{t().first.installGateway}</button>
        {:else if at === 0 && !dongle && !coming}
          <div class="help"><BoardMissing /></div>
        {/if}
      </div>
    </li>
    <li class={{ done: ready, now: at === 1 }}>
      <span class="mark">{#if ready}<Icon name="check" size={15} />{:else}2{/if}</span>
      <div class="text">
        <h3>{t().first.firmware}</h3>
        <p class="muted">{ready ? t().first.firmwareDone : core ? t().first.firmwareFound : t().first.firmwareBody}</p>
        {#if at === 1 && core}
          <button class="btn primary" type="button" data-action="first-firmware" onclick={() => nav.openBoard(core.port, "flash")}>{t().first.chooseFirmware}</button>
        {:else if at === 1}
          <div class="help"><BoardMissing /></div>
        {/if}
      </div>
    </li>
    <li class={{ now: at === 2 }}>
      <span class="mark">3</span>
      <div class="text">
        <h3>{t().first.pair}</h3>
        <p class="muted">{t().first.pairBody}</p>
        {#if at === 2}
          <div class="ways">
            {#if node}
              <button class="btn primary" type="button" data-action="first-cable" onclick={() => nav.openBoard(node.port, "pair")}>{t().first.byCable}</button>
            {/if}
            <button class={["btn", { primary: !node }]} type="button" data-action="first-air" onclick={pairOverAir}>{t().first.overAir}</button>
          </div>
        {/if}
      </div>
    </li>
  </ol>
  {#if boards.loaded && !boards.list.length && !live.app?.simulated}
    <footer>
      <p class="muted">{t().first.demo}</p>
      <button class="btn" type="button" data-action="demo" onclick={() => api.simulate(true).catch(notices.failed)}>{t().first.demoStart}</button>
    </footer>
  {/if}
</section>

<style>
  .first {
    display: flex;
    flex-direction: column;
    gap: 18px;
    padding: 22px 24px 26px;
  }
  h2 {
    font-size: 18px;
    letter-spacing: -0.01em;
  }
  h3 {
    font-size: 14.5px;
  }
  p {
    margin: 2px 0 0;
    max-width: 64ch;
  }
  ol {
    display: flex;
    flex-direction: column;
    gap: 0;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    position: relative;
    display: flex;
    gap: 14px;
    padding-bottom: 22px;
  }
  li:last-child {
    padding-bottom: 0;
  }
  /* The way from one step to the next. */
  li:not(:last-child)::before {
    content: "";
    position: absolute;
    top: 30px;
    bottom: 2px;
    left: 13px;
    width: 2px;
    background: var(--border);
  }
  footer {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 10px 20px;
    padding-top: 16px;
    border-top: 1px solid var(--border);
  }
  .mark {
    display: grid;
    flex: none;
    place-items: center;
    width: 28px;
    height: 28px;
    border-radius: 50%;
    background: var(--hover);
    color: var(--text-2);
    font-weight: 600;
    font-size: 13px;
  }
  .now .mark {
    background: var(--accent-fill);
    color: #fff;
  }
  .done .mark {
    background: color-mix(in srgb, var(--good) 16%, transparent);
    color: var(--good-text);
  }
  .text {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 2px;
    padding-top: 3px;
  }
  .text :global(.btn),
  .text :global(.use),
  .ways {
    margin-top: 8px;
  }
  .help {
    margin-top: 6px;
  }
  .ways :global(.btn) {
    margin: 0;
  }
  .ways {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
</style>
