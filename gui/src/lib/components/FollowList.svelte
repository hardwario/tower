<script lang="ts" generics="T extends { seq: number }">
  // A list that grows at its end (the messages, a board's log): it follows the newest row until the user
  // scrolls up, and then holds still, however much comes below.
  import { tick, untrack, type Snippet } from "svelte";
  import Icon from "./Icon.svelte";

  /** Rows drawn at most while it follows; while it holds, as many again may come below. */
  const MAX = 500;

  let {
    items,
    row,
    label,
    newBelow,
    follow = $bindable(true),
  }: {
    items: T[];
    row: Snippet<[T]>;
    label: string;
    /** What the button to the newest rows says about so many. */
    newBelow: (n: number) => string;
    follow?: boolean;
  } = $props();

  let box = $state<HTMLDivElement>();
  /** The first and the last row there were when it stopped following. */
  let held = $state.raw<{ first: number; last: number } | null>(null);

  $effect.pre(() => {
    if (follow) {
      held = null;
      return;
    }
    held = untrack(() => {
      const shown = items.slice(-MAX);
      return { first: shown[0]?.seq ?? 0, last: shown.at(-1)?.seq ?? 0 };
    });
  });

  const shown = $derived.by(() => {
    const from = held ? items.findIndex((i) => i.seq >= (held?.first ?? 0)) : -1;
    return from < 0 ? items.slice(-MAX) : items.slice(from, from + 2 * MAX);
  });
  const unseen = $derived(held ? items.filter((i) => i.seq > (held?.last ?? 0)).length : 0);

  $effect(() => {
    // Every new row, and following again, scrolls to the end.
    if (!follow || !box || !shown.length) return;
    const el = box;
    void tick().then(() => (el.scrollTop = el.scrollHeight));
  });

  function onscroll() {
    if (box) follow = box.scrollHeight - box.scrollTop - box.clientHeight < 24;
  }
</script>

<div class="follow">
  <!-- svelte-ignore a11y_no_noninteractive_tabindex (a list that scrolls is read with the arrow keys) -->
  <div class="list" role="log" aria-label={label} aria-live="off" tabindex="0" bind:this={box} {onscroll}>
    {#each shown as item (item.seq)}{@render row(item)}{/each}
  </div>
  {#if unseen}
    <button class="btn newer" type="button" data-action="newest" onclick={() => (follow = true)}>
      <Icon name="chevron" size={14} />{newBelow(unseen)}
    </button>
  {/if}
</div>

<style>
  .follow {
    position: relative;
    display: flex;
    flex: 1;
    min-height: 0;
  }
  .list {
    flex: 1;
    min-width: 0;
    overflow-y: auto;
  }
  .list:focus-visible {
    outline-offset: -2px;
  }
  .newer {
    position: absolute;
    bottom: 12px;
    left: 50%;
    transform: translateX(-50%);
    box-shadow: 0 2px 8px rgba(20, 20, 30, 0.18);
  }
</style>
