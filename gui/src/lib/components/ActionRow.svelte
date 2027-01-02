<script lang="ts">
  // Something to do that is not done by accident: what it means, and a button that asks once more.
  import { tick } from "svelte";
  import type { IconName } from "../icons";
  import Confirm from "./Confirm.svelte";
  import Failure from "./Failure.svelte";
  import Icon from "./Icon.svelte";

  let {
    title,
    body,
    button,
    icon,
    action,
    confirm,
    danger = false,
    disabled = false,
    done,
    run,
  }: {
    title: string;
    body: string;
    button: string;
    icon: IconName;
    /** `data-action` of the button. */
    action: string;
    /** The question; without one, a click does it. */
    confirm?: string;
    danger?: boolean;
    disabled?: boolean;
    /** What it says once it is done. */
    done?: string;
    run: () => unknown;
  } = $props();

  let step = $state<"idle" | "asking" | "busy" | "done">("idle");
  let error = $state.raw<unknown>(null);
  let opener = $state<HTMLButtonElement>();

  async function go() {
    step = "busy";
    error = null;
    try {
      await run();
      step = "done";
    } catch (e) {
      error = e;
      step = "idle";
    }
  }

  function cancel() {
    step = "idle";
    void tick().then(() => opener?.focus());
  }
</script>

<div class="action">
  <div class="text">
    <div class="title">{title}</div>
    <p class="muted">{step === "asking" && confirm ? confirm : body}</p>
    {#if step === "done" && done}<p role="status" class="done"><Icon name="check" size={13} />{done}</p>{/if}
    {#if error !== null}<Failure {error} />{/if}
  </div>
  {#if step === "asking"}
    <Confirm yes={button} onyes={go} onno={cancel} />
  {:else}
    <button
      bind:this={opener}
      class={["btn", { warn: danger }]}
      type="button"
      data-action={action}
      disabled={disabled || step === "busy"}
      onclick={() => {
        error = null;
        if (confirm) step = "asking";
        else void go();
      }}
    >
      <Icon name={step === "busy" ? "loader" : icon} size={14} />{button}
    </button>
  {/if}
</div>

<style>
  .action {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    justify-content: space-between;
    gap: 8px 20px;
    padding: 12px 16px;
  }
  .text {
    flex: 1 1 260px;
    min-width: 0;
  }
  .title {
    font-weight: 500;
  }
  p {
    margin: 1px 0 0;
    font-size: 12.5px;
  }
  .done {
    display: flex;
    align-items: center;
    gap: 5px;
    color: var(--good-text);
  }
  .warn {
    color: var(--critical-text);
  }
</style>
