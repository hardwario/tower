<script lang="ts">
  // The notices over the page, in its corner; each goes away by itself.
  import { prefersReducedMotion } from "svelte/motion";
  import { fly } from "svelte/transition";
  import { t } from "../i18n/index.svelte";
  import { notices } from "../notices.svelte";
  import Icon from "./Icon.svelte";
</script>

<div class="notices" role="status" aria-live="polite">
  {#each notices.shown as notice (notice.id)}
    <div class="notice" transition:fly={{ x: 24, duration: prefersReducedMotion.current ? 0 : 160 }}>
      <span class="sign"><Icon name={notice.icon} size={16} /></span>
      <button
        class="text"
        type="button"
        onclick={() => {
          notice.open?.();
          notices.dismiss(notice.id);
        }}
      >
        <strong>{notice.title}</strong>
        {#if notice.body}<span class="muted">{notice.body}</span>{/if}
      </button>
      <button class="btn ghost icon" type="button" aria-label={t().common.close} onclick={() => notices.dismiss(notice.id)}>
        <Icon name="close" size={14} />
      </button>
    </div>
  {/each}
</div>

<style>
  .notices {
    position: fixed;
    right: 18px;
    bottom: 18px;
    z-index: 30;
    display: flex;
    flex-direction: column;
    gap: 8px;
    width: min(360px, calc(100vw - 100px));
    pointer-events: none;
  }
  .notice {
    display: flex;
    align-items: flex-start;
    gap: 10px;
    padding: 12px 10px 12px 14px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius);
    background: var(--surface);
    box-shadow: 0 8px 28px rgba(10, 10, 20, 0.18);
    pointer-events: auto;
  }
  .sign {
    display: flex;
    padding-top: 2px;
    color: var(--accent);
  }
  .btn {
    margin: -4px 0;
  }
  .text {
    display: flex;
    flex: 1;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
    padding: 0;
    border: none;
    border-radius: 4px;
    background: none;
    overflow-wrap: anywhere;
    text-align: left;
    cursor: pointer;
  }
  .text .muted {
    font-size: 13px;
  }
</style>
