<script lang="ts">
  // A chart as large as the window, over the page it is on: the button that opens it, and it.
  import type { Snippet } from "svelte";
  import { t } from "../i18n/index.svelte";
  import { movingHint } from "../moving";
  import type { Span } from "../span.svelte";
  import HoursControl from "./HoursControl.svelte";
  import Icon from "./Icon.svelte";
  import NowButton from "./NowButton.svelte";

  let {
    title,
    span,
    chart,
    below,
    open = $bindable(false),
  }: {
    title: string;
    span: Span;
    /** The chart, as high as it is told. */
    chart: Snippet<[height: number]>;
    below?: Snippet;
    open?: boolean;
  } = $props();

  let dialog: HTMLDialogElement;
  let height = $state(0);

  $effect(() => {
    if (open && !dialog.open) dialog.showModal();
  });
</script>

<button class="btn ghost icon" type="button" data-action="enlarge" title={t().charts.enlarge} aria-label="{t().charts.enlarge}: {title}" onclick={() => (open = true)}>
  <Icon name="maximize" size={14} />
</button>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_noninteractive_element_interactions (Escape closes it) -->
<dialog bind:this={dialog} aria-label={title} onclose={() => (open = false)} onclick={(e) => e.target === dialog && dialog.close()}>
  {#if open}
    <div class="inside">
      <header>
        <h2>{title}</h2>
        <NowButton {span} />
        <HoursControl {span} />
        <button class="btn ghost icon" type="button" data-action="close-chart" title={t().common.close} aria-label={t().common.close} onclick={() => dialog.close()}>
          <Icon name="close" size={16} />
        </button>
      </header>
      <div class="place" bind:clientHeight={height}>{#if height}{@render chart(height)}{/if}</div>
      {#if below}<div class="below">{@render below()}</div>{/if}
      <p class="muted small">{movingHint()}</p>
    </div>
  {/if}
</dialog>

<style>
  dialog {
    width: calc(100vw - 48px);
    max-width: none;
    height: calc(100vh - 48px);
    max-height: none;
    padding: 0;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius);
    background: var(--surface);
    color: var(--text);
  }
  dialog::backdrop {
    background: rgba(10, 10, 20, 0.45);
  }
  .inside {
    display: flex;
    flex-direction: column;
    gap: 12px;
    box-sizing: border-box;
    height: 100%;
    padding: 16px 20px 14px;
  }
  header {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px 12px;
  }
  h2 {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    font-size: 17px;
  }
  .place {
    flex: 1;
    min-height: 160px;
  }
  .below {
    flex: none;
    max-height: 40%;
    overflow-y: auto;
  }
  p {
    margin: 0;
  }
</style>
