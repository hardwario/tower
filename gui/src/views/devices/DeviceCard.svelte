<script lang="ts">
  // One board on USB: what it is, what it runs, and its actions (flash, pair by cable, restart, its
  // console, run the gateway on it).
  import { onDestroy } from "svelte";
  import { boards } from "../../lib/boards.svelte";
  import { consoleStore } from "../../lib/console.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import UseAsGateway from "../../lib/components/UseAsGateway.svelte";
  import { actions, pairing, pairingBroken } from "../../lib/devices";
  import { explain, shortAddr } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import type { Described, Device } from "../../lib/types";
  import CablePair from "./CablePair.svelte";
  import FlashJob from "./FlashJob.svelte";
  import FlashWizard from "./FlashWizard.svelte";

  let { device }: { device: Device } = $props();

  let panel = $state<"flash" | "pair" | null>(null);
  let working = $state(false);
  let restarted = $state(false);
  let error = $state.raw<unknown>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  onDestroy(() => clearTimeout(timer));

  const info = $derived(boards.info[device.port] ?? null);
  const described = $derived(info?.described ?? null);
  const plugged = $derived(boards.isPlugged(device));
  /** What is under way, or ended and was not closed yet: it outlives this page. */
  const job = $derived(boards.jobs[device.port] ?? null);
  const open = $derived(job?.kind ?? panel);
  const can = $derived(actions(device, described, live.settings?.gateway.mode ?? "local"));
  const paired = $derived(
    described?.state === "tower" && described.role === "node"
      ? pairing(described, live.online ? (live.status?.addr ?? null) : null, live.nodes)
      : null,
  );

  /** The status line: what the board runs, and a second part (amber when `warn`). */
  function status(d: Described): { text: string; sub: string | null; warn: boolean } {
    const m = t().devices;
    switch (d.state) {
      case "tower": {
        const vars = { firmware: d.firmware, version: d.version, addr: shortAddr(d.addr) };
        if (!paired) return { text: fill(m.runsGateway, vars), sub: null, warn: false };
        const sub =
          paired.kind === "here"
            ? fill(m.pairedHere, { name: paired.name })
            : paired.kind === "orphan"
              ? m.pairedOrphan
              : paired.kind === "lost_key"
                ? fill(m.pairedLostKey, { name: paired.name })
                : paired.kind === "elsewhere"
                  ? fill(m.pairedElsewhere, { addr: shortAddr(paired.gateway) })
                  : paired.kind === "credentials"
                    ? fill(m.pairedCredentials, { addr: shortAddr(paired.gateway) })
                    : m.notPaired;
        return { text: fill(m.runsNode, vars), sub, warn: pairingBroken(paired) };
      }
      case "mismatch":
        return { text: m.mismatch, sub: d.what, warn: false };
      case "silent":
        return { text: m.silent, sub: m.silentHint, warn: false };
      case "refused":
        return { text: m.refused, sub: d.reason, warn: false };
    }
  }

  async function act(action: () => Promise<void>) {
    working = true;
    error = null;
    restarted = false;
    try {
      await action();
    } catch (e) {
      error = e;
    } finally {
      working = false;
    }
  }

  const reset = () =>
    act(async () => {
      await boards.reset(device.port);
      restarted = true;
      clearTimeout(timer);
      timer = setTimeout(() => (restarted = false), 4000);
    });

  const openConsole = () =>
    act(async () => {
      if (consoleStore.state?.port !== device.port) await consoleStore.open(device.port);
      nav.tab = "console";
    });
</script>

