<script lang="ts">
  // The Messages page (docs/gui/design.md, *Messages*): every message on the broker the service is linked
  // to, from the service's ring (`mqtt_log_size`), filtered by words or an MQTT filter, a node,
  // the direction and the retain flag; pinned topics show their latest message; a form publishes.
  import { onMount } from "svelte";
  import FollowList from "../lib/components/FollowList.svelte";
  import Icon from "../lib/components/Icon.svelte";
  import SegmentedControl from "../lib/components/SegmentedControl.svelte";
  import Toggle from "../lib/components/Toggle.svelte";
  import { clock, explain, shortAddr } from "../lib/format";
  import { fill, plural, t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import { mqttFeed } from "../lib/mqtt-feed.svelte";
  import { shortTopic } from "../lib/topic-filter";
  import type { MqttMessage } from "../lib/types";
  import MessageRow from "./messages/MessageRow.svelte";
  import Payload from "./messages/Payload.svelte";
  import PublishForm from "./messages/PublishForm.svelte";

  let error = $state.raw<unknown>(null);

  onMount(() => {
    mqttFeed.start().catch((e) => (error = e));
  });

  const { prefix, matching } = $derived(mqttFeed);
  const pinned = $derived(mqttFeed.pins.map((topic) => ({ topic, message: mqttFeed.latest(topic) })));
  const problem = $derived(error ?? mqttFeed.feed.error);

  async function clear() {
    try {
      await mqttFeed.clear();
      error = null;
    } catch (e) {
      error = e;
    }
  }
</script>

{#snippet row(m: MqttMessage)}
  <MessageRow
    message={m}
    {prefix}
    open={mqttFeed.open === m.seq}
    pinned={mqttFeed.pins.includes(m.topic)}
    ontoggle={() => mqttFeed.toggle(m.seq)}
    onpin={() => mqttFeed.togglePin(m.topic)}
    onrepublish={() => mqttFeed.republish(m)}
  />
{/snippet}

<div class="view full messages">
  <div class="page-head">
    <div>
      <h1>{t().messages.title}</h1>
      <p class="muted summary">
        {#if live.link.state === "connected"}
          <span><span class="dot on"></span> {fill(t().messages.connected, { target: live.link.target })}</span>
        {:else}
          <span>
            <span class="dot"></span>
            {live.link.state === "schema_mismatch" ? t().messages.otherSchema : t().messages.disconnected}
          </span>
        {/if}
        <span>· {plural(t().messages.count, mqttFeed.feed.items.length)}</span>
      </p>
    </div>
    <div class="head-actions">
      {#if mqttFeed.paused}
        <button class="btn" type="button" data-action="resume" onclick={() => mqttFeed.resume()}>
          <Icon name="play" size={14} />{t().messages.resume}
          {#if mqttFeed.missed}<span class="badge">{plural(t().messages.missed, mqttFeed.missed)}</span>{/if}
        </button>
      {:else}
        <button class="btn" type="button" data-action="pause" onclick={() => mqttFeed.pause()}>
          <Icon name="pause" size={14} />{t().messages.pause}
        </button>
      {/if}
      <button class="btn" type="button" data-action="clear" disabled={!mqttFeed.feed.items.length} onclick={clear}>
        <Icon name="trash" size={14} />{t().messages.clear}
      </button>
      <button
        class="btn"
        type="button"
        data-action="publish"
        aria-expanded={mqttFeed.publishing}
        onclick={() => (mqttFeed.publishing = !mqttFeed.publishing)}
      >
        <Icon name="send" size={14} />{t().messages.write}
      </button>
    </div>
  </div>

  {#if problem !== null}<p class="error" role="alert">{explain(t(), problem)}</p>{/if}

  <div class="toolbar">
    <input
      class="input filter mono"
      type="search"
      name="filter"
      spellcheck="false"
      aria-label={t().messages.filter}
      placeholder={t().messages.filter}
      title={t().messages.filterHint}
      bind:value={mqttFeed.query}
    />
    {#if live.nodes.length}
      <select class="select" aria-label={t().nav.nodes} bind:value={mqttFeed.node}>
        <option value="">{t().messages.allNodes}</option>
        {#each live.nodes as n (n.addr)}
          <option value={n.addr}>{n.name || shortAddr(n.addr)}</option>
        {/each}
      </select>
    {/if}
    <SegmentedControl
      label={t().messages.direction}
      options={[
        { value: "all", label: t().messages.all },
        { value: "to_gateway", label: t().messages.toGateway },
        { value: "from_gateway", label: t().messages.fromGateway },
      ]}
      value={mqttFeed.direction}
      onchange={(v) => (mqttFeed.direction = v)}
    />
    <Toggle
      label={t().messages.retainedOnly}
      checked={mqttFeed.retainedOnly}
      onchange={(v) => (mqttFeed.retainedOnly = v)}
    />
    <Toggle label={t().messages.autoScroll} checked={mqttFeed.follow} onchange={(v) => (mqttFeed.follow = v)} />
  </div>

  {#if pinned.length}
    <section class="card pins" aria-label={t().messages.pinned}>
      {#each pinned as pin (pin.topic)}
        <div class="pin" data-topic={pin.topic}>
          <Icon name="pin" size={13} />
          <span class="topic mono" title={pin.topic}>{shortTopic(pin.topic, prefix)}</span>
          <span class="payload mono">
            {#if pin.message?.payload != null}<Payload text={pin.message.payload.replace(/\s+/g, " ").slice(0, 400)} />{/if}
          </span>
          {#if pin.message}<span class="muted mono tabular small">{clock(pin.message.ts_ms)}</span>{/if}
          <button
            class="btn ghost icon"
            type="button"
            aria-label="{t().messages.unpin}: {pin.topic}"
            title={t().messages.unpin}
            onclick={() => mqttFeed.togglePin(pin.topic)}
          >
            <Icon name="close" size={13} />
          </button>
        </div>
      {/each}
    </section>
  {/if}

  <div class="card feed fills">
    {#if !mqttFeed.view.length}
      <div class="empty">
        <Icon name="message" size={28} stroke={1.5} />
        <h2>{t().messages.empty}</h2>
        <p class="muted">{t().messages.emptyBody}</p>
      </div>
    {:else if !matching.length}
      <div class="empty">
        <p class="muted">{t().messages.noMatch}</p>
        <button class="btn" type="button" data-action="clear-filters" onclick={() => mqttFeed.clearFilters()}>
          {t().messages.clearFilters}
        </button>
      </div>
    {:else}
      <FollowList
        items={matching}
        {row}
        label={t().messages.title}
        newBelow={(n) => plural(t().messages.newBelow, n)}
        bind:follow={mqttFeed.follow}
      />
    {/if}
  </div>

  {#if mqttFeed.publishing}<PublishForm onclose={() => (mqttFeed.publishing = false)} />{/if}
</div>

<style>
  .view.messages {
    gap: 12px;
  }
  .summary {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
    margin: 2px 0 0;
  }
  .dot {
    margin-right: 2px;
    vertical-align: 1px;
  }
  .head-actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 8px;
  }
  .badge {
    padding: 0 6px;
    border-radius: 9px;
    background: var(--accent-fill);
    color: #fff;
    font-size: 11px;
    line-height: 17px;
  }
  .toolbar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px 14px;
  }
  .filter {
    flex: 1 1 240px;
  }
  .pins {
    display: flex;
    flex-direction: column;
    max-height: 130px;
    overflow-y: auto;
    padding: 4px 0;
  }
  .pin {
    display: flex;
    align-items: center;
    flex: none;
    gap: 8px;
    min-width: 0;
    padding: 0 6px 0 12px;
    color: var(--text-muted);
  }
  .pin .topic {
    flex-shrink: 0;
    max-width: 40%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text);
    font-weight: 500;
  }
  .pin .payload {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-2);
  }
  .feed {
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
  .feed .empty {
    margin: auto;
  }
</style>
