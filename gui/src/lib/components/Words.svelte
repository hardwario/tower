<script lang="ts">
  // A sentence of the dictionary, in which what is to be typed is between `backticks`.
  let { text }: { text: string } = $props();
</script>

{#each text.split("`") as part, i (i)}{#if i % 2}<code>{part}</code>{:else}{part}{/if}{/each}

<style>
  code {
    padding: 1px 5px;
    border-radius: 5px;
    background: var(--surface-2);
    color: var(--text-2);
    font-family: var(--mono);
    font-size: 0.93em;
  }
</style>
