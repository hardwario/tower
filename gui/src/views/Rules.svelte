<script lang="ts">
  // The Rules page (docs/gui/design.md, *Rules*): what happens by itself. The list, the form of one rule, and
  // what they did.
  import Icon from "../lib/components/Icon.svelte";
  import PageHead from "../lib/components/PageHead.svelte";
  import Section from "../lib/components/Section.svelte";
  import { t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import { ideas, newRule } from "../lib/rules";
  import { rules } from "../lib/rules.svelte";
  import RuleCard from "./rules/RuleCard.svelte";
  import RuleForm from "./rules/RuleForm.svelte";
  import RuleLog from "./rules/RuleLog.svelte";

  const suggested = $derived(ideas(t(), live));
  const begin = () => rules.edit(newRule(live));
</script>

{#if rules.draft}
  <RuleForm rule={rules.draft} />
{:else}
  <div class="view">
    <PageHead page="rules" sub={t().rules.subtitle}>
      {#if live.rules.length}
        <button class="btn primary" type="button" data-action="new" onclick={begin}><Icon name="plus" size={14} />{t().rules.add}</button>
      {/if}
    </PageHead>

    {#if live.rules.length}
      <ul>
        {#each live.rules as rule (rule.id)}<RuleCard {rule} />{/each}
      </ul>
      <Section title={t().rules.log}><RuleLog /></Section>
    {:else}
      <div class="card empty">
        <Icon name="rules" size={28} stroke={1.5} />
        <h2>{t().rules.emptyTitle}</h2>
        <p>{t().rules.emptyBody}</p>
        {#if suggested.length}<p class="begin">{t().rules.begin}</p>{:else if !live.nodes.length}<p>{t().rules.noNodes}</p>{/if}
        {#if suggested.length}
          <div class="ideas">
            {#each suggested as { key, icon, rule } (key)}
              <button type="button" data-idea={key} onclick={() => rules.edit(rule)}>
                <span class="icon"><Icon name={icon} size={18} /></span>
                <span><strong>{rule.name}</strong><span class="muted">{t().rules.ideas[key].body}</span></span>
              </button>
            {/each}
          </div>
        {/if}
        <button class={["btn", !suggested.length && "primary"]} type="button" data-action="new" onclick={begin}>
          <Icon name="plus" size={14} />{t().rules.add}
        </button>
      </div>
    {/if}
  </div>
{/if}

<style>
  ul {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .empty {
    gap: 8px;
  }
  .begin {
    margin-top: 10px;
  }
  .ideas {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(250px, 1fr));
    gap: 10px;
    width: min(100%, 640px);
    margin: 4px 0 10px;
  }
  .ideas button {
    display: flex;
    align-items: flex-start;
    gap: 12px;
    padding: 12px 14px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius);
    background: var(--surface);
    color: var(--text);
    text-align: left;
    cursor: pointer;
  }
  .ideas button:hover {
    background: var(--surface-2);
  }
  .ideas button > span:last-child {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .ideas .muted {
    font-size: 12.5px;
  }
  .icon {
    display: flex;
    padding-top: 1px;
    color: var(--accent);
  }
</style>
