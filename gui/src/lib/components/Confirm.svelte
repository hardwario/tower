<script lang="ts">
  // The two answers to "really?", in place of the button that asked. The keyboard starts on the one that
  // changes nothing, and Escape is it.
  import { t } from "../i18n/index.svelte";

  let {
    yes,
    busy = false,
    harmless = false,
    onyes,
    onno,
  }: {
    /** What is about to happen: "Remove". */
    yes: string;
    busy?: boolean;
    /** Nothing is lost by it. */
    harmless?: boolean;
    onyes: () => void;
    onno: () => void;
  } = $props();

  const focus = (el: HTMLButtonElement) => el.focus();

  function onkeydown(e: KeyboardEvent) {
    if (e.key !== "Escape") return;
    e.preventDefault();
    onno();
  }
</script>

<span class="confirm">
  <button class={["btn", harmless ? "primary" : "danger"]} type="button" data-action="yes" disabled={busy} {onkeydown} onclick={onyes}>{yes}</button>
  <button class="btn ghost" type="button" data-action="no" disabled={busy} {@attach focus} {onkeydown} onclick={onno}>
    {t().common.cancel}
  </button>
</span>

<style>
  .confirm {
    display: inline-flex;
    gap: 4px;
  }
</style>
