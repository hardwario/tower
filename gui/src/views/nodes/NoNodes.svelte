<script lang="ts">
  // In place of the nodes, while there are none to show.
  import Icon from "../../lib/components/Icon.svelte";
  import { t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
</script>

<div class="card empty">
  <Icon name="nodes" size={28} stroke={1.5} />
  <h2>{live.online ? t().nodes.emptyTitle : t().nodes.waitingTitle}</h2>
  <p>{live.online ? t().nodes.emptyBody : t().nodes.waitingGateway}</p>
</div>
