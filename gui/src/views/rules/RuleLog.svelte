<script lang="ts">
  // What the rules did, the newest first, since the app started.
  import Icon from "../../lib/components/Icon.svelte";
  import { ago, exactTime, explain } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import type { IconName } from "../../lib/icons";
  import { live } from "../../lib/live.svelte";
  import { asText, happened, ifSaid, ruleName, thenSaid, whenSaid } from "../../lib/rules";
  import { rules } from "../../lib/rules.svelte";
  import type { RuleLine } from "../../lib/types";

  const PAGE = 12;
  let shown = $state(PAGE);

  interface Entry {
    icon: IconName;
    tone?: "bad" | "quiet";
    text: string;
  }

  function entry(line: RuleLine): Entry {
    const { rule } = line;
    switch (line.what) {
      case "started": {
        if (line.ended === "done") return { icon: "play", text: asText(whenSaid(t(), live, rule.when)) };
        const condition = line.ended === "only_if" ? rule.only_if[line.condition] : undefined;
        const text = condition && fill(t().rules.leftOut, { condition: asText(ifSaid(t(), live, condition)) });
        return { icon: "minus", tone: "quiet", text: text ?? t().rules.tooSoon };
      }
      case "set": {
        const said = thenSaid(t(), live, { kind: "set", addr: line.addr, prop: line.prop, to: { value: line.value } });
        return { icon: said.icon, text: asText(said) };
      }
      case "not_set":
        return { icon: "warning", tone: "bad", text: explain(t(), line.error) };
      case "notify": {
        const text = line.text || happened(t(), live, rule.when, line.value);
        return { icon: "bell", text: fill(t().rules.told, { text }) };
      }
    }
  }

  const lines = $derived(rules.feed.items.slice(-shown).reverse());
</script>

{#if !lines.length}
  <p class="muted">{t().rules.logEmpty}</p>
{:else}
  <ul>
    {#each lines as line (line.seq)}
      {const { icon, tone, text } = $derived(entry(line))}
      <li class={tone}>
        <span class="icon"><Icon name={icon} size={14} /></span>
        <span class="what">
          <span class="rule">{ruleName(t(), live, line.rule)}</span>
          {#if text}<span>{text}</span>{/if}
        </span>
        <time class="muted tabular" title={exactTime(line.ts_ms / 1000)}>{ago(t(), line.ts_ms / 1000, live.nowMs)}</time>
      </li>
    {/each}
  </ul>
  {#if rules.feed.items.length > shown}
    <button class="btn ghost" type="button" data-action="older" onclick={() => (shown += 4 * PAGE)}>{t().node.older}</button>
  {/if}
{/if}

<style>
  ul {
    margin: 0;
    padding: 4px 0;
    list-style: none;
  }
  li {
    display: flex;
    align-items: baseline;
    gap: 10px;
    padding: 6px 16px;
  }
  .icon {
    display: flex;
    align-self: center;
    color: var(--text-muted);
  }
  .bad .icon {
    color: var(--critical-text);
  }
  .what {
    display: flex;
    flex: 1;
    flex-wrap: wrap;
    gap: 0 10px;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .rule {
    overflow: hidden;
    max-width: 100%;
    color: var(--text-muted);
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .quiet {
    color: var(--text-muted);
  }
  time {
    font-size: 12.5px;
    white-space: nowrap;
  }
  p {
    margin: 0;
    padding: 14px 16px;
  }
  .btn {
    margin: 0 10px 10px;
  }
</style>
