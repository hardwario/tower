<script lang="ts" generics="T extends string">
  // The parts of a page, one shown at a time. One Tab stop; the arrow keys move.
  let {
    tabs,
    value,
    label,
    onchange,
  }: { tabs: { key: T; label: string; badge?: number }[]; value: T; label: string; onchange: (key: T) => void } = $props();

  let list: HTMLDivElement;

  function onkeydown(e: KeyboardEvent) {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[e.key];
    if (step === undefined) return;
    e.preventDefault();
    const at = tabs.findIndex((x) => x.key === value);
    onchange(tabs[(at + step + tabs.length) % tabs.length].key);
    queueMicrotask(() => list.querySelector<HTMLButtonElement>('[aria-selected="true"]')?.focus());
  }
</script>

<div class="tabs" role="tablist" aria-label={label} tabindex="-1" bind:this={list} {onkeydown}>
  {#each tabs as x (x.key)}
    <button
      type="button"
      role="tab"
      data-tab-key={x.key}
      aria-selected={x.key === value}
      tabindex={x.key === value ? 0 : -1}
      onclick={() => onchange(x.key)}
    >
      {x.label}{#if x.badge}<span class="badge">{x.badge}</span>{/if}
    </button>
  {/each}
</div>

<style>
  .tabs {
    display: flex;
    gap: 22px;
    border-bottom: 1px solid var(--border);
  }
  button {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: -1px;
    padding: 8px 1px 9px;
    border: none;
    border-bottom: 2px solid transparent;
    background: none;
    color: var(--text-2);
    font-weight: 500;
    white-space: nowrap;
    cursor: pointer;
  }
  button:hover {
    color: var(--text);
  }
  button[aria-selected="true"] {
    border-color: var(--accent);
    color: var(--text);
  }
  .badge {
    min-width: 17px;
    height: 17px;
    padding: 0 5px;
    border-radius: 9px;
    background: var(--hover);
    font-size: 11px;
    line-height: 17px;
    text-align: center;
  }
</style>
