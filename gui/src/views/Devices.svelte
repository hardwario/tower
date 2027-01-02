<script lang="ts">
  // The Devices page (docs/gui/design.md, *Devices*): the TOWER boards on USB, what each of them needs next,
  // firmware from the matched set, cable pairing, a restart, a way to the console. What is known
  // of them and what is under way on them is `lib/boards.svelte.ts`, which outlives the page.
  import { onMount } from "svelte";
  import { boards } from "../lib/boards.svelte";
  import Demo from "../lib/components/Demo.svelte";
  import Failure from "../lib/components/Failure.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import PageHead from "../lib/components/PageHead.svelte";
  import { t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import BoardArt from "./devices/BoardArt.svelte";
  import BoardMissing from "./devices/BoardMissing.svelte";
  import DeviceCard from "./devices/DeviceCard.svelte";

  onMount(() => boards.watch());
</script>

<div class="view">
  <PageHead page="devices" sub={t().devices.subtitle}>
    {#if !live.app?.simulated}
      <button class="btn ghost" type="button" data-action="refresh" onclick={() => boards.refresh(true)}>
        <Icon name="refresh" size={14} />{t().devices.refresh}
      </button>
    {/if}
  </PageHead>

  {#if live.app?.simulated}
    <Demo usb />
  {:else}
    {#if boards.error !== null}<Failure error={boards.error} />{/if}

    {#each boards.shown as device (device.port)}
      <DeviceCard {device} />
    {/each}
    {#if !boards.shown.length && boards.loaded && boards.error === null}
      <div class="card empty">
        <span class="art"><BoardArt board="radio_dongle" /><BoardArt board="core_module" /></span>
        <h2>{t().devices.empty}</h2>
        <p>{t().devices.emptyBody}</p>
      </div>
    {/if}

    <div class="missing"><BoardMissing open={boards.loaded && !boards.shown.length} /></div>
  {/if}
</div>

<style>
  .art {
    display: flex;
    gap: 8px;
    margin-bottom: 6px;
  }
  .missing {
    padding: 0 4px;
  }
</style>
