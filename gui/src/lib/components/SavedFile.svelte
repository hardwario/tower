<script lang="ts">
  // How an export ended: the file it wrote, or why there is none.
  import { api } from "../api";
  import { plural, t } from "../i18n/index.svelte";
  import { notices } from "../notices.svelte";
  import type { Exported } from "../types";
  import Failure from "./Failure.svelte";
  import Icon from "./Icon.svelte";

  let { file, error, onclose }: { file: Exported | null; error: unknown; onclose: () => void } = $props();
</script>

{#if file || error !== null}
  <div class="card saved" role="status">
    {#if file}
      <span class="ok"><Icon name="check" size={15} /></span>
      <span class="path">{plural(t().common.saved, file.lines)} <span class="mono">{file.path}</span></span>
      <button class="btn" type="button" data-action="open-folder" onclick={() => api.openFolder("downloads").catch(notices.failed)}>{t().common.showInFolder}</button>
    {:else}
      <div class="path"><Failure {error} /></div>
    {/if}
    <button class="btn ghost icon" type="button" aria-label={t().common.close} onclick={onclose}><Icon name="close" size={14} /></button>
  </div>
{/if}

<style>
  .saved {
    display: flex;
    align-items: center;
    flex: none;
    gap: 10px;
    padding: 8px 8px 8px 14px;
  }
  .ok {
    display: flex;
    flex: none;
    color: var(--good-text);
  }
  .path {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
</style>
