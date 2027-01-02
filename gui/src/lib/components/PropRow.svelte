<script lang="ts">
  // A control or a setting of a node, a line of a card: what it is called and what it does, its widget, and
  // what becomes of a change. `brief`: without what it does, for the dashboard.
  import { explain } from "../format";
  import { fill, t } from "../i18n/index.svelte";
  import { live } from "../live.svelte";
  import { pending } from "../pending.svelte";
  import { asDuration, propHint, propName, shownText } from "../props";
  import type { Node, Prop } from "../types";
  import Icon from "./Icon.svelte";
  import PropControl from "./PropControl.svelte";
  import Words from "./Words.svelte";

  let { node, prop, brief = false }: { node: Node; prop: Prop; brief?: boolean } = $props();

  const wait = $derived(pending.of(node, prop.name));
  const value = $derived(wait && !wait.error ? wait.value : node.states[prop.name]?.value);
  const local = $derived(prop.access === "local_setting");
  const changed = $derived(!local && prop.default !== undefined && value !== undefined && value !== prop.default);
  const duration = $derived(asDuration(t(), prop, value ?? prop.default));
  const hint = $derived([duration, propHint(t(), prop.name)].filter(Boolean).join(". "));
</script>

<div class="prop" data-prop={prop.name}>
  <div class="text">
    <div class="label">{propName(t(), prop.name)}</div>
    {#if hint && !brief}<div class="hint muted"><Words text={hint} /></div>{/if}
    {#if wait?.error}
      <div class="said error" role="alert">
        <span>{explain(t(), wait.error)}</span>
        <button class="link" type="button" data-action="again" onclick={() => pending.set(node, prop.name, wait.value)}>
          {t().common.retry}
        </button>
        <button class="link" type="button" data-action="dismiss" onclick={() => pending.dismiss(node.addr_num, prop.name)}>
          {t().common.undo}
        </button>
      </div>
    {:else if wait}
      <div class="said wait" role="status">
        <Icon name={node.class === "listening" ? "loader" : "timer"} size={12} />
        <span>{node.class === "listening" ? t().node.waitsListening : t().node.waitsSleeping}</span>
      </div>
    {:else if changed}
      <div class="said">
        <span class="muted">{fill(t().node.default, { value: shownText(t(), prop, prop.default, true) })}</span>
        <button
          class="link"
          type="button"
          data-action="default"
          disabled={!live.online}
          onclick={() => pending.set(node, prop.name, prop.default)}>{t().node.reset}</button
        >
      </div>
    {/if}
  </div>
  <div class="control"><PropControl {node} {prop} disabled={!live.online} /></div>
</div>

<style>
  .prop {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 8px 20px;
    min-height: 52px;
    padding: 10px 16px;
  }
  .text {
    flex: 1 1 220px;
    min-width: 0;
  }
  .label {
    font-weight: 500;
  }
  .hint,
  .said {
    margin-top: 1px;
    font-size: 12.5px;
  }
  .said {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px 8px;
    color: var(--text-2);
  }
  .said.wait {
    align-items: baseline;
    flex-wrap: nowrap;
  }
  .said.wait > :global(svg) {
    flex: none;
    position: relative;
    top: 1px;
  }
  .said.error {
    color: var(--critical-text);
  }
  .control {
    display: flex;
    justify-content: flex-end;
    max-width: 100%;
  }
  .link {
    padding: 0;
    border: none;
    background: none;
    color: var(--focus);
    font-weight: 500;
    cursor: pointer;
  }
  .link:hover:not(:disabled) {
    text-decoration: underline;
  }
  .link:disabled {
    opacity: 0.5;
    cursor: default;
  }
</style>
