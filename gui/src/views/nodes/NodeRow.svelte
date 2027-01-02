<script lang="ts">
  // A node in the list: what it is, what it says now, how well it is heard. The row opens its page; a relay
  // switches right here.
  import Icon from "../../lib/components/Icon.svelte";
  import NodeIcon from "../../lib/components/NodeIcon.svelte";
  import PropControl from "../../lib/components/PropControl.svelte";
  import Signal from "../../lib/components/Signal.svelte";
  import { ago, explain } from "../../lib/format";
  import { plural, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import { pending } from "../../lib/pending.svelte";
  import {
    eventText,
    grouped,
    healthText,
    kindName,
    nodeName,
    propColor,
    propIcon,
    propName,
    shownText,
  } from "../../lib/props";
  import { recent } from "../../lib/recent.svelte";
  import { waiting } from "../../lib/status";
  import type { Node } from "../../lib/types";

  let { node }: { node: Node } = $props();

  const changes = $derived(waiting(node.queue));
  const table = $derived(live.tableOf(node));
  const groups = $derived(table && grouped(table));
  const known = $derived(groups?.values ?? []);
  /** What happens at a button or a motion detector says more than its temperature. */
  const last = $derived(node.kind === "button" || node.kind === "motion" ? recent.of(node.addr_num) : undefined);
  const values = $derived(known.slice(0, last ? 1 : 3));
  const switches = $derived((groups?.controls ?? []).filter((p) => p.type === "bool").slice(0, 2));
  const refused = $derived(switches.map((p) => pending.of(node, p.name)?.error).find(Boolean));
  const sentence = $derived(healthText(t(), node, live.nowMs));
</script>

<li data-addr={node.addr} class={{ quiet: node.health === "lost" || node.health === "unknown" }}>
  <button class="open" type="button" aria-label={nodeName(t(), node)} onclick={() => nav.openNode(node.addr_num)}></button>
  <NodeIcon kind={node.kind} health={node.health} />
  <span class="who">
    <span class="name">{nodeName(t(), node)}</span>
    <span class="muted sub">
      {#if node.health === "late" || node.health === "lost"}
        <span class={node.health === "lost" ? "bad-text" : "warn-text"}>{sentence}</span>
      {:else}
        {node.name ? `${kindName(t(), node.kind)} · ` : ""}{sentence}
      {/if}
    </span>
  </span>
  <span class="values">
    {#if last}
      <span class="value">
        <span class="icon"><Icon name={propIcon(last.prop)} size={14} /></span>{eventText(t(), last.prop, last.value)}
        <span class="muted when">{ago(t(), last.ts, live.nowMs)}</span>
      </span>
    {/if}
    {#each values as p (p.name)}
      <span class="value tabular" title={propName(t(), p.name)}>
        <span class="icon" style:color={propColor(p.name)}><Icon name={propIcon(p.name)} size={14} /></span>
        {shownText(t(), p, node.states[p.name].value)}
      </span>
    {/each}
    {#each switches as p (p.name)}
      <span class="switch" data-prop={p.name}>
        <span class="muted">{propName(t(), p.name)}</span>
        <PropControl {node} prop={p} disabled={!live.online} />
      </span>
    {/each}
    {#if refused}<span class="bad-text refused" role="alert">{explain(t(), refused)}</span>{/if}
  </span>
  <span class="end">
    {#if changes}
      <span class="queued" title={plural(t().nodes.queued, changes)}><Icon name="timer" size={14} />{changes}</span>
    {/if}
    {#if node.renewing}
      <span class="queued" role="img" aria-label={t().nodes.renewing} title={t().nodes.renewing}><Icon name="key" size={13} /></span>
    {/if}
    <Signal rssi={node.rssi} />
    <span class="chevron"><Icon name="chevron-right" size={16} /></span>
  </span>
</li>

<style>
  li {
    position: relative;
    display: grid;
    grid-template-columns: auto minmax(150px, 1fr) minmax(0, 1.5fr) auto;
    align-items: center;
    gap: 4px 14px;
    padding: 12px 14px 12px 16px;
  }
  /* The whole row opens the page; what can be switched in it lies above. */
  .open {
    position: absolute;
    inset: 0;
    border: none;
    background: transparent;
    cursor: pointer;
  }
  .open:hover {
    background: var(--hover);
  }
  .open:focus-visible {
    outline-offset: -2px;
  }
  li > :global(:not(.open)) {
    position: relative;
    pointer-events: none;
  }
  .switch {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-size: 13px;
    pointer-events: auto;
  }
  .refused {
    flex-basis: 100%;
    font-size: 12.5px;
    text-align: right;
  }
  .queued,
  .end :global(svg) {
    pointer-events: auto;
  }
  .who {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .name {
    overflow: hidden;
    font-weight: 600;
    font-size: 14.5px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sub {
    font-size: 12.5px;
  }
  .bad-text {
    color: var(--critical-text);
  }
  .values {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 4px 18px;
  }
  .value {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    font-size: 14px;
    font-weight: 500;
    white-space: nowrap;
  }
  .when {
    font-size: 12.5px;
    font-weight: 400;
  }
  .icon {
    display: flex;
    color: var(--text-muted);
  }
  .quiet .values .value {
    color: var(--text-muted);
  }
  .quiet .values :global(svg) {
    opacity: 0.55;
  }
  .end {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .queued {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--text-2);
    font-size: 12.5px;
  }
  .chevron {
    display: flex;
    color: var(--text-muted);
  }
  @container (max-width: 620px) {
    li {
      grid-template-columns: auto minmax(0, 1fr) auto;
    }
    .values {
      grid-row: 2;
      grid-column: 2 / -1;
      justify-content: flex-start;
    }
  }
</style>
