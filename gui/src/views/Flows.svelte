<script lang="ts">
  // The Flows page (docs/gui/design.md, *Flows*): Node-RED's editor and the dashboard its flows make, in the
  // window. Node-RED is a program of its own beside the app (`tower_hub::flows`); this shows it once the user
  // turns it on. The page stays when another one is shown: the editor keeps what was not deployed.
  import Confirm from "../lib/components/Confirm.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import PageHead from "../lib/components/PageHead.svelte";
  import SegmentedControl from "../lib/components/SegmentedControl.svelte";
  import { api } from "../lib/api";
  import { flows } from "../lib/flows.svelte";
  import { explain } from "../lib/format";
  import { fill, t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import FlowPicture from "./flows/FlowPicture.svelte";
  import FlowsLog from "./flows/FlowsLog.svelte";

  let view = $state<"editor" | "dashboard">("editor");
  let log = $state(false);
  let error = $state<string | null>(null);

  const enabled = $derived(live.settings?.flows.enabled ?? false);
  const state_ = $derived(live.flows);
  const port = $derived(state_.state === "running" ? state_.port : null);

  /** The editor is on, and gets all the room there is. */
  const tool = $derived(enabled && state_.state !== "failed");

  $effect(() => {
    if (port !== null) void act(() => flows.load());
  });

  /** Do it, and show why it failed. */
  async function act(action: () => Promise<void>) {
    error = null;
    try {
      await action();
    } catch (e) {
      error = explain(t(), e);
    }
  }

</script>

<svelte:window onmessage={(e) => flows.hear(e)} />

{#snippet wait(text: string)}
  <div class="cover" role="status"><Icon name="loader" size={20} /><p class="muted">{text}</p></div>
{/snippet}

<div class={["view full flows", { tool }]} data-flows={state_.state}>
  <PageHead page="flows">
    {#if enabled}
      {#if port !== null}
        <SegmentedControl
          label={t().flows.show}
          options={[
            { value: "editor", label: t().flows.views.editor },
            { value: "dashboard", label: t().flows.views.dashboard },
          ]}
          value={view}
          onchange={(v) => (view = v)}
        />
        <button class="btn" type="button" data-action="browser" onclick={() => act(() => api.openFlows(view))}>
          <Icon name="external" size={14} />{t().flows.browser}
        </button>
      {/if}
      {#if state_.state !== "failed"}
        <button
          class="btn icon"
          type="button"
          data-action="log"
          aria-pressed={log}
          aria-label={t().flows.log}
          title={t().flows.log}
          onclick={() => (log = !log)}
        >
          <Icon name="log" size={14} />
        </button>
      {/if}
      {#if port !== null}
        <button
          class="btn icon"
          type="button"
          data-action="restart"
          aria-label={t().flows.restart}
          title={t().flows.restart}
          onclick={() => act(() => api.restartFlows())}
        >
          <Icon name="reset" size={14} />
        </button>
      {/if}
      {#if !flows.turningOff}
        <button
          class="btn icon"
          type="button"
          data-action="turn-off"
          aria-label={t().flows.turnOff}
          title={t().flows.turnOff}
          onclick={() => flows.turn(false)}
        >
          <Icon name="power" size={14} />
        </button>
      {/if}
    {/if}
  </PageHead>

  {#if flows.turningOff}
    <div class="card ask" role="alert">
      <span>{t().flows.unsaved}</span>
      <Confirm yes={t().flows.turnOffAnyway} onyes={() => flows.turn(false, true)} onno={() => (flows.turningOff = false)} />
    </div>
  {/if}
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#if flows.download}
    <div class="card ask" role={flows.download.saved ? "status" : "alert"} data-download>
      <Icon name={flows.download.saved ? "check" : "warning"} size={16} />
      <span class="path">
        {fill(flows.download.saved ? t().flows.saved : t().flows.notSaved, { path: flows.download.path })}
      </span>
      <button class="btn ghost" type="button" aria-label={t().common.close} title={t().common.close} onclick={() => (flows.download = null)}>
        <Icon name="close" size={14} />
      </button>
    </div>
  {/if}
  {#if state_.state === "running" && state_.safe}
    <div class="card ask" role="alert">
      <Icon name="warning" size={16} /><span>{t().flows.safe}</span>
      {#if !log}
        <button class="btn" type="button" onclick={() => (log = true)}>{t().flows.showLog}</button>
      {/if}
    </div>
  {/if}

  {#if !enabled}
    <div class="card empty">
      <FlowPicture />
      <h2>{t().flows.introTitle}</h2>
      <p class="muted">{t().flows.intro}</p>
      <p class="muted">{t().flows.introRuns}</p>
      <button class="btn primary" type="button" data-action="turn-on" onclick={() => flows.turn(true)}>
        {t().flows.turnOn}
      </button>
    </div>
  {:else if state_.state === "failed"}
    <div class="card empty" role="alert">
      <Icon name="warning" size={28} stroke={1.5} />
      <h2>{t().flows.failedTitle}</h2>
      <p>{t().flows.failed[state_.why]}</p>
      <p class="muted small mono details">{state_.error}</p>
      {#if state_.why !== "missing"}
        <button class="btn primary" type="button" data-action="again" onclick={() => act(() => api.restartFlows())}>
          {t().flows.again}
        </button>
      {/if}
    </div>
    {#if flows.feed.items.length}<div class="fills"><FlowsLog /></div>{/if}
  {:else}
    <div class={["fills", "panes", { log }]}>
      <div class="card frame">
        {#if flows.address}
          <!-- It may run its programs, open links and save files; it may not lead the app's window elsewhere. -->
          <iframe
            title={t().flows.views.editor}
            src={flows.address}
            hidden={view !== "editor"}
            sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-popups allow-downloads"
            allow="clipboard-read; clipboard-write"
          ></iframe>
          {#if view === "dashboard" && port !== null}
            <iframe
              title={t().flows.views.dashboard}
              src={`${flows.origin}/dashboard`}
              sandbox="allow-scripts allow-same-origin allow-forms allow-modals allow-popups allow-downloads"
            ></iframe>
          {/if}
        {/if}
        {#if state_.state === "unpacking"}
          {@render wait(t().flows.unpacking)}
        {:else if port === null || !flows.address}
          {@render wait(t().flows.starting)}
        {/if}
      </div>
      {#if log}<FlowsLog onclose={() => (log = false)} />{/if}
    </div>
  {/if}
</div>

<style>
  .view.flows.tool {
    gap: 10px;
    padding: 14px 16px 16px;
  }
  .btn[aria-pressed="true"] {
    background: var(--hover);
  }
  .ask {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px 12px;
    padding: 10px 14px;
  }
  .ask span {
    flex: 1 1 240px;
  }
  .ask .path {
    overflow-wrap: anywhere;
  }
  .empty p {
    max-width: 58ch;
  }
  .empty .btn {
    margin-top: 8px;
  }
  .details {
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  .panes {
    display: grid;
    grid-template-rows: minmax(0, 1fr);
    gap: 10px;
  }
  .panes.log {
    grid-template-rows: minmax(160px, 3fr) minmax(110px, 1fr);
  }
  .fills:not(.panes) {
    display: grid;
  }
  .frame {
    position: relative;
    overflow: hidden;
    padding: 0;
  }
  iframe {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    border: none;
    background: #fff;
  }
  iframe[hidden] {
    display: none;
  }
  .cover {
    position: absolute;
    inset: 0;
    display: grid;
    place-content: center;
    justify-items: center;
    gap: 10px;
    background: var(--surface);
    text-align: center;
  }
</style>
