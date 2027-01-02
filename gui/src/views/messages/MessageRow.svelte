<script lang="ts">
  // One message of the MQTT feed: time, direction (from the gateway's point of view, like the
  // CLI's TUI), topic, flags and the payload on one line; a click opens the payload
  // pretty-printed, with copy, pin and publish-again.
  import Icon from "../../lib/components/Icon.svelte";
  import { clock } from "../../lib/format";
  import { fill, t } from "../../lib/i18n/index.svelte";
  import { pretty } from "../../lib/json-tokens";
  import { repeatable, shortTopic } from "../../lib/topic-filter";
  import type { MqttMessage } from "../../lib/types";
  import Payload from "./Payload.svelte";

  let {
    message,
    prefix,
    node,
    open,
    pinned,
    ontoggle,
    onpin,
    onrepublish,
  }: {
    message: MqttMessage;
    prefix: string;
    /** The name of the node it is about. */
    node?: string;
    open: boolean;
    pinned: boolean;
    ontoggle: () => void;
    onpin: () => void;
    onrepublish: () => void;
  } = $props();

  /** Which copy button just worked (its icon turns into a tick for a moment). */
  let copied = $state<"topic" | "payload" | null>(null);
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;

  /** The payload on one line, cut where no window is wide enough to show more. */
  const line = $derived(message.payload === null ? null : message.payload.replace(/\s+/g, " ").slice(0, 400));
  const dirLabel = $derived(
    message.direction === "to_gateway"
      ? t().messages.toGateway
      : message.direction === "from_gateway"
        ? t().messages.fromGateway
        : t().messages.other,
  );

  async function copy(what: "topic" | "payload") {
    const text = what === "topic" ? message.topic : (message.payload ?? "");
    try {
      await navigator.clipboard.writeText(text);
      copied = what;
      clearTimeout(copiedTimer);
      copiedTimer = setTimeout(() => (copied = null), 1500);
    } catch {
      // No clipboard (an insecure context in the preview): nothing to say.
    }
  }
</script>

<div class={["row", { open }]} data-seq={message.seq}>
  <button class="line" type="button" aria-expanded={open} onclick={ontoggle}>
    <span class="time mono tabular">{clock(message.ts_ms)}</span>
    <span class="dir {message.direction}" title={dirLabel} aria-label={dirLabel}>
      <Icon name={message.direction === "to_gateway" ? "arrow-in" : message.direction === "from_gateway" ? "arrow-out" : "minus"} size={13} />
    </span>
    <span class="topic mono" title={message.topic}>{shortTopic(message.topic, prefix)}</span>
    {#if node}<span class="node">{node}</span>{/if}
    {#if message.retained}<span class="chip">{t().messages.retained}</span>{/if}
    {#if message.ours}<span class="ours" title={t().messages.ours}><Icon name="send" size={12} /></span>{/if}
    <span class="payload mono">
      {#if line === null}
        <span class="muted">{fill(t().messages.binary, { n: message.size })}</span>
      {:else}
        <Payload text={line} />
      {/if}
    </span>
  </button>
  {#if open}
    <div class="detail">
      {#if message.payload !== null}
        <pre class="mono">{#if message.payload}<Payload text={pretty(message.payload)} />{/if}</pre>
      {/if}
      <div class="foot">
        <span class="muted small mono" title={message.topic}>{message.topic}</span>
        <span class="muted small">QoS {message.qos} · {message.size} B</span>
        {#if message.truncated}<span class="chip warn">{t().messages.truncated}</span>{/if}
        <span class="spacer"></span>
        <button class="btn ghost small" type="button" onclick={() => copy("topic")}>
          <Icon name={copied === "topic" ? "check" : "copy"} size={13} />{t().messages.copyTopic}
        </button>
        {#if message.payload !== null}
          <button class="btn ghost small" type="button" onclick={() => copy("payload")}>
            <Icon name={copied === "payload" ? "check" : "copy"} size={13} />{t().messages.copyPayload}
          </button>
        {/if}
        <button class="btn ghost small" type="button" aria-pressed={pinned} onclick={onpin}>
          <Icon name="pin" size={13} />{pinned ? t().messages.unpin : t().messages.pin}
        </button>
        {#if message.payload !== null}
          <button
            class="btn ghost small"
            type="button"
            disabled={!repeatable(message)}
            title={repeatable(message) ? undefined : t().messages.notWhole}
            onclick={onrepublish}
          >
            <Icon name="send" size={13} />{t().messages.publishAgain}
          </button>
        {/if}
      </div>
    </div>
  {/if}
</div>

<style>
  .row:not(:first-child) {
    border-top: 1px solid var(--border);
  }
  .row.open {
    background: var(--surface-2);
  }
  .line {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-width: 0;
    height: 30px;
    padding: 0 12px;
    border: none;
    background: transparent;
    text-align: left;
    cursor: pointer;
  }
  .line:hover {
    background: var(--hover);
  }
  .time {
    flex-shrink: 0;
    color: var(--text-muted);
    font-size: 12px;
  }
  .dir {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    width: 18px;
    color: var(--text-muted);
  }
  .dir.to_gateway {
    color: var(--accent);
  }
  .dir.from_gateway {
    color: var(--series);
  }
  .topic {
    flex-shrink: 0;
    max-width: 42%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-weight: 500;
  }
  .node {
    flex-shrink: 0;
    max-width: 16%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-muted);
    font-size: 12.5px;
  }
  .chip {
    flex-shrink: 0;
    padding: 0 6px;
    border-radius: 9px;
    background: var(--surface-2);
    box-shadow: inset 0 0 0 1px var(--border);
    color: var(--text-2);
    font-size: 11px;
    line-height: 17px;
  }
  .chip.warn {
    background: var(--warning-weak);
    box-shadow: none;
    color: var(--warning-text);
  }
  .ours {
    display: grid;
    place-items: center;
    flex-shrink: 0;
    color: var(--text-muted);
  }
  .payload {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    color: var(--text-2);
  }
  .detail {
    padding: 2px 12px 10px 40px;
  }
  pre {
    margin: 0 0 8px;
    max-height: 360px;
    overflow: auto;
    padding: 10px 12px;
    border-radius: var(--radius-sm);
    background: var(--surface);
    box-shadow: inset 0 0 0 1px var(--border);
    white-space: pre-wrap;
    word-break: break-word;
    -webkit-user-select: text;
    user-select: text;
    cursor: text;
  }
  .foot {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 10px;
  }
  .foot .mono {
    max-width: 50%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    -webkit-user-select: text;
    user-select: text;
  }
  .btn.small {
    height: 26px;
    padding: 0 8px;
    font-size: 12.5px;
  }
  .spacer {
    flex: 1;
  }
</style>
