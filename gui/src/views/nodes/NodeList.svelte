<script lang="ts">
  // The gateway and its nodes (docs/gui/design.md, *Nodes*), each a row that opens its own page.
  import Icon from "../../lib/components/Icon.svelte";
  import NodeIcon from "../../lib/components/NodeIcon.svelte";
  import { plural, t, fill } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import { overall } from "../../lib/status";
  import { runningFor } from "../../lib/format";
  import NodeRow from "./NodeRow.svelte";

  const state = $derived(overall(live.gateway, live.link, live.status, live.app?.simulated ?? false));
  const TONE = { good: "good", warn: "late", bad: "lost", idle: "unknown" } as const;
</script>

{#if live.gateway.state === "running" || live.status}
  <div class="card list">
    <button class="gateway" type="button" data-action="gateway" onclick={() => nav.openNode("gateway")}>
      <NodeIcon kind="gateway" health={TONE[state.tone]} />
      <span class="who">
        <span class="name">{t().gateway.title}</span>
        <span class="muted sub">
          {t().status[state.key]}{#if live.stats}{` · ${fill(t().gateway.summary, {
              nodes: plural(t().nodes.count, live.nodes.length),
              time: runningFor(t(), live.stats.uptime),
            })}`}{/if}
        </span>
      </span>
      <span class="chevron"><Icon name="chevron-right" size={16} /></span>
    </button>
  </div>
{/if}
{#if live.nodes.length}
  <ul class="card list">
    {#each live.nodes as node (node.addr)}<NodeRow {node} />{/each}
  </ul>
{/if}

<style>
  .list {
    container-type: inline-size;
    margin: 0;
    padding: 0;
    list-style: none;
    overflow: hidden;
  }
  .list > :global(li + li) {
    border-top: 1px solid var(--border);
  }
  .gateway {
    display: flex;
    align-items: center;
    gap: 14px;
    width: 100%;
    padding: 12px 14px 12px 16px;
    border: none;
    background: transparent;
    text-align: left;
    cursor: pointer;
  }
  .gateway:hover {
    background: var(--hover);
  }
  .gateway:focus-visible {
    outline-offset: -2px;
  }
  .who {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
  }
  .name {
    font-size: 14.5px;
    font-weight: 600;
  }
  .sub {
    font-size: 12.5px;
  }
  .chevron {
    display: flex;
    color: var(--text-muted);
  }
</style>
