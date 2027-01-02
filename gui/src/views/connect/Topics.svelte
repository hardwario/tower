<script lang="ts">
  // Where a node's values are, and where to send one: for somebody who writes a program or a dashboard.
  import CopyButton from "../../lib/components/CopyButton.svelte";
  import Field from "../../lib/components/Field.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import Section from "../../lib/components/Section.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import type { IconName } from "../../lib/icons";
  import { live } from "../../lib/live.svelte";
  import { propIcon, propName } from "../../lib/props";
  import { topicsOf, type Described } from "../../lib/topics";

  let { nodes }: { nodes: Described[] } = $props();

  let chosen = $state<string | null>(null);
  const node = $derived(nodes.find((n) => n.addr === chosen) ?? nodes[0]);
  const topics = $derived(topicsOf(live.prefix, node));
</script>

{#snippet line(topic: string, icon: IconName, says: string)}
  <span class="line">
    <span class="way" title={says}><Icon name={icon} size={13} /><span class="sr">{says}</span></span>
    <code>{topic}</code>
    <CopyButton text={topic} />
  </span>
{/snippet}

<Section title={t().connect.topics} description={t().connect.topicsBody}>
  <Field label={t().connect.node}>
    <select class="select" value={node.addr} onchange={(e) => (chosen = e.currentTarget.value)}>
      {#each nodes as n (n.addr)}<option value={n.addr}>{n.name}</option>{/each}
    </select>
  </Field>
  <ul>
    {#each topics as topic (topic.prop.name)}
      <li>
        <span class="name"><Icon name={propIcon(topic.prop.name)} size={15} />{propName(t(), topic.prop.name)}</span>
        <span class="lines">
          {@render line(topic.says, "arrow-out", t().connect.publishes)}
          {#if topic.takes}
            {@render line(topic.takes.topic, "arrow-in", t().connect.takes)}
            <span class="muted small">{t().connect.example} <code>{topic.takes.example}</code></span>
          {/if}
        </span>
      </li>
    {/each}
  </ul>
</Section>

<style>
  ul {
    margin: 0;
    padding: 4px 0;
    list-style: none;
  }
  li {
    display: flex;
    align-items: flex-start;
    gap: 6px 14px;
    padding: 7px 10px 7px 16px;
  }
  .name {
    display: flex;
    flex: none;
    gap: 8px;
    width: 215px;
    padding: 3px 0;
  }
  .name :global(svg) {
    margin-top: 2px;
  }
  .name :global(svg),
  .way {
    flex: none;
    color: var(--text-muted);
  }
  .lines {
    display: flex;
    flex: 1;
    flex-direction: column;
    min-width: 0;
  }
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .way {
    display: flex;
  }
  .line code {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  .small {
    padding-left: 21px;
  }
  @media (max-width: 860px) {
    li {
      flex-direction: column;
    }
    .lines {
      align-self: stretch;
    }
  }
</style>
