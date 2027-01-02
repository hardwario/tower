<script lang="ts">
  // What a node is, and what is done to it once in its life.
  import { api } from "../../lib/api";
  import ActionRow from "../../lib/components/ActionRow.svelte";
  import Details from "../../lib/components/Details.svelte";
  import { exactTime, shortAddr } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { nav } from "../../lib/nav.svelte";
  import { bars, kindName, nodeName, number, propName } from "../../lib/props";
  import { SIGNAL } from "../../lib/radio";
  import type { Node } from "../../lib/types";
  import HistoryCard from "./HistoryCard.svelte";

  let { node }: { node: Node } = $props();

  const name = $derived(nodeName(t(), node));
</script>

<Details
  items={[
    { label: t().node.kind, value: kindName(t(), node.kind) },
    { label: t().node.address, value: shortAddr(node.addr), mono: true },
    { label: t().node.radio, value: t().node[node.class] },
    { label: t().node.strength, value: node.rssi === null ? null : `${t().nodes.signal[bars(node.rssi) || "none"]} (${node.rssi} dBm)` },
    { label: t().node.uplinks, value: number(node.uplinks) },
    { label: t().node.heardAt, value: exactTime(node.heard_ts) ?? t().nodes.neverHeard },
    { label: t().node.topic, value: `${live.prefix}nodes/${node.addr}`, mono: true },
    { label: t().node.table, value: node.table, mono: true },
  ]}
/>

<HistoryCard {node} prop={SIGNAL} name={propName(t(), SIGNAL.name)} />

<section>
  <h2>{t().node.manage}</h2>
  <div class="card rows">
    <ActionRow
      title={t().node.becomeTitle}
      body={t().node.becomeBody}
      button={t().node.become}
      icon="usb"
      action="become"
      run={() => nav.open("devices")}
    />
    <ActionRow
      title={t().node.renewTitle}
      body={node.renewing ? t().nodes.renewing : t().node.renewBody}
      button={t().node.renew}
      icon="key"
      action="renew"
      disabled={node.renewing || !live.online}
      run={() => api.renewNodeKey(node.addr)}
    />
    <ActionRow
      title={t().node.historyTitle}
      body={t().node.historyBody}
      button={t().node.forget}
      icon="history"
      action="forget"
      confirm={fill(t().node.forgetConfirm, { name })}
      done={t().node.forgotten}
      run={() => api.forgetHistory(node.addr_num)}
    />
    <ActionRow
      title={t().node.removeTitle}
      body={t().node.removeBody}
      button={t().common.remove}
      icon="trash"
      action="remove"
      danger
      disabled={!live.online}
      confirm={fill(t().nodes.removeConfirm, { name })}
      run={async () => {
        await live.removeNode(node.addr);
        nav.open("nodes");
      }}
    />
  </div>
</section>

<style>
  section {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  h2 {
    padding: 0 4px;
    font-size: 13px;
    color: var(--text-2);
  }
  .rows > :global(* + *) {
    border-top: 1px solid var(--border);
  }
</style>
