<script lang="ts">
  // The head of a page: its name, the way to its chapter of the manual, a line about it, and what can be done
  // on it.
  import type { Snippet } from "svelte";
  import { t } from "../i18n/index.svelte";
  import { nav, type Tab } from "../nav.svelte";
  import Icon from "./Icon.svelte";

  let { page, sub, children }: { page: Tab; sub?: string | Snippet; children?: Snippet } = $props();
</script>

<div class="page-head">
  <div class="what">
    <h1>{t().nav[page]}</h1>
    <button class="btn ghost icon" type="button" data-action="help" aria-label={t().nav.help} title={t().nav.help} onclick={() => nav.openManual(page)}>
      <Icon name="help" size={15} />
    </button>
    {#if typeof sub === "string"}<p class="muted">{sub}</p>{:else if sub}<p class="muted">{@render sub()}</p>{/if}
  </div>
  {#if children}<div class="actions">{@render children()}</div>{/if}
</div>

<style>
  .page-head {
    display: flex;
    align-items: flex-start;
    justify-content: space-between;
    gap: 12px;
  }
  .what {
    display: flex;
    flex: 1 1 200px;
    align-items: center;
    flex-wrap: wrap;
    gap: 0 4px;
    min-width: 0;
  }
  h1 {
    font-size: 22px;
    letter-spacing: -0.01em;
  }
  p {
    display: flex;
    align-items: center;
    flex: 1 0 100%;
    flex-wrap: wrap;
    gap: 0 16px;
    margin: 2px 0 0;
  }
  p :global(.dot) {
    margin-right: 2px;
    vertical-align: 1px;
  }
  .actions {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
  }
</style>
