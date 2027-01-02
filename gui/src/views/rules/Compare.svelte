<script lang="ts">
  // How a value is compared, and with what.
  import SegmentedControl from "../../lib/components/SegmentedControl.svelte";
  import ValueInput from "../../lib/components/ValueInput.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { boolWords } from "../../lib/props";
  import { propAt } from "../../lib/rules";
  import type { Comparison, Prop, RuleValue } from "../../lib/types";

  type How = Comparison["op"] | "changes";

  let {
    of,
    how,
    value,
    words,
    onchange,
  }: {
    of: { addr: string; prop: string };
    how: How;
    /** `null`: there is none to compare with yet. */
    value: RuleValue | null;
    /** What the comparisons are called; those without a word are not offered. */
    words: Partial<Record<How, string>>;
    onchange: (how: How, value: RuleValue | null) => void;
  } = $props();

  const prop = $derived(propAt(live, of));
  const offered = (type: Prop["type"]): How[] => {
    if (type === "number") return ["above", "below", "changes"];
    return { bool: ["is", "changes"], enum: ["is", "is_not", "changes"], color: ["changes"] }[type] as How[];
  };
  const hows = $derived(prop ? offered(prop.type).filter((h) => words[h]) : [how]);
</script>

{#if hows.length > 1 || how !== "is"}
  <select class="select" aria-label={t().rules.op} value={how} onchange={(e) => onchange(e.currentTarget.value as How, value)}>
    {#each hows as h (h)}<option value={h}>{words[h]}</option>{/each}
  </select>
{:else}
  <span>{words.is}</span>
{/if}
{#if how !== "changes" && prop}
  {#if prop.type === "bool"}
    {const words = $derived(boolWords(t(), prop.name))}
    <SegmentedControl
      options={[
        { value: "yes", label: words.yes },
        { value: "no", label: words.no },
      ]}
      value={value === true ? "yes" : "no"}
      label={t().rules.value}
      onchange={(v) => onchange(how, v === "yes")}
    />
  {:else}
    <ValueInput {prop} {value} label={t().rules.value} onchange={(v) => onchange(how, v)} />
  {/if}
{/if}
