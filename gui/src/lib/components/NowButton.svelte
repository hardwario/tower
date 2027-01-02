<script lang="ts">
  // Back to the last hours, from wherever the charts were moved. Its place is kept while there is nothing to come
  // back from: nothing moves under a pointer that drags a chart.
  import { chartTimes } from "../format";
  import { fill, i18n, t } from "../i18n/index.svelte";
  import type { Span } from "../span.svelte";

  let { span }: { span: Span } = $props();

  const moment = $derived(chartTimes(i18n.locale).moment);
  const shown = $derived(
    span.end === null
      ? fill(t().history.untilNow, { from: moment(span.from) })
      : fill(t().history.between, { from: moment(span.from), to: moment(span.to) }),
  );
</script>

<button class={["btn", { unmoved: !span.moved }]} type="button" data-action="now" title={shown} onclick={() => span.last()}>{t().history.now}</button>

<style>
  .unmoved {
    visibility: hidden;
  }
</style>
