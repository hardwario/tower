<script lang="ts">
  // A rule being written (docs/gui/design.md, *Rules*): when, only if, then, each a card, top to bottom.
  import { tick, type Snippet } from "svelte";
  import { api } from "../../lib/api";
  import Confirm from "../../lib/components/Confirm.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Field from "../../lib/components/Field.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import type { IconName } from "../../lib/icons";
  import { live } from "../../lib/live.svelte";
  import { comparisonOf, firstAction, firstCondition, ideas, problemOf, propAt, ruleName, timeCondition, typed, watched } from "../../lib/rules";
  import { rules } from "../../lib/rules.svelte";
  import type { Comparison, Condition, PropTable, Rule } from "../../lib/types";
  import Compare from "./Compare.svelte";
  import Duration from "./Duration.svelte";
  import RefPick from "./RefPick.svelte";
  import ThenFields from "./ThenFields.svelte";
  import Times from "./Times.svelte";
  import WhenFields from "./WhenFields.svelte";

  let { rule }: { rule: Rule } = $props();

  let saving = $state(false);
  let asking = $state(false);
  let error = $state.raw<unknown>(null);

  const problem = $derived(problemOf(rule));
  const action = $derived(firstAction(live));
  const condition = $derived(firstCondition(live));
  const suggested = $derived(rule.id ? [] : ideas(t(), live));
  const limit = $derived(rule.when.kind === "becomes" ? rule.when : null);
  const limited = $derived(limit ? propAt(live, limit) : undefined);

  /** Opens by itself for what is there, and never shuts on who works in it. */
  let precise = $state(false);
  $effect(() => {
    if (rule.pause_ms > 0 || (limit?.for_ms ?? 0) > 0) precise = true;
  });

  const compared = (table: PropTable | undefined) => [{ label: t().rules.groups.values, props: watched(table).values }];

  /** What was changed is the form's: the page keeps it while another one is open. */
  const change = (part: Partial<Rule>) => (rules.draft = { ...rule, ...part });
  const swap = <T,>(list: T[], i: number, item: T) => list.map((x, j) => (i === j ? item : x));
  const without = <T,>(list: T[], i: number) => list.filter((_, j) => i !== j);

  function sooner(i: number) {
    const then = [...rule.then];
    [then[i - 1], then[i]] = [then[i], then[i - 1]];
    change({ then });
  }

  const close = () => (rules.draft = null);

  async function keep(how: () => Promise<unknown>) {
    saving = true;
    error = null;
    try {
      await how();
      close();
    } catch (e) {
      error = e;
    } finally {
      saving = false;
    }
  }
</script>

