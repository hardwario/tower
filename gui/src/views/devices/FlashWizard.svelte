<script lang="ts">
  // The flash wizard (docs/gui/design.md, *Devices*, `FlashWizard`): choose an image of the
  // matched set (those for this board, or all), confirm, follow the progress, then done (a node
  // image goes on to cable pairing) or the error with what to do.
  import { onDestroy, onMount } from "svelte";
  import { api, errorMessage, on } from "../../lib/api";
  import Icon from "../../lib/components/Icon.svelte";
  import Toggle from "../../lib/components/Toggle.svelte";
  import { flashFraction, imagesFor, isNodeImage, kib } from "../../lib/devices";
  import { ago, explain } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import type { Described, Device, FirmwareSet, FlashStep } from "../../lib/types";

  let {
    device,
    described,
    onclose,
    ondone,
    onbusy,
  }: {
    device: Device;
    described: Described | null;
    onclose: () => void;
    /** Flashed; `node`: a node's image, to pair next. */
    ondone: (node: boolean) => void;
    onbusy: (busy: boolean) => void;
  } = $props();

  let step = $state<"choose" | "confirm" | "flashing" | "done" | "error">("choose");
  let set = $state<FirmwareSet | null>(null);
  let showAll = $state(false);
  let chosen = $state<string | null>(null);
  let fraction = $state(0);
  let phase = $state<FlashStep | null>(null);
  let startedAt = 0;
  let seconds = $state(0);
  let error = $state<unknown>(null);
  let unlisten: (() => void) | undefined;

  const offered = $derived(set ? imagesFor(set.images, device.board, showAll) : []);
  const image = $derived(set?.images.find((i) => i.name === chosen) ?? null);

  onMount(async () => {
    unlisten = await on("flash-progress", (p) => {
      if (p.port !== device.port || step !== "flashing") return;
      phase = p;
      fraction = Math.max(fraction, flashFraction(p));
    });
    try {
      set = await api.listFirmware();
      const running = described?.state === "tower" ? described.firmware : null;
      const fits = imagesFor(set.images, device.board, false);
      chosen = fits.find((i) => i.name === running)?.name ?? fits[0]?.name ?? null;
    } catch (e) {
      error = e;
      step = "error";
    }
  });
  onDestroy(() => unlisten?.());

  function description(name: string): string {
    const images = t().devices.images;
    return name in images ? images[name as keyof typeof images] : "";
  }

  function phaseText(p: FlashStep | null): string {
    const m = t().devices.phases;
    if (!p) return m.preparing;
    switch (p.phase) {
      case "connecting":
        return fill(m.connecting, { attempt: p.attempt, of: p.of });
      case "identified":
        return m.identified;
      case "erase":
      case "write":
      case "verify":
        return m[p.phase];
      case "starting":
        return m.starting;
    }
  }

  async function flash() {
    if (!chosen) return;
    step = "flashing";
    fraction = 0;
    phase = null;
    error = null;
    startedAt = Date.now();
    onbusy(true);
    try {
      await api.flashFirmware(device.port, chosen);
      seconds = Math.round((Date.now() - startedAt) / 1000);
      fraction = 1;
      step = "done";
    } catch (e) {
      error = e;
      step = "error";
    } finally {
      onbusy(false);
    }
  }
</script>