<section class="card board" data-port={device.port} aria-label="{t().devices.boards[device.board]} {device.port}">
  <div class="head">
    <span class="icon"><Icon name="usb" size={18} /></span>
    <div class="what">
      <h2>{t().devices.boards[device.board]}</h2>
      <div class="muted small">
        <span class="mono">{device.port}</span>{#if device.usb_serial}<span>{` · ${device.usb_serial}`}</span>{/if}
      </div>
    </div>
    {#if plugged}
      <div class="actions">
        <button class="btn ghost" type="button" data-action="console" disabled={working || job?.state === "running"} onclick={openConsole}>
          <Icon name="terminal" size={14} />{t().devices.console}
        </button>
        {#if can.reset}
          <button class="btn ghost" type="button" data-action="reset" disabled={working || open !== null} onclick={reset}>
            <Icon name="reset" size={14} />{t().devices.reset}
          </button>
        {/if}
        {#if can.pair}
          <button class="btn" type="button" data-action="pair" disabled={open !== null} onclick={() => (panel = "pair")}>
            <Icon name="link" size={14} />{t().devices.pair}
          </button>
        {/if}
        {#if can.flash}
          <button class="btn" type="button" data-action="flash" disabled={open !== null} onclick={() => (panel = "flash")}>
            <Icon name="download" size={14} />{t().devices.flash}
          </button>
        {/if}
      </div>
    {/if}
  </div>

  <div class="status" role="status">
    {#if !plugged}
      <span class="dot warn"></span><span>{t().devices.unplugged}</span>
    {:else if device.gateway}
      <span class="dot on"></span>
      <span>{t().devices.inUse}</span>
      {#if live.status?.firmware}
        <span class="muted">· {live.status.firmware} {live.status.firmware_version}</span>
      {/if}
    {:else if described}
      {const s = $derived(status(described))}
      <span class={["dot", described.state === "tower" && !s.warn ? "on" : "warn"]}></span>
      <span>{s.text}</span>
      {#if s.sub}<span class={s.warn ? "warn-text" : "muted"} data-pairing={s.warn ? "broken" : undefined}>· {s.sub}</span>{/if}
      {#if info?.checking}<Icon name="loader" size={13} />{/if}
    {:else if info?.checking && !info.error}
      <Icon name="loader" size={14} /><span class="muted">{t().devices.checking}</span>
    {:else if info?.error}
      <span class="dot warn"></span><span class="muted">{explain(t(), info.error)}</span>
    {/if}
    {#if restarted}<span class="muted">· {t().devices.resetDone}</span>{/if}
  </div>
  {#if error !== null}<Failure {error} />{/if}
  {#if device.board === "core_module_r1"}
    <p class="muted small hint">{t().devices.r1Hint}</p>
  {/if}

  {#if plugged && can.gateway && device.usb_serial && open === null}
    <UseAsGateway port={device.port} usbSerial={device.usb_serial} />
  {/if}

  {#if job?.kind === "flash"}
    <FlashJob
      {job}
      paired={paired?.kind === "here"}
      onpair={can.pair && live.online
        ? () => {
            boards.dismiss(device.port);
            panel = "pair";
          }
        : undefined}
      onclose={() => {
        boards.dismiss(device.port);
        panel = null;
      }}
      onretry={() => {
        boards.dismiss(device.port);
        panel = "flash";
      }}
    />
  {:else if open === "pair"}
    <CablePair
      {device}
      job={job?.kind === "pair" ? job : null}
      onclose={() => {
        boards.dismiss(device.port);
        panel = null;
      }}
    />
  {:else if panel === "flash"}
    <FlashWizard {device} {described} onclose={() => (panel = null)} />
  {/if}
</section>

<style>
  .board {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 16px;
  }
  .head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px 12px;
  }
  .icon {
    display: grid;
    place-items: center;
    width: 34px;
    height: 34px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    box-shadow: inset 0 0 0 1px var(--border);
    color: var(--text-2);
  }
  .what {
    flex: 1 1 180px;
    min-width: 0;
  }
  .what h2 {
    font-size: 15px;
  }
  .what .small {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    -webkit-user-select: text;
    user-select: text;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 6px;
    margin-left: auto;
  }
  .status {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    min-height: 20px;
    font-size: 13.5px;
  }
  .hint {
    margin: 0;
  }
</style>
