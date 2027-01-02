<script lang="ts">
  // The rules that a node has a part in, and the way to a new one.
  import Confirm from "../../lib/components/Confirm.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import { mentions, newRule, ruleName } from "../../lib/rules";
  import { rules } from "../../lib/rules.svelte";
  import type { Node, Rule } from "../../lib/types";

  let { node }: { node: Node } = $props();

  const mine = $derived(live.rules.filter((r) => mentions(r, node.addr)));

  /** Waits for an answer: another rule is being written, and would be lost. */
  let asking = $state.raw<Rule | null>(null);

  function open(rule: Rule, sure = false) {
    if (rules.unsaved && !sure) {
      asking = rule;
      return;
    }
    rules.edit(rule);
    nav.open("rules");
  }
</script>

{#each mine as rule (rule.id)}
  <button type="button" data-rule={rule.id} onclick={() => open(rule)}>
    <span class="name">{ruleName(t(), live, rule)}</span>
    {#if !rule.enabled}<span class="muted small">{t().props.bools.any.no}</span>{/if}
    <Icon name="chevron-right" size={14} />
  </button>
{/each}
<button class="muted" type="button" data-action="new-rule" onclick={() => open(newRule(live, node.addr))}>
  <Icon name="plus" size={14} /><span class="name">{t().rules.add}</span>
</button>
{#if asking}
  {const next = $derived(asking)}
  <div class="ask" role="alert">
    <span class="name">{t().rules.unsaved}</span>
    <Confirm yes={t().rules.discard} onyes={() => open(next, true)} onno={() => (asking = null)} />
  </div>
{/if}

<style>
  .ask {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px 12px;
    padding: 10px 14px 12px 16px;
    border-top: 1px solid var(--border);
  }
  .ask .name {
    flex: 1 1 200px;
  }
  button {
    display: flex;
    align-items: center;
    gap: 10px;
    width: 100%;
    padding: 11px 14px 11px 16px;
    border: none;
    background: transparent;
    text-align: left;
    cursor: pointer;
  }
  button:hover {
    background: var(--hover);
  }
  button + button {
    border-top: 1px solid var(--border);
  }
  button :global(svg) {
    flex: none;
    color: var(--text-muted);
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
</style>
