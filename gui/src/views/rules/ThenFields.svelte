<script lang="ts">
  // One step of what a rule does.
  import SegmentedControl from "../../lib/components/SegmentedControl.svelte";
  import ValueInput from "../../lib/components/ValueInput.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { boolWords, stepOf } from "../../lib/props";
  import { actionOf, comparisonOf, propAt, settable, typed } from "../../lib/rules";
  import type { Action, PropTable } from "../../lib/types";
  import Duration from "./Duration.svelte";
  import RefPick from "./RefPick.svelte";

  let { action, onchange }: { action: Action; onchange: (action: Action) => void } = $props();

  const offers = (table: PropTable | undefined) => [{ label: t().rules.property, props: settable(table) }];
</script>

{#if action.kind === "wait"}
  <span class="word">{t().rules.steps.wait}</span>
  <Duration ms={action.ms} label={t().rules.steps.wait} onchange={(ms) => onchange({ kind: "wait", ms })} />
{:else if action.kind === "notify"}
  <span class="word">{t().rules.steps.notify}</span>
  <div class="says">
    <input
      class="input"
      aria-label={t().rules.says}
      placeholder={t().rules.saysHint}
      value={action.text}
      oninput={(e) => onchange({ kind: "notify", text: e.currentTarget.value })}
    />
    <span class="muted small">{t().rules.saysWhere}</span>
  </div>
{:else}
  {const prop = $derived(propAt(live, action))}
  {const to = $derived(action.to)}
  {const value = $derived(typeof to === "object" && "value" in to ? to.value : null)}
  <RefPick addr={action.addr} prop={action.prop} {offers} onpick={(addr, prop) => onchange(actionOf(addr, prop))} />
  {#if prop?.type === "bool"}
    {const words = $derived(boolWords(t(), prop.name))}
    <SegmentedControl
      options={[
        { value: "yes", label: words.yes },
        { value: "no", label: words.no },
        { value: "toggle", label: t().rules.setTo.toggle },
      ]}
      value={to === "toggle" ? "toggle" : value === true ? "yes" : "no"}
      label={t().rules.value}
      onchange={(v) => onchange({ ...action, to: v === "toggle" ? v : { value: v === "yes" } })}
    />
  {:else if prop?.type === "number"}
    <select
      class="select"
      aria-label={t().rules.op}
      value={value === null ? "add" : "value"}
      onchange={(e) => {
        const add = e.currentTarget.value === "add";
        onchange({ ...action, to: add ? { add: 1 } : { value: comparisonOf(action.addr, prop).value } });
      }}
    >
      <option value="value">{t().rules.setTo.value}</option>
      <option value="add">{t().rules.setTo.add}</option>
    </select>
    {#if typeof to === "object" && "add" in to}
      <input
        class="input num"
        type="number"
        step={stepOf(prop)}
        aria-label={t().rules.value}
        value={to.add}
        onchange={(e) => onchange({ ...action, to: { add: typed(e.currentTarget) } })}
      />
      <span class="muted">{prop.unit ?? ""}</span>
    {:else}
      <ValueInput {prop} {value} label={t().rules.value} onchange={(v) => onchange({ ...action, to: { value: v } })} />
    {/if}
  {:else if prop}
    <ValueInput {prop} {value} label={t().rules.value} onchange={(v) => onchange({ ...action, to: { value: v } })} />
  {/if}
{/if}

<style>
  .word {
    min-width: 76px;
    font-weight: 500;
  }
  .says {
    display: flex;
    flex: 1 1 220px;
    flex-direction: column;
    gap: 3px;
  }
  .input.num {
    width: 84px;
  }
</style>