{#snippet part(word: string, icon: IconName, body: Snippet)}
  <section class="card part">
    <h2><span class="badge"><Icon name={icon} size={15} /></span>{word}</h2>
    {@render body()}
  </section>
{/snippet}

{#snippet leaveOut(onclick: () => void)}
  <button
    class="btn ghost icon"
    type="button"
    data-action="leave-out"
    aria-label={t().rules.removePart}
    title={t().rules.removePart}
    onclick={(e) => {
      // The button goes with its part: who came by the keyboard goes on at "add" of the same card.
      const add = e.currentTarget.closest(".part")?.querySelector<HTMLElement>(".add button");
      onclick();
      void tick().then(() => add?.focus());
    }}
  >
    <Icon name="close" size={14} />
  </button>
{/snippet}

<form
  class="view narrow"
  onsubmit={(e) => {
    e.preventDefault();
    if (!problem) void keep(() => api.saveRule($state.snapshot(rule) as Rule));
  }}
>
  <div>
    <button class="btn ghost back" type="button" data-action="back" onclick={close}>
      <Icon name="arrow-left" size={15} />{t().rules.title}
    </button>
    <h1>{rule.id ? t().rules.editTitle : t().rules.newTitle}</h1>
    {#if suggested.length}
      <p class="muted" id="rule-ideas">{t().rules.begin}</p>
      <div class="ideas" role="group" aria-labelledby="rule-ideas">
        {#each suggested as idea (idea.key)}
          <button class="btn" type="button" data-idea={idea.key} aria-pressed={rule.name === idea.rule.name} disabled={rules.unsaved} onclick={() => rules.edit(idea.rule)}>
            <Icon name={idea.icon} size={14} />{idea.rule.name}
          </button>
        {/each}
      </div>
    {/if}
  </div>

  <div class="card">
    <Field label={t().rules.name} hint={t().rules.nameHint}>
      <input
        class="input name"
        value={rule.name}
        placeholder={ruleName(t(), live, { ...rule, name: "" })}
        maxlength="80"
        oninput={(e) => change({ name: e.currentTarget.value })}
      />
    </Field>
  </div>

  <div class="parts">
    {#snippet when()}
      <div class="row"><WhenFields when={rule.when} onchange={(when) => change({ when })} /></div>
    {/snippet}
    {@render part(t().rules.when, "rules", when)}

    {#snippet onlyIf()}
      {#each rule.only_if as condition, i (i)}
        {const put = (c: Condition) => change({ only_if: swap(rule.only_if, i, c) })}
        <div class="row" data-part="condition">
          {#if condition.kind === "time"}
            <Times
              times={[
                { word: t().rules.from, at: condition.from },
                { word: t().rules.to, at: condition.to },
              ]}
              days={condition.days}
              onchange={([from, to], days) => put({ kind: "time", from, to, days })}
            />
          {:else}
            <RefPick
              addr={condition.addr}
              prop={condition.prop}
              offers={compared}
              onpick={(addr, prop) => put({ kind: "value", ...comparisonOf(addr, prop) })}
            />
            <Compare
              of={condition}
              how={condition.op}
              value={condition.value}
              words={t().rules.holds}
              onchange={(op, value) => put({ ...condition, op: op as Comparison["op"], value: value ?? condition.value })}
            />
          {/if}
          <span class="end">{@render leaveOut(() => change({ only_if: without(rule.only_if, i) }))}</span>
        </div>
      {:else}
        <p class="muted none">{t().rules.always}</p>
      {/each}
      <div class="add">
        {#if condition}
          <button class="btn" type="button" data-action="add-value" onclick={() => change({ only_if: [...rule.only_if, condition] })}>
            <Icon name="plus" size={13} />{t().rules.conditions.value}
          </button>
        {/if}
        <button class="btn" type="button" data-action="add-time" onclick={() => change({ only_if: [...rule.only_if, timeCondition()] })}>
          <Icon name="plus" size={13} />{t().rules.conditions.time}
        </button>
      </div>
    {/snippet}
    {@render part(t().rules.onlyIf, "sliders", onlyIf)}

    {#snippet then()}
      {#each rule.then as step, i (i)}
        <div class="row" data-part="step">
          <ThenFields action={step} onchange={(a) => change({ then: swap(rule.then, i, a) })} />
          <span class="end">
            {#if i > 0}
              <button class="btn ghost icon up" type="button" data-action="earlier" aria-label={t().rules.earlier} title={t().rules.earlier} onclick={() => sooner(i)}>
                <Icon name="chevron" size={14} />
              </button>
            {/if}
            {@render leaveOut(() => change({ then: without(rule.then, i) }))}
          </span>
        </div>
      {:else}
        <p class="none">{t().rules.empty}</p>
      {/each}
      <div class="add">
        {#if action}
          <button class="btn" type="button" data-action="add-set" onclick={() => change({ then: [...rule.then, action] })}>
            <Icon name="plus" size={13} />{t().rules.steps.set}
          </button>
        {/if}
        <button class="btn" type="button" data-action="add-notify" onclick={() => change({ then: [...rule.then, { kind: "notify", text: "" }] })}>
          <Icon name="plus" size={13} />{t().rules.steps.notify}
        </button>
        <button class="btn" type="button" data-action="add-wait" onclick={() => change({ then: [...rule.then, { kind: "wait", ms: 60_000 }] })}>
          <Icon name="plus" size={13} />{t().rules.steps.wait}
        </button>
      </div>
      {#if !action}<p class="muted none">{t().rules.nothingToSet}</p>{/if}
    {/snippet}
    {@render part(t().rules.then, "check", then)}
  </div>

  <details bind:open={precise}>
    <summary>{t().rules.precisely}</summary>
    <div class="card fields">
      {#if limit}
        <Field label={t().rules.stay} hint={t().rules.stayHint}>
          <Duration ms={limit.for_ms} label={t().rules.stay} onchange={(for_ms) => change({ when: { ...limit, for_ms } })} />
        </Field>
        {#if limited?.type === "number"}
          <Field label={t().rules.slack} hint={t().rules.slackHint}>
            <input
              class="input num"
              type="number"
              min="0"
              step="any"
              value={limit.slack}
              onchange={(e) => change({ when: { ...limit, slack: typed(e.currentTarget, 0) } })}
            />
            <span class="muted">{limited.unit ?? ""}</span>
          </Field>
        {/if}
      {/if}
      <Field label={t().rules.pause} hint={t().rules.pauseHint}>
        <Duration ms={rule.pause_ms} label={t().rules.pause} onchange={(pause_ms) => change({ pause_ms })} />
      </Field>
    </div>
  </details>

  {#if error !== null}<Failure {error} />{/if}
  <footer>
    {#if problem}<p class="muted" role="status">{t().rules.problems[problem]}</p>{/if}
    {#if asking}
      <Confirm yes={t().rules.remove} busy={saving} onyes={() => keep(() => api.deleteRule(rule.id))} onno={() => (asking = false)} />
    {:else}
      {#if rule.id}
        <button class="btn ghost remove" type="button" data-action="delete" onclick={() => (asking = true)}>{t().rules.remove}</button>
      {/if}
      <button class="btn ghost" type="button" data-action="cancel" onclick={close}>{t().common.cancel}</button>
      <button class="btn primary" type="submit" disabled={saving || problem !== null}>{t().common.save}</button>
    {/if}
  </footer>
</form>

<style>
  .back {
    margin: 0 0 8px -12px;
    color: var(--text-2);
  }
  h1 {
    font-size: 22px;
    letter-spacing: -0.01em;
  }
  h1 + p {
    margin: 4px 0 0;
  }
  .ideas {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 10px;
  }
  .ideas [aria-pressed="true"] {
    border-color: transparent;
    background: var(--accent-weak);
  }
  .name {
    width: min(340px, 42vw);
    text-overflow: ellipsis;
  }
  .parts {
    display: flex;
    flex-direction: column;
    gap: 14px;
  }
  .part {
    position: relative;
    padding: 14px 16px 16px;
  }
  /* The thread from one part to the next. */
  .part + :global(.part)::before {
    content: "";
    position: absolute;
    bottom: 100%;
    left: 29px;
    width: 2px;
    height: 14px;
    background: var(--border-strong);
  }
  h2 {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 12px;
    font-size: 15px;
  }
  .badge {
    display: grid;
    place-items: center;
    width: 28px;
    height: 28px;
    border-radius: 8px;
    background: var(--accent-weak);
    color: var(--accent);
  }
  .row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .row + .row {
    margin-top: 10px;
    padding-top: 10px;
    border-top: 1px solid var(--border);
  }
  .row :global(.select) {
    max-width: 100%;
  }
  .end {
    display: inline-flex;
    margin-left: auto;
  }
  .up {
    transform: rotate(180deg);
  }
  .none {
    margin: 0;
  }
  .add {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    margin-top: 12px;
  }
  .add + .none {
    margin-top: 10px;
    font-size: 12.5px;
  }
  details {
    padding: 0 4px;
  }
  summary {
    width: fit-content;
    border-radius: 4px;
    color: var(--text-2);
    font-weight: 500;
    cursor: pointer;
  }
  .fields {
    margin: 10px -4px 0;
  }
  .fields > :global(* + *) {
    border-top: 1px solid var(--border);
  }
  footer {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 8px;
  }
  footer p {
    flex: 1 1 260px;
    margin: 0;
  }
  .remove {
    margin-right: auto;
    color: var(--critical-text);
  }
</style>
