<script lang="ts">
  // A password that is stored and never shown: a new one is written over it, or it is removed.
  import { untrack } from "svelte";
  import { t } from "../i18n/index.svelte";
  import type { Secret } from "../types";

  let { value, label, onchange }: { value: Secret; label: string; onchange: (v: Secret) => void } = $props();

  /** Whether one was stored when this was shown: what an emptied field goes back to. */
  const stored = untrack(() => value === true);
</script>

<input
  class="input"
  type="password"
  autocomplete="new-password"
  aria-label={label}
  value={typeof value === "string" ? value : ""}
  placeholder={value === true ? t().settings.secretStored : ""}
  oninput={(e) => onchange(e.currentTarget.value || stored)}
/>
{#if value === true}
  <button class="btn ghost" type="button" onclick={() => onchange("")}>{t().common.remove}</button>
{/if}

<style>
  .input {
    width: 230px;
  }
</style>
