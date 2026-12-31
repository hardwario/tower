<script lang="ts" module>
  import type { LastAnswer } from "../../lib/devices";

  /** What the page knows of a board: its answer to `Describe`, or why there is none. */
  export type BoardInfo = LastAnswer;
</script>

<script lang="ts">
  // One board on USB: what it is, what it runs, and its actions (flash, pair by cable, reset, run the
  // gateway on it).
  import { api } from "../../lib/api";
  import Icon from "../../lib/components/Icon.svelte";
  import UseAsGateway from "../../lib/components/UseAsGateway.svelte";
  import { actions, pairing, pairingBroken } from "../../lib/devices";
  import { explain, shortAddr } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import type { Described, Device } from "../../lib/types";
  import CablePair from "./CablePair.svelte";
  import FlashWizard from "./FlashWizard.svelte";

  let {
    device,
    info,
    onbusy,
    onchanged,
  }: {
    device: Device;
    info: BoardInfo | null;
    onbusy: (busy: boolean) => void;
    onchanged: (afterMs: number) => void;
  } = $props();

  let panel = $state<"flash" | "pair" | null>(null);
  let resetting = $state(false);
  let note = $state<string | null>(null);

  const described = $derived(info?.described ?? null);
  const can = $derived(actions(device, described, live.settings?.gateway.mode ?? "local"));

  /** The status line: what the board runs, and a second part (amber when `warn`). */
  function status(d: Described): { text: string; sub: string | null; warn: boolean } {
    const m = t().devices;
    switch (d.state) {
      case "tower": {
        const vars = { firmware: d.firmware, version: d.version, addr: shortAddr(d.addr) };
        if (d.role === "gateway") return { text: fill(m.runsGateway, vars), sub: null, warn: false };
        if (d.role === "other") return { text: fill(m.runsOther, vars), sub: null, warn: false };
        // Both records: the board's (from Describe) and the registry of the gateway online now.
        const gateway = live.online ? (live.status?.gateway ?? null) : null;
        const p = pairing(d, gateway, live.nodes);
        const sub =
          p.kind === "here"
            ? fill(m.pairedHere, { name: p.name })
            : p.kind === "orphan"
              ? m.pairedOrphan
              : p.kind === "lost_key"
                ? fill(m.pairedLostKey, { name: p.name })
                : p.kind === "elsewhere"
                  ? fill(m.pairedElsewhere, { addr: shortAddr(p.gateway) })
                  : p.kind === "credentials"
                    ? fill(m.pairedCredentials, { addr: shortAddr(p.gateway) })
                    : m.notPaired;
        return { text: fill(m.runsNode, vars), sub, warn: pairingBroken(p) };
      }
      case "mismatch":
        return { text: m.mismatch, sub: d.what, warn: false };
      case "silent":
        return { text: m.silent, sub: m.silentHint, warn: false };
      case "refused":
        return { text: m.refused, sub: null, warn: false };
    }
  }

  async function reset() {
    resetting = true;
    note = null;
    onbusy(true);
    try {
      await api.resetDevice(device.port);
      note = t().devices.resetDone;
      onchanged(1500);
    } catch (e) {
      note = explain(t(), e);
    } finally {
      resetting = false;
      onbusy(false);
    }
  }
</script>

<section class="card board" data-port={device.port}>
  <div class="head">
    <span class="icon"><Icon name="usb" size={18} /></span>
    <div class="what">
      <h2>{t().devices.boards[device.board]}</h2>
      <div class="muted small">
        <span class="mono">{device.port}</span>{#if device.usb_serial}<span>{` · ${device.usb_serial}`}</span>{/if}
      </div>
    </div>
    <div class="actions">
      {#if can.flash}
        <button class="btn" type="button" data-action="flash" disabled={panel === "flash"} onclick={() => (panel = "flash")}>
          <Icon name="download" size={14} />{t().devices.flash}
        </button>
      {/if}
      {#if can.pair}
        <button class="btn" type="button" data-action="pair" disabled={panel === "pair"} onclick={() => (panel = "pair")}>
          <Icon name="link" size={14} />{t().devices.pair}
        </button>
      {/if}
      {#if can.reset}
        <button class="btn ghost" type="button" data-action="reset" disabled={resetting || panel !== null} onclick={reset}>
          <Icon name="reset" size={14} />{t().devices.reset}
        </button>
      {/if}
    </div>
  </div>

  <div class="status">
    {#if device.gateway}
      <span class="dot on"></span>
      <span>{t().devices.inUse}</span>
      {#if live.status?.firmware}
        <span class="muted">· {live.status.firmware} {live.status.firmware_version}</span>
      {/if}
    {:else if info?.checking && !described && !info.error}
      <Icon name="loader" size={14} /><span class="muted">{t().devices.checking}</span>
    {:else if described}
      {const s = $derived(status(described))}
      <span class={["dot", described.state === "tower" && !s.warn ? "on" : "warn"]}></span>
      <span>{s.text}</span>
      {#if s.sub}<span class={s.warn ? "warn-text" : "muted"} data-pairing={s.warn ? "broken" : undefined}>· {s.sub}</span>{/if}
      {#if info?.checking}<Icon name="loader" size={13} />{/if}
    {:else if info?.error}
      <span class="dot warn"></span><span class="muted">{explain(t(), info.error)}</span>
    {/if}
    {#if note}<span class="note muted">· {note}</span>{/if}
  </div>
  {#if device.board === "core_module_r1"}
    <p class="muted small hint">{t().devices.r1Hint}</p>
  {/if}

  {#if can.gateway && device.usb_serial && panel === null}
    <UseAsGateway usbSerial={device.usb_serial} {onbusy} />
  {/if}

  {#if panel === "flash"}
    <FlashWizard
      {device}
      {described}
      {onbusy}
      onclose={() => (panel = null)}
      ondone={(node) => {
        onchanged(1500);
        panel = node && live.online ? "pair" : null;
      }}
    />
  {:else if panel === "pair"}
    <CablePair
      {device}
      onclose={() => (panel = null)}
      {onbusy}
      ondone={() => onchanged(2500)}
    />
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
    gap: 12px;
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
    flex: 1;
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
  }
  .status {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    font-size: 13.5px;
  }
  .dot {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--text-muted);
  }
  .dot.on {
    background: var(--good);
  }
  .dot.warn {
    background: var(--warning);
  }
  .warn-text {
    color: var(--warning-text);
  }
  .small {
    font-size: 12px;
  }
  .hint {
    margin: 0;
  }
</style>
