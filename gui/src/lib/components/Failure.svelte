<script lang="ts">
  // Why something failed: in the app's words, and below them the details, when the app's words do not have
  // them.
  import { errorMessage } from "../api";
  import { explain } from "../format";
  import { t } from "../i18n/index.svelte";

  let { error }: { error: unknown } = $props();

  const text = $derived(explain(t(), error));
  const details = $derived(errorMessage(error));
</script>

<div role="alert">
  <p class="error">{text}</p>
  {#if !text.includes(details)}<p class="muted small mono">{details}</p>{/if}
</div>

<style>
  p {
    margin: 0;
  }
  .mono {
    margin-top: 4px;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
</style>
