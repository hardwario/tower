<script lang="ts">
  // The settings that a node keeps in its own memory: those of its application first, then what every node
  // has.
  import PropRow from "../../lib/components/PropRow.svelte";
  import { remaining } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { confirmsWithin } from "../../lib/pending.svelte";
  import { grouped, settingGroups } from "../../lib/props";
  import type { Node } from "../../lib/types";

  let { node }: { node: Node } = $props();

  const table = $derived(live.tableOf(node));
  const groups = $derived(table ? settingGroups(grouped(table).settings) : []);
</script>

{#if !table}
  <div class="card empty"><p>{t().node.noTable}</p></div>
{:else}
  <p class="muted intro">
    {node.class === "listening"
      ? t().node.settingsListening
      : fill(t().node.settingsSleeping, { time: remaining(t(), confirmsWithin(node)) })}
  </p>
  {#each groups as group (group.key)}
    <section>
      <h2>{t().node.settingGroups[group.key]}</h2>
      <div class="card rows">
        {#each group.props as p (p.name)}<PropRow {node} prop={p} />{/each}
      </div>
    </section>
  {/each}
{/if}

<style>
  .intro {
    max-width: 72ch;
    margin: 0;
  }
  section {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  h2 {
    padding: 0 4px;
    font-size: 13px;
    color: var(--text-2);
  }
  .rows > :global(* + *) {
    border-top: 1px solid var(--border);
  }
</style>
