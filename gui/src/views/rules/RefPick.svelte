<script lang="ts">
  // A node, and something of it: two lists, the second follows the first.
  import { t } from "../../lib/i18n/index.svelte";
  import { shortAddr } from "../../lib/format";
  import { fill } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nodeName, propName } from "../../lib/props";
  import { nodeAt, propAt, tableAt } from "../../lib/rules";
  import type { Prop, PropTable } from "../../lib/types";

  let {
    addr,
    prop = null,
    offers,
    time,
    silence,
    onpick,
    ontime,
    onsilence,
  }: {
    addr: string | null;
    prop?: string | null;
    /** What a node has for this place in the rule, in groups. */
    offers: (table: PropTable | undefined) => { label: string; props: Prop[] }[];
    /** The time of day can be chosen in place of a node. */
    time?: string;
    /** That a node says nothing can be chosen in place of what it says. */
    silence?: string;
    onpick: (addr: string, prop: Prop) => void;
    ontime?: () => void;
    onsilence?: (addr: string) => void;
  } = $props();

  const TIME = "time";
  const SILENCE = "";

  const groupsOf = (addr: string) => offers(tableAt(live, addr)).filter((g) => g.props.length);
  const nodes = $derived(live.nodes.filter((n) => groupsOf(n.addr).length));
  const groups = $derived(addr === null ? [] : groupsOf(addr));

  function pickNode(to: string) {
    if (to === TIME) return ontime?.();
    const all = groupsOf(to).flatMap((g) => g.props);
    const same = all.find((p) => p.name === prop) ?? all[0];
    if (same) onpick(to, same);
  }

  function pickProp(name: string) {
    if (addr === null) return;
    if (name === SILENCE) return onsilence?.(addr);
    const found = propAt(live, { addr, prop: name });
    if (found) onpick(addr, found);
  }
</script>

<select class="select" aria-label={t().rules.source} value={addr ?? TIME} onchange={(e) => pickNode(e.currentTarget.value)}>
  {#if time}<option value={TIME}>{time}</option>{/if}
  {#if addr !== null && !nodeAt(live, addr)}
    <option value={addr} disabled>{fill(t().rules.goneNode, { addr: shortAddr(addr) })}</option>
  {/if}
  {#each nodes as node (node.addr)}<option value={node.addr}>{nodeName(t(), node)}</option>{/each}
</select>

{#if addr !== null}
  <select class="select" aria-label={t().rules.property} value={prop ?? SILENCE} onchange={(e) => pickProp(e.currentTarget.value)}>
    {#if prop !== null && !groups.some((g) => g.props.some((p) => p.name === prop))}
      <option value={prop}>{propName(t(), prop)}</option>
    {/if}
    {#each groups as group (group.label)}
      {#if groups.length > 1 || silence}
        <optgroup label={group.label}>
          {#each group.props as p (p.name)}<option value={p.name}>{propName(t(), p.name)}</option>{/each}
        </optgroup>
      {:else}
        {#each group.props as p (p.name)}<option value={p.name}>{propName(t(), p.name)}</option>{/each}
      {/if}
    {/each}
    {#if silence}
      <optgroup label={t().rules.groups.other}><option value={SILENCE}>{silence}</option></optgroup>
    {/if}
  </select>
{/if}
