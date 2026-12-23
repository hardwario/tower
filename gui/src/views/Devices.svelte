<script lang="ts">
  // The Devices page (docs/gui/design.md, *Devices*): the TOWER boards on USB, what each runs,
  // flashing from the matched firmware set, cable pairing, reset. The list is polled while the
  // page is open; a board is asked what it runs (`Describe`) when it appears, again after an
  // action changed it, and every few seconds while its answer is not TOWER firmware
  // (`describeDue`): a board that leaves its bootloader shows what it runs without a Refresh.
  import { onDestroy, onMount } from "svelte";
  import { api, errorCode } from "../lib/api";
  import Icon from "../lib/components/Icon.svelte";
  import { describeDue } from "../lib/devices";
  import { explain } from "../lib/format";
  import { t } from "../lib/i18n/index.svelte";
  import type { Device } from "../lib/types";
  import DeviceCard, { type BoardInfo } from "./devices/DeviceCard.svelte";

  const POLL_EVERY_MS = 2000;

  let devices = $state<Device[]>([]);
  /** The Radio Dongles, which a card's "Use as the gateway" chooses between. */
  const dongles = $derived(devices.filter((d) => d.board === "radio_dongle"));
  let loaded = $state(false);
  let error = $state<string | null>(null);
  let info = $state<Record<string, BoardInfo>>({});
  /** Ports an action is under way on: not described meanwhile. */
  let busy = $state<Record<string, boolean>>({});
  let timer: ReturnType<typeof setInterval> | undefined;
  let describing = false;
  let again = false;

  onMount(() => {
    void refresh();
    timer = setInterval(() => void refresh(), POLL_EVERY_MS);
  });
  onDestroy(() => clearInterval(timer));

  /** List the boards; describe the new ones (`force`: every free one). */
  async function refresh(force = false) {
    try {
      devices = await api.listDevices();
      error = null;
    } catch (e) {
      error = explain(t(), e);
    }
    loaded = true;
    const ports = new Set(devices.map((d) => d.port));
    for (const port of Object.keys(info)) if (!ports.has(port)) delete info[port];
    const now = Date.now();
    for (const d of devices) {
      const known = info[d.port];
      const blank = { usb: d.usb_serial, described: null, error: null, retry: false, at: 0 };
      if (d.gateway) info[d.port] = { ...blank, checking: false };
      else if ((force || describeDue(known, d.usb_serial, now)) && !busy[d.port]) {
        // The same board keeps its answer on screen while it is asked again; another one does not.
        const same = known?.usb === d.usb_serial;
        info[d.port] = { ...blank, described: same ? (known?.described ?? null) : null, checking: true };
      }
    }
    void describeQueued();
  }

  /** Describe the boards waiting for it, one at a time (each may take two seconds). */
  async function describeQueued() {
    if (describing) {
      again = true;
      return;
    }
    describing = true;
    try {
      do {
        again = false;
        for (const [port, entry] of Object.entries(info)) {
          if (!entry.checking || busy[port]) continue;
          try {
            const described = await api.describeDevice(port);
            if (info[port]) info[port] = { ...info[port], described, checking: false, error: null, at: Date.now() };
          } catch (e) {
            // The error replaces the earlier answer, which no longer holds. Busy (a terminal, the
            // supervisor's probe): asked again at the next poll.
            if (info[port]) {
              const retry = errorCode(e) === "busy";
              info[port] = { ...info[port], described: null, checking: false, error: e, retry, at: Date.now() };
            }
          }
        }
      } while (again);
    } finally {
      describing = false;
    }
  }

  /** A board changed (flashed, paired, reset): ask it again once it has booted. */
  function changed(port: string, afterMs: number) {
    setTimeout(() => {
      if (info[port]) info[port] = { ...info[port], checking: true, error: null };
      void describeQueued();
    }, afterMs);
  }
</script>

<div class="view">
  <div class="page-head">
    <div>
      <h1>{t().devices.title}</h1>
      <p class="muted summary">{t().devices.subtitle}</p>
    </div>
    <button class="btn" type="button" data-action="refresh" onclick={() => refresh(true)}>
      <Icon name="refresh" size={14} />{t().devices.refresh}
    </button>
  </div>

  {#if error}<p class="error" role="alert">{error}</p>{/if}

  {#if loaded && !devices.length}
    <div class="card empty">
      <Icon name="usb" size={28} stroke={1.5} />
      <h2>{t().devices.empty}</h2>
      <p class="muted">{t().devices.emptyBody}</p>
    </div>
  {:else}
    {#each devices as device (device.port)}
      <DeviceCard
        {device}
        {dongles}
        info={info[device.port] ?? null}
        onbusy={(b) => (busy[device.port] = b)}
        onchanged={(ms) => changed(device.port, ms)}
      />
    {/each}
  {/if}
</div>

<style>
  .summary {
    margin: 2px 0 0;
  }
  .error {
    margin: 0;
    color: var(--critical);
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 32px 18px;
    text-align: center;
    color: var(--text-muted);
  }
  .empty h2 {
    font-size: 15px;
    color: var(--text);
  }
  .empty p {
    margin: 0;
    max-width: 52ch;
  }
</style>
