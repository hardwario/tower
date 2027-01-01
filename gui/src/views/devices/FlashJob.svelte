<script lang="ts">
  // A flash under way, and how it ended: what comes next (a node that is not paired here goes on to cable
  // pairing), or why it failed and what to do.
  import type { Job } from "../../lib/boards.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { kib } from "../../lib/devices";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import type { FlashStep } from "../../lib/types";

  let {
    job,
    paired,
    onpair,
    onclose,
    onretry,
  }: {
    job: Extract<Job, { kind: "flash" }>;
    /** The node is paired with this gateway, as it was before the flash. */
    paired: boolean;
    /** Pair it by cable; only when that is possible. */
    onpair?: () => void;
    onclose: () => void;
    onretry: () => void;
  } = $props();

  const percent = $derived(Math.round(job.fraction * 100));

  function phase(step: FlashStep | null): string {
    const m = t().devices.phases;
    if (!step) return m.preparing;
    switch (step.phase) {
      case "connecting":
        return fill(m.connecting, { attempt: step.attempt, of: step.of });
      default:
        return m[step.phase];
    }
  }
</script>

<div class="panel" data-step={job.state}>
  {#if job.state === "running"}
    <div class="row">
      <span>{fill(t().devices.flashing, { image: job.image.name })} <span class="muted">· {phase(job.step)}</span></span>
      <span class="muted tabular">{percent} %</span>
    </div>
    <div
      class="bar"
      role="progressbar"
      aria-label={fill(t().devices.flashing, { image: job.image.name })}
      aria-valuemin="0"
      aria-valuemax="100"
      aria-valuenow={percent}
    >
      <span style:width="{job.fraction * 100}%"></span>
    </div>
    <p class="muted small">{t().devices.keepPlugged}</p>
  {:else if job.state === "done"}
    <p class="ok" role="status">
      <Icon name="check" size={15} />
      {fill(t().devices.done, { image: job.image.name, kb: kib(job.image.size), s: job.seconds })}
    </p>
    {#if paired}
      <p class="muted">{t().devices.doneStillPaired}</p>
    {:else if onpair}
      <p class="muted">{t().devices.doneNode}</p>
    {/if}
    <div class="buttons">
      <button class="btn" type="button" data-action="close" onclick={onclose}>{t().devices.close}</button>
      {#if onpair && !paired}
        <button class="btn primary" type="button" data-action="pair-next" onclick={onpair}>
          <Icon name="link" size={14} />{t().devices.pair}
        </button>
      {/if}
    </div>
  {:else}
    <p class="failed"><Icon name="warning" size={15} />{fill(t().devices.failedTitle, { image: job.image.name })}</p>
    <Failure error={job.error} />
    <div class="buttons">
      <button class="btn ghost" type="button" data-action="close" onclick={onclose}>{t().devices.close}</button>
      <button class="btn" type="button" data-action="retry" onclick={onretry}>{t().devices.retry}</button>
    </div>
  {/if}
</div>

<style>
  .panel {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 14px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    box-shadow: inset 0 0 0 1px var(--border);
  }
  p {
    margin: 0;
  }
  .row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
  }
  .bar {
    height: 8px;
    border-radius: 4px;
    background: var(--border);
    overflow: hidden;
  }
  .bar span {
    display: block;
    height: 100%;
    background: var(--accent);
    transition: width 0.2s ease-out;
  }
  .ok,
  .failed {
    display: flex;
    align-items: center;
    gap: 6px;
    font-weight: 500;
  }
  .ok {
    color: var(--good-text);
  }
  .failed {
    color: var(--critical);
  }
</style>
