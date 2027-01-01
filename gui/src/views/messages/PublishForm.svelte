<script lang="ts">
  // Publish a message through the service's MQTT link (docs/gui/design.md, *Messages*). The topics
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

  let { onclose }: { onclose: () => void } = $props();

  const { draft } = $derived(mqttFeed);

  let busy = $state(false);
  let error = $state<string | null>(null);
  let done = $state(false);
  let doneTimer: ReturnType<typeof setTimeout> | undefined;

  const topic = $derived(draft.topic.trim());
  const request = $derived(isRequestTopic(topic, mqttFeed.prefix));
  const valid = $derived(publishable(topic));
  /** Why a click on Publish would do nothing. */
  const blocked = $derived(
    !valid ? t().messages.notPublishable : !live.connected ? t().messages.disconnected : undefined,
  );

  function formatJson() {
    try {
      draft.payload = JSON.stringify(JSON.parse(draft.payload), null, 2);
      error = null;
    } catch (e) {
      error = fill(t().messages.invalidJson, { error: e instanceof Error ? e.message : String(e) });
    }
  }

  async function publish() {
    busy = true;
    error = null;
    try {
      await api.mqttPublish(topic, draft.payload, draft.qos, draft.retain && !request);
      done = true;
      // What came of it is at the end of the list.
      mqttFeed.follow = true;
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
  id="publish-message"
  onsubmit={(e) => {
    e.preventDefault();
    if (valid && live.connected && !busy) publish();
  }}
>
  <header>
    <h2>{t().messages.publishTitle}</h2>
    <button class="btn ghost icon" type="button" aria-label={t().common.close} onclick={onclose}>
      <Icon name="close" size={14} />
    </button>
  </header>
  <label class="field">
    <span>{t().messages.topic}</span>
    <input
      class={["input mono", { bad: draft.topic !== "" && !valid }]}
      name="topic"
      list="seen-topics"
      autocomplete="off"
      spellcheck="false"
      title={t().messages.notPublishable}
      bind:value={draft.topic}
    />
    <datalist id="seen-topics">
      {#each mqttFeed.topics as seen (seen)}<option value={seen}></option>{/each}
    </datalist>
  </label>
  <label class="field">
    <span>{t().messages.payload}</span>
    <textarea class="input mono" name="payload" rows="3" spellcheck="false" bind:value={draft.payload}></textarea>
  </label>
  <div class="controls">
    <button class="btn ghost" type="button" disabled={!draft.payload.trim()} onclick={formatJson}>
      {t().messages.formatJson}
    </button>
    <SegmentedControl
      label={t().messages.qos}
      options={[
        { value: "0", label: "QoS 0" },
        { value: "1", label: "QoS 1" },
      ]}
      value={String(draft.qos) as "0" | "1"}
      onchange={(v) => (draft.qos = v === "1" ? 1 : 0)}
    />
    <Toggle
      label={t().messages.retain}
      hint={request ? t().messages.retainRequest : undefined}
      checked={draft.retain && !request}
      disabled={request}
      onchange={(v) => (draft.retain = v)}
    />
    <span class="spacer"></span>
    {#if done}<span class="ok"><Icon name="check" size={14} />{t().messages.published}</span>{/if}
    <button class="btn primary" type="submit" title={blocked} disabled={!!blocked || busy}>
      <Icon name="send" size={14} />{t().messages.publish}
    </button>
  </div>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
</form>

<style>
  .publish {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 10px 10px 12px 16px;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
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
  .ok {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    color: var(--good-text);
    font-size: 13px;
  }
</style>
