<script lang="ts">
  // How well the gateway hears each node, the strongest first, over the noise that it hears beside them: who is
  // close to it is what a signal is lost in.
  import Section from "../../lib/components/Section.svelte";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import { bars, nodeName } from "../../lib/props";
  import type { Node } from "../../lib/types";

  /** dBm: what the radio hears at the least, and a node on the same table. */
  const [LEAST, MOST] = [-120, -30];

  const at = (dbm: number) => `${(Math.min(Math.max((dbm - LEAST) / (MOST - LEAST), 0), 1) * 100).toFixed(1)}%`;
  const noise = $derived(live.stats?.rssi ?? null);
  /** As it was heard last, unless it is silent since: those come at the end. */
  const heard = (n: Node) => (n.health === "lost" ? null : n.rssi);
  const nodes = $derived([...live.nodes].sort((a, b) => (heard(b) ?? LEAST) - (heard(a) ?? LEAST)));
</script>

<div>
  <Section title={t().gateway.reach} description={t().gateway.reachBody}>
    {#each nodes as node (node.addr)}
      {const rssi = $derived(heard(node))}
      {const strength = $derived(bars(rssi))}
      <button type="button" data-node={node.addr} onclick={() => nav.openNode(node.addr_num)}>
        <span class="name">{nodeName(t(), node)}</span>
        <span class="scale" aria-hidden="true">
          {#if noise !== null}<span class="noise" style:width={at(noise)}></span>{/if}
          {#if rssi !== null}<span class={["dot", { weak: strength === 1 }]} style:left={at(rssi)}></span>{/if}
        </span>
        <span class={["says", { muted: !strength }]}>{node.health === "lost" ? t().nodes.health.lost : t().nodes.signal[strength || "none"]}</span>
        <span class="muted num">{rssi === null ? "" : `${rssi} dBm`}</span>
      </button>
    {/each}
    {#if noise !== null}
      <p class="muted"><span class="key"></span>{fill(t().gateway.noise, { rssi: noise })}</p>
    {/if}
  </Section>
</div>

<style>
  div {
    container-type: inline-size;
  }
  button,
  p {
    display: grid;
    grid-template-columns: minmax(90px, 1fr) minmax(120px, 3fr) 120px 62px;
    align-items: center;
    gap: 16px;
    padding: 10px 16px;
    font-size: 13px;
  }
  button {
    border: 0;
    background: none;
    color: inherit;
    font-family: inherit;
    text-align: left;
    cursor: pointer;
  }
  button:hover {
    background: var(--surface-2);
  }
  .name {
    overflow: hidden;
    font-size: 14px;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .scale {
    position: relative;
    height: 8px;
    border-radius: 4px;
    background: var(--surface-2);
  }
  button:hover .scale {
    background: var(--border);
  }
  .noise,
  .key {
    border-radius: 4px;
    background: repeating-linear-gradient(135deg, var(--border-strong) 0 2px, transparent 2px 5px);
  }
  .noise {
    position: absolute;
    inset: 0 auto 0 0;
  }
  .dot {
    position: absolute;
    top: 50%;
    width: 12px;
    height: 12px;
    margin: -6px;
    border: 2px solid var(--surface);
    border-radius: 50%;
    background: var(--text-2);
    transition: left 0.3s;
  }
  .dot.weak {
    background: var(--warning);
  }
  .num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  p {
    display: flex;
    gap: 9px;
    margin: 0;
    font-size: 12.5px;
  }
  .key {
    width: 24px;
    height: 8px;
  }
  @container (max-width: 620px) {
    button {
      grid-template-columns: minmax(80px, 1fr) minmax(80px, 2fr) 62px;
    }
    .says {
      display: none;
    }
  }
</style>
