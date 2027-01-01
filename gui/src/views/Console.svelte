<script lang="ts">
  // The Console page (docs/gui/design.md, *Console*): what one board on USB logs, and its shell, as
  // `tower console` shows them in a terminal. The console stays open while other pages are shown, and over
  // a flash; the gateway's dongle has one too, while the gateway runs.
  import { onMount } from "svelte";
  import Icon from "../lib/components/Icon.svelte";
  import { boards } from "../lib/boards.svelte";
  import { consoleStore } from "../lib/console.svelte";
  import { explain } from "../lib/format";
  import { fill, plural, t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import type { ConsoleLink, Device } from "../lib/types";
  import LogPane from "./console/LogPane.svelte";
  import ShellPane from "./console/ShellPane.svelte";

  let error = $state<string | null>(null);
  let working = $state(false);

  onMount(() => boards.watch());

  const console = $derived(consoleStore.state);
  const up = $derived(console?.link.state === "cable" || console?.link.state === "gateway");

  /** What a board runs, as far as it is known. */
  function firmware(device: Device): string | null {
    if (console?.port === device.port && console.firmware) return console.firmware.name;
    if (device.gateway) return live.status?.firmware ?? null;
    const described = boards.info[device.port]?.described;
    return described?.state === "tower" ? described.firmware : null;
  }

  function name(device: Device): string {
    return [t().devices.boards[device.board], firmware(device)].filter(Boolean).join(", ");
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
        return { text: fill(m.aside[l.action], { image: l.image ?? "" }), tone: "" };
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

<div class="view full console">
  <div class="page-head">
    <div class="what">
      <h1>{t().console.title}</h1>
      <p class="muted summary" data-link={console?.link.state ?? "closed"}>
        {#if console}
          {const l = $derived(link(console.link))}
          <span><span class={["dot", l.tone]}></span> {l.text}</span>
          <span class="mono">· {console.port}</span>
          {#if console.lost}
            <span class="warn-text" title={t().console.lostFramesHint}>· {plural(t().console.lostFrames, console.lost)}</span>
          {/if}
        {:else}
          {t().console.closed}
        {/if}
      </p>
    </div>
    <div class="head-actions">
      {#if boards.list.length}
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
    </div>
  </div>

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
  .what {
    flex: 1 1 200px;
    min-width: 0;
  }
  .dot {
    margin-right: 2px;
    vertical-align: 1px;
  }
  .summary {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 2px 6px;
    margin: 2px 0 0;
  }
  .head-actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
  }
  .head-actions .select {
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
