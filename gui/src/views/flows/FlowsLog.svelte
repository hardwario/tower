<script lang="ts">
  // What Node-RED and its nodes say: where to look when a flow does not do what it should.
  import FollowList from "../../lib/components/FollowList.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { flows } from "../../lib/flows.svelte";
  import { clock } from "../../lib/format";
  import { plural, t } from "../../lib/i18n/index.svelte";
  import type { FlowsLine } from "../../lib/types";

  let { onclose }: { onclose?: () => void } = $props();
</script>

{#snippet row(l: FlowsLine)}
  <div class={["line", l.level]} data-level={l.level}>
    <span class="time">{clock(l.ts_ms)}</span><span class="text">{l.text}</span>
  </div>
{/snippet}

<section class="card log" aria-label={t().flows.log} data-pane="flows-log">
  <div class="bar">
    <h2>{t().flows.log}</h2>
    {#if onclose}
      <button class="btn ghost icon" type="button" aria-label={t().common.close} title={t().common.close} onclick={onclose}>
        <Icon name="close" size={14} />
      </button>
    {/if}
  </div>
  {#if flows.feed.items.length}
    <FollowList items={flows.feed.items} {row} label={t().flows.log} newBelow={(n) => plural(t().console.newBelow, n)} />
  {:else}
    <p class="muted none">{t().flows.logEmpty}</p>
  {/if}
</section>

<style>
  .log {
    display: flex;
    flex-direction: column;
    min-height: 0;
    overflow: hidden;
  }
  .bar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    min-height: 36px;
    padding: 4px 6px 4px 14px;
    border-bottom: 1px solid var(--border);
  }
  h2 {
    font-size: 14px;
  }
  .none {
    margin: auto;
  }
  .line {
    display: flex;
    gap: 10px;
    padding: 1px 14px;
    font-family: var(--mono);
    font-size: 12.5px;
    line-height: 1.55;
    -webkit-user-select: text;
    user-select: text;
  }
  .line:first-child {
    margin-top: 6px;
  }
  .line:last-child {
    margin-bottom: 6px;
  }
  .time {
    flex: none;
    color: var(--text-muted);
  }
  .text {
    min-width: 0;
    overflow-wrap: anywhere;
    white-space: pre-wrap;
  }
  .error .text {
    color: var(--critical-text);
  }
  .warn .text {
    color: var(--warning);
  }
</style>
