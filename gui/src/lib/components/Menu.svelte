<script lang="ts" module>
  import type { IconName } from "../icons";
  export interface MenuItem {
    label: string;
    icon: IconName;
    /** `data-action` of the item. */
    action: string;
    disabled?: boolean;
    danger?: boolean;
    onclick: () => void;
  }
</script>

<script lang="ts">
  // What is done to something now and then, behind three dots. The arrow keys walk through it, Escape and a
  // click elsewhere close it.
  import { t } from "../i18n/index.svelte";
  import Icon from "./Icon.svelte";

  let {
    items,
    label,
    button: face,
  }: { items: MenuItem[]; label?: string; /** A button with words in place of the dots. */ button?: { icon: IconName; text: string } } = $props();

  let open = $state(false);
  let root: HTMLElement;
  let button: HTMLButtonElement;

  const choices = () => [...root.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not(:disabled)')];

  function close(back = true) {
    open = false;
    if (back) button.focus();
  }

  function onkeydown(e: KeyboardEvent) {
    if (!open) return;
    const all = choices();
    const at = all.indexOf(document.activeElement as HTMLButtonElement);
    const to = { ArrowDown: at + 1, ArrowUp: at - 1, Home: 0, End: -1 }[e.key];
    if (to !== undefined) all.at(to % all.length)?.focus();
    else if (e.key === "Escape") close();
    else return;
    e.preventDefault();
    e.stopPropagation();
  }

  /** The list opens with its first choice ready for the keyboard. */
  function first(el: HTMLElement) {
    el.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus({ preventScroll: true });
  }
</script>

<svelte:window onpointerdown={(e) => open && !root.contains(e.target as Node) && close(false)} />

<!-- svelte-ignore a11y_no_static_element_interactions (the keys of the menu inside) -->
<span class="menu" bind:this={root} {onkeydown}>
  <button
    bind:this={button}
    class={["btn", !face && "ghost icon"]}
    type="button"
    aria-haspopup="menu"
    aria-expanded={open}
    aria-label={face ? undefined : (label ?? t().common.more)}
    title={face ? undefined : (label ?? t().common.more)}
    onclick={() => (open = !open)}
  >
    {#if face}<Icon name={face.icon} size={14} />{face.text}{:else}<Icon name="more" size={18} />{/if}
  </button>
  {#if open}
    <div class="list" role="menu" {@attach first}>
      {#each items as item (item.action)}
        <button
          type="button"
          role="menuitem"
          tabindex="-1"
          data-action={item.action}
          class={{ danger: item.danger }}
          disabled={item.disabled}
          onclick={() => {
            close();
            item.onclick();
          }}
        >
          <Icon name={item.icon} size={15} />{item.label}
        </button>
      {/each}
    </div>
  {/if}
</span>

<style>
  .menu {
    position: relative;
    display: inline-flex;
  }
  .list {
    position: absolute;
    top: calc(100% + 4px);
    right: 0;
    z-index: 10;
    display: flex;
    flex-direction: column;
    min-width: 190px;
    padding: 4px;
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-sm);
    background: var(--surface);
    box-shadow: 0 6px 24px rgba(10, 10, 20, 0.16);
  }
  .list button {
    display: flex;
    align-items: center;
    gap: 9px;
    height: 32px;
    padding: 0 10px;
    border: none;
    border-radius: 6px;
    background: transparent;
    text-align: left;
    white-space: nowrap;
    cursor: pointer;
  }
  .list button:hover:not(:disabled),
  .list button:focus-visible {
    outline: none;
    background: var(--hover);
  }
  .list button:disabled {
    opacity: 0.45;
    cursor: default;
  }
  .list .danger {
    color: var(--critical-text);
  }
</style>
