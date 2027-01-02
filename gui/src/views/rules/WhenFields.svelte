<script lang="ts">
  // What starts a rule.
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { eventText } from "../../lib/props";
  import { comparisonOf, propAt, timeTrigger, triggerOf, watched } from "../../lib/rules";
  import type { Prop, PropTable, RuleValue, Trigger } from "../../lib/types";
  import Compare from "./Compare.svelte";
  import Duration from "./Duration.svelte";
  import RefPick from "./RefPick.svelte";
  import Times from "./Times.svelte";

  let { when, onchange }: { when: Trigger; onchange: (when: Trigger) => void } = $props();

  const TIMES = [1, 2, 3, 4, 5, 10];
  /** More values than this are a number to count, not a choice. */
  const CHOICES = 10;

  function offers(table: PropTable | undefined) {
    const { events, values } = watched(table);
    return [
      { label: t().rules.groups.events, props: events },
      { label: t().rules.groups.values, props: values },
    ];
  }

  /** Which of its values an event can be asked for. */
  function choices(prop: Prop): RuleValue[] {
    if (prop.names) return prop.names;
    const [min, max] = [prop.min ?? 0, prop.max ?? Infinity];
    return max - min > CHOICES ? [] : Array.from({ length: max - min + 1 }, (_, i) => min + i);
  }

  function compare(how: string, value: RuleValue | null) {
    if (when.kind !== "becomes" && when.kind !== "changes") return;
    const { addr, prop: name } = when;
    const prop = propAt(live, when);
    if (!prop) return;
    if (how === "changes") return onchange({ kind: "changes", addr, prop: name });
    const was = when.kind === "becomes" ? when : undefined;
    const fresh = comparisonOf(addr, prop);
    const begun = triggerOf(addr, prop);
    onchange({
      kind: "becomes",
      addr,
      prop: name,
      op: how as typeof fresh.op,
      value: value ?? fresh.value,
      slack: was?.slack ?? (begun.kind === "becomes" ? begun.slack : 0),
      for_ms: was?.for_ms ?? 0,
    });
  }
</script>

<RefPick
  addr={when.kind === "time" ? null : when.addr}
  prop={"prop" in when ? when.prop : null}
  {offers}
  time={t().rules.time}
  silence={t().rules.silent}
  onpick={(addr, prop) => onchange(triggerOf(addr, prop))}
  ontime={() => onchange(timeTrigger())}
  onsilence={(addr) => onchange({ kind: "silent", addr })}
/>

{#if when.kind === "time"}
  <Times
    times={[{ word: t().rules.at, at: when.at }]}
    days={when.days}
    onchange={([at], days) => onchange({ kind: "time", at, days })}
  />
{:else if when.kind === "becomes" || when.kind === "changes"}
  <Compare
    of={when}
    how={when.kind === "becomes" ? when.op : "changes"}
    value={when.kind === "becomes" ? when.value : null}
    words={t().rules.rises}
    onchange={compare}
  />
{:else if when.kind === "event"}
  {const prop = $derived(propAt(live, when))}
  {const values = $derived(prop ? choices(prop) : [])}
  {#if values.length}
    <select
      class="select"
      aria-label={t().rules.event}
      value={String(values.indexOf(when.value ?? ""))}
      onchange={(e) => onchange({ ...when, value: values[Number(e.currentTarget.value)] ?? null })}
    >
      {#each values as value, i (i)}<option value={String(i)}>{eventText(t(), when.prop, value)}</option>{/each}
      <option value="-1">{t().rules.anyEvent}</option>
    </select>
  {/if}
  <select
    class="select"
    aria-label={t().rules.times}
    value={String(when.times)}
    onchange={(e) => {
      const times = Number(e.currentTarget.value);
      // Two clicks are a second apart, motion is not.
      const within_ms = times === 1 ? 0 : when.within_ms || (values.length ? 2000 : 60_000);
      onchange({ ...when, times, within_ms });
    }}
  >
    {#each [...new Set([...TIMES, when.times])] as n (n)}<option value={String(n)}>{n === 1 ? t().rules.once : `${n}×`}</option>{/each}
  </select>
  {#if when.times > 1}
    <span>{t().rules.within}</span>
    <Duration ms={when.within_ms} label={t().rules.within} onchange={(within_ms) => onchange({ ...when, within_ms })} />
  {/if}
{/if}
