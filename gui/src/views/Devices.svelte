<script lang="ts">
  // The Devices page (docs/gui/design.md, *Devices*): the TOWER boards on USB, what each runs,
  // flashing from the matched firmware set, cable pairing, a restart, a way to the console. What is known
  // of them and what is under way on them is `lib/boards.svelte.ts`, which outlives the page.
  import { onMount } from "svelte";
  import { boards } from "../lib/boards.svelte";
  import Failure from "../lib/components/Failure.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import { t } from "../lib/i18n/index.svelte";
  import DeviceCard from "./devices/DeviceCard.svelte";

  onMount(() => boards.watch());
</script>

<div class="view">
  <div class="page-head">
    <div>
      <h1>{t().devices.title}</h1>
      <p class="muted summary">{t().devices.subtitle}</p>
    </div>
    <button class="btn" type="button" data-action="refresh" onclick={() => boards.refresh(true)}>
      <Icon name="refresh" size={14} />{t().devices.refresh}
    </button>
  </div>

  {#if boards.error !== null}<Failure error={boards.error} />{/if}

  {#if boards.shown.length}
    {#each boards.shown as device (device.port)}
      <DeviceCard {device} />
    {/each}
  {:else if boards.loaded && boards.error === null}
    <div class="card empty">
      <Icon name="usb" size={28} stroke={1.5} />
      <h2>{t().devices.empty}</h2>
      <p class="muted">{t().devices.emptyBody}</p>
    </div>
  {/if}
</div>

<style>
  .summary {
    margin: 2px 0 0;
  }
</style>
