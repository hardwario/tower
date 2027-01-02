<script lang="ts">
  // The cards of the Dashboard as a list: in which order they are, and which of them are there. A row is dragged
  // by its grip, or moved with its arrows.
  import { tick } from "svelte";
  import { flip } from "svelte/animate";
  import { prefersReducedMotion } from "svelte/motion";
  import { arranged, changed, inOrder } from "../../lib/cards";
  import Icon from "../../lib/components/Icon.svelte";
  import NodeIcon from "../../lib/components/NodeIcon.svelte";
  import Toggle from "../../lib/components/Toggle.svelte";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { kindName, nodeName } from "../../lib/props";
  import type { Node } from "../../lib/types";

  /** By name. */
  let { nodes }: { nodes: Node[] } = $props();

  let list: HTMLUListElement;
  /** The row that is being dragged, and the order meanwhile: it is kept once the row is let go. */
  let dragged = $state<number | null>(null);
  let order = $state.raw<Node[] | null>(null);
  const rows = $derived(order ?? arranged(nodes, live.cards));
  const hidden = $derived(new Set(live.cards.filter((c) => c.hidden).map((c) => c.addr)));

  function moved(addr: number, to: number): Node[] {
    const others = rows.filter((n) => n.addr_num !== addr);
    const row = rows.filter((n) => n.addr_num === addr);
    return [...others.slice(0, to), ...row, ...others.slice(to)];
  }

  function drag(e: PointerEvent) {
    if (dragged === null) return;
    const { top, height } = list.getBoundingClientRect();
    const to = Math.floor(((e.clientY - top) / height) * rows.length);
    order = moved(dragged, Math.min(Math.max(to, 0), rows.length - 1));
  }

  function drop() {
    if (dragged === null) return;
    const before = arranged(nodes, live.cards);
    if (rows.some((n, i) => n.addr_num !== before[i]?.addr_num)) live.arrange(inOrder(rows, live.cards));
    dragged = order = null;
  }

  async function step(e: MouseEvent, addr: number, by: -1 | 1) {
    const button = e.currentTarget as HTMLButtonElement;
    live.arrange(inOrder(moved(addr, rows.findIndex((n) => n.addr_num === addr) + by), live.cards));
    await tick();
    // The row is at its new place, and at the end of the list only the other arrow is left.
    (button.disabled ? button.parentElement?.querySelector<HTMLElement>("button:enabled") : button)?.focus();
  }
</script>

<svelte:window onpointermove={drag} onpointerup={drop} onpointercancel={drop} />

<p class="muted intro">{t().dashboard.arrangeIntro}</p>
<ul class="card" bind:this={list}>
  {#each rows as node, i (node.addr)}
    {const addr = $derived(node.addr_num)}
    {const name = $derived(nodeName(t(), node))}
    <li class={{ dragged: dragged === addr, off: hidden.has(addr) }} data-addr={node.addr} animate:flip={{ duration: prefersReducedMotion.current ? 0 : 160 }}>
      <span
        class="grip"
        aria-hidden="true"
        onpointerdown={(e) => {
          e.preventDefault();
          [dragged, order] = [addr, rows];
        }}><Icon name="grip" size={16} /></span>
      <NodeIcon kind={node.kind} size={32} />
      <span class="who"><span class="name">{name}</span><span class="muted">{kindName(t(), node.kind)}</span></span>
      <span class="steps">
        <button class="btn ghost icon" type="button" disabled={i === 0} aria-label={fill(t().dashboard.up, { name })} title={fill(t().dashboard.up, { name })} onclick={(e) => step(e, addr, -1)}>
          <Icon name="chevron-up" size={16} />
        </button>
        <button class="btn ghost icon" type="button" disabled={i === rows.length - 1} aria-label={fill(t().dashboard.down, { name })} title={fill(t().dashboard.down, { name })} onclick={(e) => step(e, addr, 1)}>
          <Icon name="chevron" size={16} />
        </button>
      </span>
      <Toggle
        bare
        label={fill(t().dashboard.show, { name })}
        checked={!hidden.has(addr)}
        onchange={(on) => live.arrange(changed(live.cards, { addr, hidden: on ? undefined : true }))}
      />
    </li>
  {/each}
</ul>

<style>
  .intro {
    margin: 0;
  }
  ul {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  li {
    display: flex;
    align-items: center;
    gap: 12px;
    height: 56px;
    padding: 0 16px 0 6px;
    background: var(--surface);
  }
  li:not(:last-child) {
    border-bottom: 1px solid var(--border);
  }
  li:first-child {
    border-radius: var(--radius) var(--radius) 0 0;
  }
  li:last-child {
    border-radius: 0 0 var(--radius) var(--radius);
  }
  .dragged {
    position: relative;
    z-index: 1;
    box-shadow: 0 4px 16px rgb(0 0 0 / 0.16);
  }
  .off .who {
    opacity: 0.5;
  }
  .grip {
    display: flex;
    align-items: center;
    align-self: stretch;
    padding: 0 6px;
    color: var(--text-muted);
    cursor: grab;
    touch-action: none;
  }
  .dragged .grip {
    cursor: grabbing;
  }
  .who {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
    font-size: 12.5px;
  }
  .name {
    overflow: hidden;
    font-weight: 600;
    font-size: 14px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .steps {
    display: flex;
  }
</style>
