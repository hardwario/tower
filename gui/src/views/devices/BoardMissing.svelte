<script lang="ts">
  // Why a board may not be in the list, and what helps.
  import { t } from "../../lib/i18n/index.svelte";

  let { open = false }: { open?: boolean } = $props();
</script>

<details {open}>
  <summary>{t().devices.missing}</summary>
  <ul>
    {#each t().devices.missingHelp as help (help)}<li>{help}</li>{/each}
  </ul>
</details>

<style>
  details {
    color: var(--text-2);
  }
  summary {
    width: fit-content;
    border-radius: 4px;
    font-weight: 500;
    cursor: pointer;
  }
  ul {
    max-width: 76ch;
    margin: 8px 0 0;
    padding-left: 20px;
  }
  li + li {
    margin-top: 4px;
  }
</style>
