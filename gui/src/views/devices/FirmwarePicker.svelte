<script lang="ts">
  // What a board should be (docs/gui/design.md, *Devices*): the firmware of the matched set made for it, by
  // what it does, or a file of the user's own, and a button that says what is about to happen. The flash itself
  // is a job of the board (`FlashJob`).
  import { onMount } from "svelte";
  import { api } from "../../lib/api";
  import { boards } from "../../lib/boards.svelte";
  import Failure from "../../lib/components/Failure.svelte";
  import Icon from "../../lib/components/Icon.svelte";
  import NodeIcon from "../../lib/components/NodeIcon.svelte";
  import { FLASH_SIZE, imagesFor, kindOf } from "../../lib/devices";
  import { fileSize } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import type { Described, Device, FirmwareImage, FirmwareSet } from "../../lib/types";

  let { device, described, onclose }: { device: Device; described: Described | null; onclose: () => void } = $props();

  let set = $state.raw<FirmwareSet | null>(null);
  let error = $state.raw<unknown>(null);

  const offered = $derived(set ? imagesFor(set.images, device.board) : []);
  const running = $derived(described?.state === "tower" ? described.firmware : null);
  let picked = $state<string | null>(null);
  let own = $state.raw<FirmwareImage | null>(null);
  let tooLarge = $state(false);
  /** What the user picked; before that what the board runs, or the only image there is. */
  const image = $derived(
    own ??
      offered.find((i) => i.name === picked) ??
      offered.find((i) => i.firmware === running) ??
      (offered.length === 1 ? offered[0] : null),
  );
  const nameOf = (firmware: string) => t().devices.images[firmware]?.name ?? firmware;

  async function read(file: File | undefined) {
    if (!file) return;
    tooLarge = file.size > FLASH_SIZE;
    own = tooLarge
      ? null
      : {
          name: file.name,
          firmware: file.name,
          size: file.size,
          modified_ms: file.lastModified,
          board: device.board,
          data: new Uint8Array(await file.arrayBuffer()),
        };
  }

  onMount(async () => {
    try {
      set = await api.listFirmware();
    } catch (e) {
      error = e;
    }
  });
</script>

<div class="picker" data-step="choose">
  <h3>{offered.length === 1 && device.board === "radio_dongle" ? t().devices.chooseGateway : t().devices.chooseTitle}</h3>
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
        <label class={["image", { selected: image === i }]} data-image={i.firmware}>
          <input type="radio" name="image-{device.port}" value={i.name} checked={image === i} onchange={() => ((picked = i.name), (own = null))} />
          <NodeIcon kind={kindOf(i.firmware)} size={38} />
          <span class="text">
            <span class="name">
              {nameOf(i.firmware)}
              {#if i.firmware === running}<span class="now">{t().devices.runsNow}</span>{/if}
            </span>
            <span class="muted about">{t().devices.images[i.firmware]?.about ?? i.firmware}</span>
          </span>
        </label>
      {/each}
    </div>
  {/if}
  <label class={["own", { selected: own }]}>
    <!-- Emptied first, so that the same file can be chosen again after its next build. -->
    <input
      type="file"
      accept=".bin"
      onclick={(e) => (e.currentTarget.value = "")}
      onchange={(e) => read(e.currentTarget.files?.[0])}
    />
    <Icon name="folder" size={15} />
    {#if own}
      <strong>{own.name}</strong><span class="muted small tabular">{fileSize(own.size)}</span>
    {:else}
      {t().devices.ownFile}<span class="muted small">{t().devices.ownFileHint}</span>
    {/if}
  </label>
  {#if tooLarge}<p class="error" role="alert">{t().devices.ownTooLarge}</p>{/if}
  <div class="buttons">
    <p class="muted small">{device.gateway ? t().devices.replacesGateway : t().devices.replaces}</p>
    <button class="btn ghost" type="button" onclick={onclose}>{t().devices.cancel}</button>
    <button
      class="btn primary"
      type="button"
      data-action="flash-now"
      disabled={!image}
      onclick={() => image && boards.flash(device, image)}
    >
      <Icon name="download" size={14} />{t().devices.install}
    </button>
  </div>
</div>

<style>
  .picker {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  h3 {
    font-size: 14.5px;
  }
  p {
    margin: 0;
  }
  .images {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(290px, 100%), 1fr));
    gap: 8px;
  }
  .image {
    position: relative;
    display: flex;
    align-items: flex-start;
    gap: 12px;
    padding: 12px;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--surface);
    cursor: pointer;
  }
  .image:hover {
    border-color: var(--border-strong);
  }
  .image.selected {
    border-color: var(--accent);
    box-shadow: 0 0 0 1px var(--accent);
  }
  .own {
    position: relative;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 8px;
    width: fit-content;
    max-width: 100%;
    padding: 8px 12px;
    border: 1px dashed var(--border-strong);
    border-radius: 10px;
    cursor: pointer;
  }
  .own:hover {
    background: var(--hover);
  }
  .own.selected {
    border: 1px solid var(--accent);
    box-shadow: 0 0 0 1px var(--accent);
  }
  .own strong {
    overflow-wrap: anywhere;
  }
  .own:has(input:focus-visible),
  .image:has(input:focus-visible) {
    outline: 2px solid var(--focus);
    outline-offset: 2px;
  }
  input {
    position: absolute;
    opacity: 0;
    pointer-events: none;
  }
  .text {
    display: flex;
    flex-direction: column;
    min-width: 0;
  }
  .name {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 2px 8px;
    font-weight: 600;
  }
  .now {
    padding: 0 7px;
    border-radius: 9px;
    background: var(--hover);
    color: var(--text-2);
    font-size: 11.5px;
    font-weight: 500;
    line-height: 18px;
  }
  .about {
    font-size: 12.5px;
  }
  /* In sight however long the list is: what was picked at its top is installed here. */
  .buttons {
    position: sticky;
    bottom: 0;
    z-index: 1;
    padding-block: 12px;
    border-top: 1px solid var(--border);
    background: var(--surface);
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
  }
  .buttons p {
    flex: 1 1 240px;
  }
</style>
