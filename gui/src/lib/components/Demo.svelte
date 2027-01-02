<script lang="ts">
  // Says that this is the demo, and ends it.
  import { api } from "../api";
  import { t } from "../i18n/index.svelte";
  import { notices } from "../notices.svelte";
  import Banner from "./Banner.svelte";

  /** `usb`: on a page that is about the boards on USB. */
  let { usb = false }: { usb?: boolean } = $props();
</script>

{#snippet end()}
  <button class="btn" type="button" data-action="end-demo" onclick={() => api.simulate(false).catch(notices.failed)}>{t().banners.simulatedEnd}</button>
{/snippet}
<Banner title={t().banners.simulatedTitle} actions={end}>{usb ? t().banners.simulatedUsb : t().banners.simulatedBody}</Banner>
