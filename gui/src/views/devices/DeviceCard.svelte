<script lang="ts">
  // One board on USB (docs/gui/design.md, *Devices*): what it is, where it stands in a sentence, and the one
  // thing that helps it on; the rest is behind the three dots.
  import { onDestroy, tick } from "svelte";
  import { boards } from "../../lib/boards.svelte";
  import { consoleStore } from "../../lib/console.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import Menu, { type MenuItem } from "../../lib/components/Menu.svelte";
  import UseAsGateway from "../../lib/components/UseAsGateway.svelte";
  import { actions, firmwareOf, pairing, standing, type Standing } from "../../lib/devices";
  import { explain, shortAddr } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import type { Device } from "../../lib/types";
  import BoardArt from "./BoardArt.svelte";
  import CablePair from "./CablePair.svelte";
  import FirmwarePicker from "./FirmwarePicker.svelte";
  import FlashJob from "./FlashJob.svelte";

  let { device }: { device: Device } = $props();

  let panel = $state<"flash" | "pair" | null>(null);
  // A page that led here said what to open.
  $effect(() => {
    if (nav.board?.port !== device.port) return;
    panel = nav.board.panel;
    nav.board = null;
  });
  let working = $state(false);
  let restarted = $state(false);
  let error = $state.raw<unknown>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  onDestroy(() => clearTimeout(timer));

  const info = $derived(boards.info[device.port] ?? null);
  const described = $derived(info?.described ?? null);
  const tower = $derived(described?.state === "tower" ? described : null);
  const plugged = $derived(boards.isPlugged(device));
  /** What is under way, or ended and was not closed yet: it outlives this page. */
  const job = $derived(boards.jobs[device.port] ?? null);
  const open = $derived(job?.kind ?? panel);
  const can = $derived(actions(device, described));
  const paired = $derived(
    tower?.role === "node" ? pairing(tower, live.online ? (live.status?.addr ?? null) : null, live.nodes) : null,
  );
  const version = $derived(firmwareOf(live.app?.version ?? ""));
  const onGateway = $derived(device.gateway ? (live.status?.firmware_version ?? null) : null);
  const stands = $derived(
    standing(device, described, paired, { mode: live.settings?.gateway.mode ?? "local", version, gateway: onGateway }),
  );

  const sentence = $derived.by(() => {
    const d = described;
    const firmware = tower?.firmware ?? "";
    return fill(t().devices.standing[stands.key], {
      what: d?.state === "mismatch" ? d.what : (t().devices.images[firmware]?.name ?? firmware),
      reason: d?.state === "refused" ? d.reason : "",
      name: paired && "name" in paired ? paired.name : "",
      gateway: paired && "gateway" in paired ? shortAddr(paired.gateway) : "",
      version: tower?.version ?? onGateway ?? "",
      newer: version,
    });
  });
  /** The facts under the sentence, for who needs them. */
  const facts = $derived(
    [
      device.gateway && live.status ? `${live.status.firmware} ${live.status.firmware_version}` : null,
      tower ? `${tower.firmware} ${tower.version}` : null,
      tower ? shortAddr(tower.addr) : null,
      device.port,
      device.usb_serial,
    ].filter((f) => f !== null),
  );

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
      nav.open("console");
    });

  const show = (what: "flash" | "pair") => () => (panel = what);

  const menu = $derived.by(() => {
    const m = t().devices;
    const items: (MenuItem | false)[] = [
      can.console && { label: m.console, icon: "terminal", action: "console", disabled: job?.state === "running", onclick: openConsole },
      can.reset && { label: m.reset, icon: "reset", action: "reset", disabled: open !== null, onclick: reset },
      can.pair && stands.next !== "pair" && { label: m.pairAgain, icon: "link", action: "pair", disabled: open !== null, onclick: show("pair") },
      can.flash &&
        stands.next !== "firmware" &&
        stands.next !== "update" && { label: m.otherFirmware, icon: "download", action: "flash", disabled: open !== null, onclick: show("flash") },
    ];
    return items.filter((i) => i !== false);
  });

  function next(what: NonNullable<Standing["next"]>) {
    if (what === "firmware" || what === "update") panel = "flash";
    else if (what === "pair") panel = "pair";
    else if (what === "open_gateway") nav.openNode("gateway");
    else if (what === "open_node") {
      const node = live.nodes.find((n) => n.addr_num === Number(tower?.addr));
      if (node) nav.openNode(node.addr_num);
    }
  }

  function done() {
    boards.dismiss(device.port);
    panel = null;
  }

  /** What opens in the card comes into view. */
  function intoView(el: HTMLElement) {
    void tick().then(() => el.scrollIntoView({ block: "nearest", behavior: "smooth" }));
  }
