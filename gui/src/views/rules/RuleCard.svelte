<script lang="ts">
  // A rule in the list: on or off, what it is called, and what it does in words.
  import { api } from "../../lib/api";
  import Confirm from "../../lib/components/Confirm.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import Menu from "../../lib/components/Menu.svelte";
  import Toggle from "../../lib/components/Toggle.svelte";
  import { ago } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { ifSaid, ruleName, thenSaid, whenSaid, type Said } from "../../lib/rules";
  import { rules } from "../../lib/rules.svelte";
  import type { Rule } from "../../lib/types";

  let { rule }: { rule: Rule } = $props();

  let asking = $state(false);
  let error = $state.raw<unknown>(null);

  const parts = $derived([
    { word: t().rules.when, said: [whenSaid(t(), live, rule.when)] },
    { word: t().rules.onlyIf, said: rule.only_if.map((c) => ifSaid(t(), live, c)) },
    { word: t().rules.then, said: rule.then.map((a) => thenSaid(t(), live, a)) },
  ]);
  const gone = $derived(parts.some((p) => p.said.some((s) => s.gone)));
  const name = $derived(ruleName(t(), live, rule));
  const ran = $derived.by(() => {
    const ts = rules.ran[rule.id];
    return ts === undefined ? null : fill(t().rules.ran, { when: ago(t(), ts, live.nowMs) });
  });

  async function act(how: () => Promise<unknown>) {
    error = null;
    try {
      await how();
    } catch (e) {
      error = e;
    }
  }
</script>

{#snippet chip({ icon, node, gone, text }: Said)}
  <span class={["chip", { gone }]}>
    <Icon name={gone ? "warning" : icon} size={13} />{#if node}<span class="node">{node}</span>{/if}{text}
  </span>
{/snippet}

<li class={["card", { off: !rule.enabled }]} data-rule={rule.id}>
  <Toggle
    bare
    checked={rule.enabled}
    label={fill(t().rules.on, { name })}
    onchange={(enabled) => act(() => api.saveRule({ ...rule, enabled }))}
  />
  <div class="body">
    <button type="button" data-action="edit" onclick={() => rules.edit(rule)}>
      {#if rule.name}<span class="name">{rule.name}</span>{/if}
      <span class="parts">
        {#each parts.filter((p) => p.said.length) as { word, said } (word)}
          <span class="part">
            <span class="muted word">{word}</span>
            <span class="chips">{#each said as s, i (i)}{@render chip(s)}{/each}</span>
          </span>
        {/each}
      </span>
    </button>
    {#if gone}<p class="warn-text small">{t().rules.gone}</p>{/if}
    {#if error !== null}<Failure {error} />{/if}
  </div>
  {#if asking}
    <Confirm yes={t().rules.remove} onyes={() => act(() => api.deleteRule(rule.id))} onno={() => (asking = false)} />
  {:else}
    {#if ran}<span class="muted small tabular ran">{ran}</span>{/if}
    <Menu
      items={[
        { icon: "play", label: t().rules.run, action: "run", onclick: () => act(() => api.runRule(rule.id)) },
        { icon: "edit", label: t().rules.edit, action: "edit", onclick: () => rules.edit(rule) },
        {
          icon: "copy",
          label: t().rules.duplicate,
          action: "duplicate",
          onclick: () => rules.edit({ ...rule, id: "", name: rule.name && fill(t().rules.copyOf, { name: rule.name }) }),
        },
        { icon: "trash", label: t().rules.remove, action: "delete", danger: true, onclick: () => (asking = true) },
      ]}
    />
  {/if}
</li>

<style>
  li {
    display: flex;
    align-items: flex-start;
    gap: 12px;
    padding: 14px 10px 14px 16px;
  }
  li > :global(label) {
    padding-top: 3px;
  }
  .body {
    display: flex;
    flex: 1;
    flex-direction: column;
    gap: 8px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  button {
    display: flex;
    flex-direction: column;
    gap: 9px;
    padding: 2px 0;
    border: none;
    border-radius: 4px;
    background: none;
    text-align: left;
    cursor: pointer;
  }
  .name {
    font-size: 14.5px;
    font-weight: 600;
  }
  button:hover .name {
    text-decoration: underline;
    text-underline-offset: 3px;
  }
  .parts {
    display: flex;
    flex-wrap: wrap;
    gap: 8px 22px;
  }
  .part {
    display: flex;
    gap: 8px;
  }
  .word {
    flex: none;
    padding: 3px 0;
    font-size: 12.5px;
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .off button {
    color: var(--text-muted);
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    padding: 3px 9px;
    border-radius: 7px;
    background: var(--surface-2);
    font-size: 13px;
  }
  .chip :global(svg) {
    flex: none;
    color: var(--text-muted);
  }
  .chip.gone :global(svg) {
    color: var(--warning);
  }
  .node {
    color: var(--text-2);
    font-weight: 600;
  }
  .ran {
    padding-top: 5px;
    white-space: nowrap;
  }
  p {
    margin: 0;
  }
</style>
