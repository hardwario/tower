<script lang="ts">
  // The flash wizard (docs/gui/design.md, *Devices*): choose an image of the matched set among those for
  // this board, and confirm. The flash itself is a job of the board (`FlashJob`).
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import { boards } from "../../lib/boards.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import { imagesFor, kib } from "../../lib/devices";
  import { ago } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import type { Described, Device, FirmwareSet } from "../../lib/types";

  let {
    device,
    described,
    onclose,
  }: {
    device: Device;
    described: Described | null;
    onclose: () => void;
  } = $props();

  let step = $state<"choose" | "confirm">("choose");
  let set = $state.raw<FirmwareSet | null>(null);
  let chosen = $state<string | null>(null);
  let error = $state.raw<unknown>(null);

  const offered = $derived(set ? imagesFor(set.images, device.board) : []);
  const image = $derived(offered.find((i) => i.name === chosen) ?? null);

  onMount(async () => {
    try {
      set = await api.listFirmware();
      const running = described?.state === "tower" ? described.firmware : null;
      const fits = imagesFor(set.images, device.board);
      chosen = (fits.find((i) => i.name === running) ?? fits[0])?.name ?? null;
    } catch (e) {
      error = e;
    }
  });

  function description(name: string): string {
    const images = t().devices.images;
    return name in images ? images[name as keyof typeof images] : "";
  }
</script>

<div class="wizard" data-step={step}>
  {#if step === "confirm" && image}
    <h3>{fill(t().devices.confirmTitle, { image: image.name })}</h3>
    <p class="muted">
      {fill(t().devices.confirmBody, { board: t().devices.boards[device.board], port: device.port })}
    </p>
    <div class="buttons">
      <button class="btn ghost" type="button" onclick={() => (step = "choose")}>{t().devices.back}</button>
      <button class="btn primary" type="button" data-action="flash-now" onclick={() => boards.flash(device, image)}>
        <Icon name="download" size={14} />{t().devices.flashNow}
      </button>
    </div>
  {:else}
    <h3>{t().devices.chooseTitle}</h3>
    {#if error !== null}
      <Failure {error} />
    {:else if set && !offered.length}
      <p class="muted">
        {fill(t().devices.noImages, { dir: set.dir })}
        {#if import.meta.env.DEV}{t().devices.noImagesDev}{/if}
      </p>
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
      <button class="btn primary" type="button" data-action="next" disabled={!image} onclick={() => (step = "confirm")}>
        {t().devices.next}
      </button>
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
    font-size: 14px;
  }
  p {
    margin: 0;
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
</style>
