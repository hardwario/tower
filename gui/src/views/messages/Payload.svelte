<script lang="ts">
  // A payload with its JSON highlighted (json-tokens.ts): text nodes only, never HTML, so a payload
  // from the network cannot inject markup.
  import { tokens } from "../../lib/json-tokens";

  let { text }: { text: string } = $props();

  const parts = $derived(tokens(text));
</script>

{#each parts as part, i (i)}<span class={part.kind}>{part.text}</span>{/each}

<style>
  .key {
    color: var(--series);
  }
  .string {
    color: var(--good-text);
  }
  .number,
  .literal {
    color: var(--warning-text);
  }
  .punct {
    color: var(--text-muted);
  }
</style>
