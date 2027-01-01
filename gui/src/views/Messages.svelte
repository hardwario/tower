<script lang="ts">
  // The MQTT page (docs/gui/design.md, *MQTT*): every message on the broker the service is linked
  // to, from the service's ring (`mqtt_log_size`), filtered by words or an MQTT filter, a node,
  // the direction and the retain flag; pinned topics show their latest message; a form publishes.
  import { onMount, tick } from "svelte";
  import Icon from "../lib/components/Icon.svelte";
  import SegmentedControl from "../lib/components/SegmentedControl.svelte";
  import Toggle from "../lib/components/Toggle.svelte";
  import { clock, explain, shortAddr } from "../lib/format";
  import { fill, plural, t } from "../lib/i18n/index.svelte";
  import { live } from "../lib/live.svelte";
  import { mqttFeed } from "../lib/mqtt-feed.svelte";
  import { isNodeTopic, normalizePrefix, shortTopic, textMatches } from "../lib/topic-filter";
  import type { Direction, MqttMessage } from "../lib/types";
  import MessageRow from "./mqtt/MessageRow.svelte";
  import Payload from "./mqtt/Payload.svelte";
  import PublishForm, { type Draft } from "./mqtt/PublishForm.svelte";

  /** Rows the list renders at most: the newest matching ones (the ring holds many more). */
  const LIST_MAX = 500;

  let query = $state("");
  let node = $state("");
  let direction = $state<"all" | Exclude<Direction, "other">>("all");
  let retainedOnly = $state(false);
  /** Keep the newest message in view; scrolling up turns it off, back to the bottom on. */
  let follow = $state(true);
  let open = $state<number | null>(null);
  let draft = $state<Draft>({ topic: "", payload: "", qos: 0, retain: false });
  let error = $state<string | null>(null);
  let list = $state<HTMLDivElement>();
  /** The newest message on screen when following stopped: what came after it is unseen. */
  let seenSeq = $state(0);

  onMount(() => {
    mqttFeed.start().catch((e) => (error = explain(t(), e)));
  });

  const prefix = $derived(normalizePrefix(live.settings?.prefix ?? ""));
  const matching = $derived(
    mqttFeed.view.filter(
      (m) =>
        (direction === "all" || m.direction === direction) &&
        (!retainedOnly || m.retained) &&
        (!node || isNodeTopic(m.topic, prefix, node)) &&
        textMatches(query, m, prefix),
    ),
  );
  const shown = $derived(matching.slice(-LIST_MAX));
  const pinned = $derived(
    mqttFeed.pins.map((topic) => ({ topic, message: mqttFeed.latest(topic) })),
  );

  /** Messages below the view while not following: the button that jumps to them counts them. */
  const unseen = $derived(follow ? 0 : shown.filter((m) => m.seq > seenSeq).length);

  $effect(() => {
    if (follow) seenSeq = shown.at(-1)?.seq ?? 0;
    if (follow && list) {
      const el = list;
      tick().then(() => (el.scrollTop = el.scrollHeight));
    }
  });

  function onscroll() {
    if (!list) return;
    follow = list.scrollHeight - list.scrollTop - list.clientHeight < 24;
  }

  /** Open or close a row; an open row stays put (new messages would scroll it away). */
  function toggle(seq: number) {
    open = open === seq ? null : seq;
    if (open !== null) follow = false;
  }

  function republish(m: MqttMessage) {
    draft = { topic: m.topic, payload: m.payload ?? "", qos: m.qos === 1 ? 1 : 0, retain: false };
    tick().then(() => document.getElementById("mqtt-publish")?.scrollIntoView({ behavior: "smooth", block: "nearest" }));
  }

  async function clear() {
    try {
      await mqttFeed.clear();
      open = null;
      error = null;
    } catch (e) {
      error = explain(t(), e);
    }
  }
</script>

