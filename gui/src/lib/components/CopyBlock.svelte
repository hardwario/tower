<script lang="ts">
  // A text to use elsewhere (a command, a configuration), with a button that copies it.
  import CopyButton from "./CopyButton.svelte";

  let {
    label,
    text,
    from,
    tall = false,
  }: {
    label?: string;
    text: string;
    /** What is copied in place of the text, which leaves a secret out. */
    from?: () => Promise<string>;
    /** Many lines: a part of them shows, the rest scrolls. */
    tall?: boolean;
  } = $props();
</script>

<div class="block">
  {#if label}<div class="label muted">{label}</div>{/if}
  <div class="row">
    <!-- svelte-ignore a11y_no_noninteractive_tabindex (a tall one is scrolled with the keys) -->
    <pre class={["mono", { tall }]} tabindex={tall ? 0 : undefined}>{text}</pre>
    <CopyButton {text} {from} {label} />
  </div>
</div>

<style>
  .block {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .label {
    font-size: 12.5px;
  }
  .row {
    display: flex;
    align-items: flex-start;
    gap: 6px;
  }
  pre {
    flex: 1;
    min-width: 0;
    margin: 0;
    padding: 7px 10px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    -webkit-user-select: text;
    user-select: text;
  }
  .tall {
    overflow: auto;
    white-space: pre;
    max-height: 320px;
  }
</style>
