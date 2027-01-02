<script lang="ts">
  // The Console page (docs/gui/design.md, *Console*): what one board on USB logs, and its shell, as
  // `tower console` shows them in a terminal. The console stays open while other pages are shown, and over
  // a flash; the gateway's dongle has one too, while the gateway runs.
  import { onMount } from "svelte";
  import Demo from "../lib/components/Demo.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import PageHead from "../lib/components/PageHead.svelte";
  import { boards } from "../lib/boards.svelte";
  import { consoleStore } from "../lib/console.svelte";
  import { explain } from "../lib/format";
  import { fill, plural, t } from "../lib/i18n/index.svelte";
  import { nodeName } from "../lib/props";
  import { live } from "../lib/live.svelte";
  import type { ConsoleLink, Device } from "../lib/types";
  import LogPane from "./console/LogPane.svelte";
  import ShellPane from "./console/ShellPane.svelte";

  let error = $state<string | null>(null);
  let working = $state(false);

  onMount(() => boards.watch());

  const console = $derived(consoleStore.state);
  const up = $derived(console?.link.state === "cable" || console?.link.state === "gateway");

  const product = (firmware: string) => t().devices.images[firmware]?.name ?? firmware;

  /** What a board is to the user, as far as it is known: the gateway, one of the nodes, or what it runs. */
  function role(device: Device): string | null {
    if (device.gateway) return t().console.gateway;
    const described = boards.info[device.port]?.described;
    const tower = described?.state === "tower" ? described : null;
    const node = tower && live.nodes.find((n) => n.addr_num === Number(tower.addr));
    if (node) return nodeName(t(), node);
    const firmware = (console?.port === device.port && console.firmware?.name) || tower?.firmware;
    return firmware ? product(firmware) : null;
  }

  function name(device: Device): string {
    return [t().devices.boards[device.board], role(device)].filter(Boolean).join(", ");
  }

  /** The line under the title: how the console reaches the board. */
  function link(l: ConsoleLink): { text: string; tone: "on" | "warn" | "" } {
    const m = t().console;
    switch (l.state) {
      case "opening":
        return { text: m.opening, tone: "" };
      case "cable":
        return { text: m.connected, tone: "on" };
      case "gateway":
        return { text: m.throughGateway, tone: "on" };
      case "aside":
        return { text: fill(m.aside[l.action], { image: l.image ? product(l.image) : "" }), tone: "" };
      case "unplugged":
        return { text: m.unplugged, tone: "warn" };
      case "busy":
        return { text: m.busy, tone: "warn" };
      case "failed":
        return { text: l.error, tone: "warn" };
    }
  }

  /** Do it, and show why it failed. */
  async function act(action: () => Promise<void>) {
    working = true;
    error = null;
    try {
      await action();
    } catch (e) {
      error = explain(t(), e);
    } finally {
      working = false;
    }
  }
</script>

<div class="view full console" data-link={console?.link.state ?? "closed"}>
  <PageHead page="console">
    {#snippet sub()}
      {#if console}
        {const l = $derived(link(console.link))}
        <span><span class={["dot", l.tone]}></span> {l.text}</span>
        <span class="mono small">{console.port}</span>
        {#if console.lost}
          <span class="warn-text" title={t().console.lostFramesHint}>{plural(t().console.lostFrames, console.lost)}</span>
        {/if}
      {:else}
        {t().console.closed}
      {/if}
    {/snippet}
    {#if boards.list.length && (console || consoleStore.feed.items.length)}
      <select
        class="select"
        aria-label={t().console.board}
        disabled={working}
        value={console?.port ?? ""}
        onchange={(e) => {
          const port = e.currentTarget.value;
          if (port) void act(() => consoleStore.open(port));
        }}
      >
        {#if !boards.list.some((d) => d.port === console?.port)}
          <option value={console?.port ?? ""}>
            {console ? t().devices.boards[console.board] : t().console.choose}
          </option>
        {/if}
        {#each boards.list as device (device.port)}
          <option value={device.port}>{name(device)}</option>
        {/each}
      </select>
    {/if}
    {#if console}
      <button
        class="btn"
        type="button"
        data-action="restart"
        disabled={!up || working}
        onclick={() => act(() => consoleStore.restart())}
      >
        <Icon name="reset" size={14} />{t().console.restart}
      </button>
      <button
        class="btn"
        type="button"
        data-action="clear"
        disabled={!consoleStore.feed.items.length || working}
        onclick={() => act(() => consoleStore.clear())}
      >
        <Icon name="trash" size={14} />{t().console.clear}
      </button>
      <button
        class="btn ghost"
        type="button"
        data-action="disconnect"
        disabled={working}
        onclick={() => act(() => consoleStore.close())}
      >
        {t().console.disconnect}
      </button>
    {/if}
  </PageHead>

  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if console?.mismatch}
    <p class="error" role="alert">
      {fill(t().console.mismatch, { device: console.mismatch.device ?? t().console.thisBoard })}
    </p>
  {:else if console?.starting === "late"}
    <p class="warn-text" role="status">{t().console.late}</p>
  {/if}

  {#if console || consoleStore.feed.items.length}
    <div class="panes fills">
      <LogPane starting={console?.starting === "now"} />
      <ShellPane {up} foreign={!!console?.mismatch} />
    </div>
  {:else if live.app?.simulated}
    <Demo usb />
  {:else}
    <div class="card empty">
      <Icon name="terminal" size={28} stroke={1.5} />
      <h2>{t().console.emptyTitle}</h2>
      <p class="muted">{boards.loaded && !boards.list.length ? t().console.noBoards : t().console.emptyBody}</p>
      <div class="boards">
        {#each boards.list as device (device.port)}
          <button
            class="btn"
            type="button"
            data-open={device.port}
            disabled={working}
            onclick={() => act(() => consoleStore.open(device.port))}
          >
            <Icon name="usb" size={14} />{name(device)}<span class="muted mono small">{device.port}</span>
          </button>
        {/each}
      </div>
      {#if boards.error}<p class="error" role="alert">{explain(t(), boards.error)}</p>{/if}
    </div>
  {/if}
</div>

<style>
  .view.console {
    gap: 12px;
  }
  .select {
    max-width: 260px;
  }
  .panes {
    display: grid;
    grid-template-rows: minmax(140px, 3fr) minmax(140px, 2fr);
    gap: 12px;
  }
  .boards {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 10px;
  }
  .boards .btn {
    color: var(--text);
  }
</style>