</script>

<section class="card board" data-port={device.port} data-standing={stands.key} aria-label="{t().devices.boards[device.board]} {device.port}">
  <div class="head">
    <BoardArt board={device.board} live={plugged && stands.tone === "good"} />
    <div class="what">
      <h2>{t().devices.boards[device.board]}</h2>
      <p class="sentence" role="status">
        {#if job?.kind === "flash" && job.state === "running"}
          <!-- What it was is no more, and what it will be stands below. -->
        {:else if !plugged}
          <span class="dot warn"></span>{t().devices.unplugged}
        {:else if info?.error && !described}
          <span class="dot warn"></span>{explain(t(), info.error)}
        {:else if stands.key === "checking"}
          <Icon name="loader" size={14} /><span class="muted">{sentence}</span>
        {:else}
          <span class={["dot", { on: stands.tone === "good", warn: stands.tone === "warn" }]}></span>
          <span>{sentence}</span>
          {#if info?.checking}<Icon name="loader" size={13} />{/if}
        {/if}
        {#if restarted}<span class="muted">{t().devices.resetDone}</span>{/if}
      </p>
      <p class="muted facts">{#each facts as f, i (f)}{#if i}{" · "}{/if}<span class="mono">{f}</span>{/each}</p>
    </div>
    {#if plugged}
      <div class="actions">
        {#if open === null && stands.next === "use_as_gateway" && device.usb_serial}
          <UseAsGateway port={device.port} usbSerial={device.usb_serial} />
        {:else if open === null && stands.next && stands.next !== "use_as_gateway"}
          {const what = $derived(stands.next)}
          <button
            class={["btn", { primary: what === "firmware" || what === "pair" || what === "update" }]}
            type="button"
            data-action={what === "firmware" || what === "update" ? "flash" : what}
            disabled={working || (what === "pair" && !live.online)}
            title={what === "pair" && !live.online ? t().devices.pairOffline : undefined}
            onclick={() => next(what)}
          >
            {what === "firmware" && device.board === "radio_dongle" ? t().devices.installGateway : t().devices.next[what]}
          </button>
        {/if}
        {#if menu.length}<Menu items={menu} />{/if}
      </div>
    {/if}
  </div>
  {#if error !== null}<Failure {error} />{/if}

  {#if open !== null}
    <div class="panel" {@attach intoView}>
      {#if job?.kind === "flash"}
        <FlashJob
          {job}
          kept={device.gateway ? t().devices.doneGateway : paired?.kind === "here" ? t().devices.doneStillPaired : null}
          onpair={can.pair && live.online
            ? () => {
                boards.dismiss(device.port);
                panel = "pair";
              }
            : undefined}
          onclose={done}
          onretry={() => {
            boards.dismiss(device.port);
            panel = "flash";
          }}
        />
      {:else if open === "pair"}
        <CablePair {device} job={job?.kind === "pair" ? job : null} onclose={done} />
      {:else if plugged}
        <FirmwarePicker {device} {described} onclose={done} />
      {/if}
    </div>
  {/if}
</section>

<style>
  .board {
    display: flex;
    flex-direction: column;
    gap: 14px;
    padding: 16px 18px;
  }
  .head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 12px 18px;
  }
  .what {
    flex: 1 1 300px;
    min-width: 0;
  }
  h2 {
    font-size: 15.5px;
  }
  p {
    margin: 0;
  }
  .sentence {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-top: 2px;
  }
  .facts {
    margin-top: 4px;
    font-size: 12px;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  .facts .mono {
    display: inline-block;
    font-size: 11.5px;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-left: auto;
  }
  .panel {
    padding-top: 14px;
    border-top: 1px solid var(--border);
  }
</style>