<div class="view mqtt">
  <div class="page-head">
    <div>
      <h1>{t().mqtt.title}</h1>
      <p class="muted summary">
        {#if live.link.state === "connected"}
          <span class="dot on"></span>{fill(t().mqtt.connected, { target: live.link.target })}
        {:else}
          <span class="dot"></span>{t().mqtt.disconnected}
        {/if}
        · {plural(t().mqtt.count, mqttFeed.messages.length)}
      </p>
    </div>
    <div class="head-actions">
      {#if mqttFeed.paused}
        <button class="btn" type="button" data-action="resume" onclick={() => mqttFeed.resume()}>
          <Icon name="play" size={14} />{t().mqtt.resume}
          {#if mqttFeed.missed}<span class="badge">{plural(t().mqtt.missed, mqttFeed.missed)}</span>{/if}
        </button>
      {:else}
        <button class="btn" type="button" data-action="pause" onclick={() => mqttFeed.pause()}>
          <Icon name="pause" size={14} />{t().mqtt.pause}
        </button>
      {/if}
      <button class="btn" type="button" data-action="clear" disabled={!mqttFeed.messages.length} onclick={clear}>
        <Icon name="trash" size={14} />{t().mqtt.clear}
      </button>
    </div>
  </div>

  {#if error || mqttFeed.error}
    <p class="error" role="alert">{error ?? mqttFeed.error}</p>
  {/if}

  <div class="toolbar">
    <input
      class="input filter mono"
      type="search"
      name="filter"
      spellcheck="false"
      aria-label={t().mqtt.filter}
      placeholder={t().mqtt.filter}
      title={t().mqtt.filterHint}
      bind:value={query}
    />
    {#if live.nodes.length}
      <select class="select" aria-label={t().nav.nodes} bind:value={node}>
        <option value="">{t().mqtt.allNodes}</option>
        {#each live.nodes as n (n.addr)}
          <option value={n.addr}>{n.name || shortAddr(n.addr)}</option>
        {/each}
      </select>
    {/if}
    <SegmentedControl
      label={t().mqtt.direction}
      options={[
        { value: "all", label: t().mqtt.all },
        { value: "to_gateway", label: t().mqtt.toGateway },
        { value: "from_gateway", label: t().mqtt.fromGateway },
      ]}
      value={direction}
      onchange={(v) => (direction = v)}
    />
    <span class="switch">
      <Toggle label={t().mqtt.retainedOnly} checked={retainedOnly} onchange={(v) => (retainedOnly = v)} />
      <span aria-hidden="true">{t().mqtt.retainedOnly}</span>
    </span>
    <span class="switch">
      <Toggle label={t().mqtt.autoScroll} checked={follow} onchange={(v) => (follow = v)} />
      <span aria-hidden="true">{t().mqtt.autoScroll}</span>
    </span>
  </div>

  {#if pinned.length}
    <section class="card pins" aria-label={t().mqtt.pinned}>
      {#each pinned as pin (pin.topic)}
        <div class="pin" data-topic={pin.topic}>
          <Icon name="pin" size={13} />
          <span class="topic mono" title={pin.topic}>{shortTopic(pin.topic, prefix)}</span>
          <span class="payload mono">
            {#if pin.message?.payload != null}<Payload text={pin.message.payload.replace(/\s+/g, " ")} />{/if}
          </span>
          {#if pin.message}<span class="muted mono tabular small">{clock(pin.message.ts_ms)}</span>{/if}
          <button
            class="btn ghost icon"
            type="button"
            aria-label={t().mqtt.unpin}
            title={t().mqtt.unpin}
            onclick={() => mqttFeed.togglePin(pin.topic)}
          >
            <Icon name="close" size={13} />
          </button>
        </div>
      {/each}
    </section>
  {/if}

  <div class="card feed">
    {#if !mqttFeed.view.length}
      <div class="empty">
        <Icon name="mqtt" size={28} stroke={1.5} />
        <h2>{t().mqtt.empty}</h2>
        <p class="muted">{t().mqtt.emptyBody}</p>
      </div>
    {:else if !shown.length}
      <p class="muted none">{t().mqtt.noMatch}</p>
    {:else}
      {#if matching.length > shown.length}
        <p class="muted more">{fill(t().mqtt.showing, { shown: shown.length, total: matching.length })}</p>
      {/if}
      <div class="list" bind:this={list} {onscroll}>
        {#each shown as m (m.seq)}
          <MessageRow
            message={m}
            {prefix}
            open={open === m.seq}
            pinned={mqttFeed.pins.includes(m.topic)}
            ontoggle={() => toggle(m.seq)}
            onpin={() => mqttFeed.togglePin(m.topic)}
            onrepublish={() => republish(m)}
          />
        {/each}
      </div>
      {#if unseen}
        <button class="btn newer" type="button" data-action="newest" onclick={() => (follow = true)}>
          <Icon name="chevron" size={14} />{plural(t().mqtt.newBelow, unseen)}
        </button>
      {/if}
    {/if}
  </div>

  <PublishForm bind:draft {prefix} onpublished={() => (follow = true)} />
</div>

<style>
  .view.mqtt {
    max-width: 1280px;
  }
  .summary {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 2px 0 0;
  }
  .dot {
    display: inline-block;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--text-muted);
  }
  .dot.on {
    background: var(--good);
  }
  .head-actions {
    display: flex;
    gap: 8px;
  }
  .badge {
    padding: 0 6px;
    border-radius: 9px;
    background: var(--accent);
    color: #fff;
    font-size: 11px;
    line-height: 17px;
  }
  .error {
    margin: 0;
    color: var(--critical);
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
  .switch {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-size: 13px;
    white-space: nowrap;
  }
  .pins {
    display: flex;
    flex-direction: column;
    padding: 4px 0;
  }
  .pin {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    padding: 2px 6px 2px 12px;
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
  .small {
    font-size: 12px;
  }
  .btn.icon {
    width: 26px;
    height: 26px;
    padding: 0;
    justify-content: center;
    color: var(--text-muted);
  }
  .feed {
    position: relative;
    overflow: hidden;
  }
  .newer {
    position: absolute;
    bottom: 12px;
    left: 50%;
    transform: translateX(-50%);
    box-shadow: 0 2px 8px rgba(20, 20, 30, 0.18);
  }
  .list {
    height: max(280px, calc(100vh - 520px));
    overflow-y: auto;
  }
  .more,
  .none {
    margin: 0;
    padding: 8px 12px;
    font-size: 12.5px;
    border-bottom: 1px solid var(--border);
  }
  .none {
    border-bottom: none;
    padding: 18px 12px;
    text-align: center;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 6px;
    padding: 32px 18px;
    text-align: center;
    color: var(--text-muted);
  }
  .empty h2 {
    font-size: 15px;
    color: var(--text);
  }
  .empty p {
    margin: 0;
    max-width: 52ch;
  }
</style>
