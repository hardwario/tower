<script lang="ts">
  // How far back the charts go: one choice for all of them.
  import { t } from "../i18n/index.svelte";
  import { HOURS, view, type Hours } from "../view.svelte";
  import SegmentedControl from "./SegmentedControl.svelte";
</script>

<SegmentedControl
  label={t().node.span}
  value={view.hours}
  options={HOURS.map((h) => ({ value: h, label: t().node.spans[h] }))}
  onchange={(h: Hours) => (view.hours = h)}
/>
