<script lang="ts" module>
  export interface Draft {
    topic: string;
    payload: string;
    qos: 0 | 1;
    retain: boolean;
  }
</script>

<script lang="ts">
  // Publish a message through the service's MQTT link (docs/gui/design.md, *MQTT*). The topics
  // seen so far complete the topic; a request topic (`gateway/cmd`, `set`, `shell/req`) cannot be
  // retained, since the bridge refuses it (the MQTT API, *Retained*).
  import { api } from "../../lib/api";
  import Icon from "../../lib/components/Icon.svelte";
  import SegmentedControl from "../../lib/components/SegmentedControl.svelte";
  import Toggle from "../../lib/components/Toggle.svelte";
  import { explain } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { live } from "../../lib/live.svelte";
  import { mqttFeed } from "../../lib/mqtt-feed.svelte";
  import { isRequestTopic, publishable } from "../../lib/topic-filter";

  let {
    draft = $bindable(),
    prefix,
    onpublished,
  }: { draft: Draft; prefix: string; onpublished?: () => void } = $props();

  let busy = $state(false);
  let error = $state<string | null>(null);
  let done = $state(false);
  let doneTimer: ReturnType<typeof setTimeout> | undefined;

  const topic = $derived(draft.topic.trim());
  const request = $derived(isRequestTopic(topic, prefix));
  const valid = $derived(publishable(topic));

  function formatJson() {
    try {
      draft.payload = JSON.stringify(JSON.parse(draft.payload), null, 2);
      error = null;
    } catch (e) {
      error = fill(t().mqtt.invalidJson, { error: e instanceof Error ? e.message : String(e) });
    }
  }

  async function publish() {
    busy = true;
    error = null;
    try {
      await api.mqttPublish(topic, draft.payload, draft.qos, draft.retain && !request);
      done = true;
      onpublished?.();
      clearTimeout(doneTimer);
      doneTimer = setTimeout(() => (done = false), 2000);
    } catch (e) {
      error = explain(t(), e);
    } finally {
      busy = false;
    }
  }
</script>

<form
  class="card publish"
  id="mqtt-publish"
  onsubmit={(e) => {
    e.preventDefault();
    if (valid && live.connected && !busy) publish();
  }}
>
  <h2>{t().mqtt.publishTitle}</h2>
  <label class="field">
    <span>{t().mqtt.topic}</span>
    <input
      class={["input mono", { bad: draft.topic !== "" && !valid }]}
      name="topic"
      list="mqtt-topics"
      autocomplete="off"
      spellcheck="false"
      title={t().mqtt.notPublishable}
      bind:value={draft.topic}
    />
    <datalist id="mqtt-topics">
      {#each mqttFeed.topics as seen (seen)}<option value={seen}></option>{/each}
    </datalist>
  </label>
  <label class="field">
    <span>{t().mqtt.payload}</span>
    <textarea class="input mono" name="payload" rows="4" spellcheck="false" bind:value={draft.payload}></textarea>
  </label>
  <div class="controls">
    <button class="btn ghost" type="button" disabled={!draft.payload.trim()} onclick={formatJson}>
      {t().mqtt.formatJson}
    </button>
    <SegmentedControl
      label={t().mqtt.qos}
      options={[
        { value: "0", label: "QoS 0" },
        { value: "1", label: "QoS 1" },
      ]}
      value={String(draft.qos) as "0" | "1"}
      onchange={(v) => (draft.qos = v === "1" ? 1 : 0)}
    />
    <span class={["switch", { off: request }]} title={request ? t().mqtt.retainRequest : undefined}>
      <Toggle
        label={t().mqtt.retain}
        checked={draft.retain && !request}
        disabled={request}
        onchange={(v) => (draft.retain = v)}
      />
      <span aria-hidden="true">{t().mqtt.retain}</span>
    </span>
    <span class="spacer"></span>
    {#if done}<span class="ok"><Icon name="check" size={14} />{t().mqtt.published}</span>{/if}
    <button class="btn primary" type="submit" disabled={!valid || !live.connected || busy}>
      <Icon name="send" size={14} />{t().mqtt.publish}
    </button>
  </div>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
</form>

<style>
  .publish {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 14px 16px;
  }
  h2 {
    font-size: 15px;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field > span {
    font-size: 12px;
    font-weight: 500;
    color: var(--text-muted);
  }
  textarea.input {
    height: auto;
    min-height: 68px;
    padding: 6px 8px;
    resize: vertical;
    line-height: 1.45;
  }
  .input.bad {
    border-color: var(--critical);
  }
  .controls {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 10px 14px;
  }
  .spacer {
    flex: 1;
  }
  .switch {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    font-size: 13px;
  }
  .switch.off {
    color: var(--text-muted);
  }
  .ok {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--good-text);
    font-size: 13px;
  }
  .error {
    margin: 0;
    color: var(--critical);
    font-size: 13px;
  }
</style>