<div class="wizard" data-step={step}>
  {#if step === "choose"}
    <div class="row">
      <h3>{t().devices.chooseTitle}</h3>
      <span class="switch">
        <Toggle label={t().devices.showAll} checked={showAll} onchange={(v) => (showAll = v)} />
        <span aria-hidden="true">{t().devices.showAll}</span>
      </span>
    </div>
    {#if set && !set.images.length}
      <p class="muted">{fill(t().devices.noImages, { dir: set.dir })} {t().devices.noImagesDev}</p>
    {:else}
      <div class="images" role="radiogroup" aria-label={t().devices.chooseTitle}>
        {#each offered as i (i.name)}
          <label class={["image", { selected: chosen === i.name }]}>
            <input type="radio" name="image-{device.port}" value={i.name} bind:group={chosen} />
            <span class="name mono">{i.name}</span>
            <span class="desc">{description(i.name)}</span>
            <span class="meta muted">
              {kib(i.size)} KB{#if i.modified_ms}{` · ${fill(t().devices.built, { when: ago(t(), i.modified_ms / 1000) })}`}{/if}
            </span>
          </label>
        {/each}
      </div>
    {/if}
    <div class="buttons">
      <button class="btn ghost" type="button" onclick={onclose}>{t().devices.cancel}</button>
      <button class="btn primary" type="button" data-action="next" disabled={!chosen} onclick={() => (step = "confirm")}>
        {t().devices.next}
      </button>
    </div>
  {:else if step === "confirm"}
    <h3>{fill(t().devices.confirmTitle, { image: chosen ?? "" })}</h3>
    <p class="muted">
      {fill(t().devices.confirmBody, { board: t().devices.boards[device.board], port: device.port })}
    </p>
    <div class="buttons">
      <button class="btn ghost" type="button" onclick={() => (step = "choose")}>{t().devices.back}</button>
      <button class="btn primary" type="button" data-action="flash-now" onclick={flash}>
        <Icon name="download" size={14} />{t().devices.flashNow}
      </button>
    </div>
  {:else if step === "flashing"}
    <div class="row">
      <span>{phaseText(phase)}</span>
      <span class="muted tabular">{Math.round(fraction * 100)} %</span>
    </div>
    <div class="bar" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(fraction * 100)}>
      <span style:width="{fraction * 100}%"></span>
    </div>
  {:else if step === "done"}
    <p class="ok">
      <Icon name="check" size={15} />
      {fill(t().devices.done, { image: chosen ?? "", kb: kib(image?.size ?? 0), s: seconds })}
    </p>
    {#if chosen && isNodeImage(chosen)}<p class="muted">{t().devices.doneNode}</p>{/if}
    <div class="buttons">
      <button class="btn primary" type="button" data-action="done" onclick={() => ondone(!!chosen && isNodeImage(chosen))}>
        {chosen && isNodeImage(chosen) ? t().devices.pair : t().devices.close}
      </button>
    </div>
  {:else}
    <p class="failed" role="alert"><Icon name="warning" size={15} />{t().devices.failedTitle}</p>
    <p>{explain(t(), error)}</p>
    {#if explain(t(), error) !== errorMessage(error)}<p class="muted small mono">{errorMessage(error)}</p>{/if}
    <div class="buttons">
      <button class="btn ghost" type="button" onclick={onclose}>{t().devices.close}</button>
      {#if set}
        <button class="btn" type="button" onclick={() => (step = "choose")}>{t().devices.retry}</button>
      {/if}
    </div>
  {/if}
</div>

<style>
  .wizard {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 14px;
    border-radius: var(--radius-sm);
    background: var(--surface-2);
    box-shadow: inset 0 0 0 1px var(--border);
  }
  h3 {
    margin: 0;
    font-size: 14px;
    font-weight: 600;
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
  .switch {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-size: 13px;
  }
  .images {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .image {
    display: grid;
    grid-template-columns: auto minmax(130px, auto) 1fr auto;
    align-items: center;
    gap: 10px;
    padding: 7px 10px;
    border-radius: var(--radius-sm);
    background: var(--surface);
    box-shadow: inset 0 0 0 1px var(--border);
    cursor: pointer;
  }
  .image.selected {
    box-shadow: inset 0 0 0 1.5px var(--accent);
  }
  .image input {
    margin: 0;
    accent-color: var(--accent);
  }
  .name {
    font-weight: 500;
  }
  .desc {
    color: var(--text-2);
    font-size: 13px;
  }
  .meta {
    font-size: 12px;
    white-space: nowrap;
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
  .small {
    font-size: 12px;
    -webkit-user-select: text;
    user-select: text;
  }
</style>
