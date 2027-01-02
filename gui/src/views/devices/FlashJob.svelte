<script lang="ts">
  // A flash under way, and how it ended: what comes next (a node that is not paired here goes on to cable
  // pairing), or why it failed and what to do.
  import type { Job } from "../../lib/boards.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { fileSize } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import type { FlashStep } from "../../lib/types";

  let {
    job,
    kept,
    onpair,
    onclose,
    onretry,
  }: {
    job: Extract<Job, { kind: "flash" }>;
    /** What the board still has: a node its pairing, the gateway its nodes. */
    kept: string | null;
    /** Pair it by cable; only when that is possible. */
    onpair?: () => void;
    onclose: () => void;
    onretry: () => void;
  } = $props();

  const percent = $derived(Math.round(job.fraction * 100));
  const image = $derived(t().devices.images[job.image.firmware]?.name ?? job.image.firmware);

  function phase(step: FlashStep | null): string {
    const m = t().devices.phases;
    if (!step) return m.preparing;
    return step.phase === "connecting" ? fill(m.connecting, { attempt: step.attempt, of: step.of }) : m[step.phase];
  }
</script>

<div class="job" data-step={job.state}>
  {#if job.state === "running"}
    <div class="row">
      <strong>{fill(t().devices.flashing, { image })}</strong>
      <span class="muted tabular">{percent} %</span>
    </div>
    <div
      class="bar"
      role="progressbar"
      aria-label={fill(t().devices.flashing, { image })}
      aria-valuemin="0"
      aria-valuemax="100"
      aria-valuenow={percent}
    >
      <span style:width="{job.fraction * 100}%"></span>
    </div>
    <p class="muted small">{phase(job.step)} · {t().devices.keepPlugged}</p>
  {:else if job.state === "done"}
    <div class="end">
      <div class="text">
        <p class="ok" role="status"><Icon name="check" size={16} />{fill(t().devices.done, { image })}</p>
        <p class="muted small">
          {kept ? `${kept} ` : onpair ? `${t().devices.doneNode} ` : ""}{fill(t().devices.doneDetail, {
            size: fileSize(job.image.size),
            s: job.seconds,
          })}
        </p>
      </div>
      <button class={["btn", { ghost: onpair && !kept }]} type="button" data-action="close" onclick={onclose}>
        {t().devices.close}
      </button>
      {#if onpair && !kept}
        <button class="btn primary" type="button" data-action="pair-next" onclick={onpair}>
          <Icon name="link" size={14} />{t().devices.pairNow}
        </button>
      {/if}
    </div>
  {:else}
    <p class="failed"><Icon name="warning" size={15} />{fill(t().devices.failedTitle, { image })}</p>
    <Failure error={job.error} />
    <div class="end">
      <span class="text"></span>
      <button class="btn ghost" type="button" data-action="close" onclick={onclose}>{t().devices.close}</button>
      <button class="btn" type="button" data-action="retry" onclick={onretry}>{t().devices.retry}</button>
    </div>
  {/if}
</div>

<style>
  .job {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  p {
    margin: 0;
  }
  .row {
    display: flex;
    justify-content: space-between;
    gap: 12px;
  }
  strong {
    font-weight: 600;
  }
  .bar {
    height: 8px;
    overflow: hidden;
    border-radius: 4px;
    background: var(--hover);
  }
  .bar span {
    display: block;
    height: 100%;
    border-radius: 4px;
    background: var(--accent);
    transition: width 0.2s linear;
  }
  .end {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
  }
  .text {
    flex: 1 1 260px;
  }
  .ok,
  .failed {
    display: flex;
    align-items: center;
    gap: 7px;
    font-weight: 600;
  }
  .ok :global(svg) {
    color: var(--good);
  }
  .failed {
    color: var(--critical-text);
  }
</style>
