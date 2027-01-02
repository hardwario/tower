<script lang="ts">
  // How far back the charts go: one choice for all of them, which also brings back what was moved or zoomed.
  import { t } from "../i18n/index.svelte";
  import { live } from "../live.svelte";
  import type { Span } from "../span.svelte";
  import { HOURS } from "../view.svelte";
  import SegmentedControl from "./SegmentedControl.svelte";

  let { span }: { span: Span } = $props();

  const MONTH = 30;
  /** More than a month only where the history is kept that long. */
  const hours = $derived(HOURS.filter((h) => Number(h) / 24 <= Math.max(MONTH, live.settings?.retention_days ?? MONTH)));
</script>

<SegmentedControl
  label={t().node.span}
  value={span.hours}
  options={hours.map((h) => ({ value: h, label: t().node.spans[h] }))}
  onchange={(h) => span.last(h)}
/>
