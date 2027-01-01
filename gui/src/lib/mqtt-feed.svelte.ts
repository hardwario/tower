// The Messages page's feed in the window (docs/gui/design.md, *Messages*) and what the page keeps while
// another one is open: the pins, the filters, the message being read and the one being written. Started by
// the page's first visit.

import { api, on } from "./api";
import { live } from "./live.svelte";
import { SeqFeed } from "./seq-feed.svelte";
import { again, isNodeTopic, normalizePrefix, textMatches } from "./topic-filter";
import type { Direction, MqttMessage } from "./types";

const PINS_KEY = "tower-playground.messages.pins";
/** Topics offered by the publish form's completion. */
const SEEN_TOPICS = 300;

export interface Draft {
  topic: string;
  payload: string;
  qos: 0 | 1;
  retain: boolean;
}

function readPins(): string[] {
  try {
    const pins: unknown = JSON.parse(localStorage.getItem(PINS_KEY) ?? "[]");
    return Array.isArray(pins) ? pins.filter((p): p is string => typeof p === "string") : [];
  } catch {
    return [];
  }
}

class MqttFeed {
  /** At most `mqtt_log_size` messages. */
  feed = new SeqFeed<MqttMessage>(
    () => api.mqttLog(),
    (items) => items.slice(-(live.settings?.mqtt_log_size ?? 10_000)),
  );
  paused = $state(false);
  /** What the list shows while paused. */
  private frozen = $state.raw<MqttMessage[]>([]);
  pins = $state<string[]>(readPins());

  query = $state("");
  /** The address of the node whose messages are shown; empty: of all. */
  node = $state("");
  direction = $state<"all" | Exclude<Direction, "other">>("all");
  retainedOnly = $state(false);
  /** Keep the newest message in view. */
  follow = $state(true);
  /** The message that is open, by its number. */
  open = $state<number | null>(null);
  /** The form that publishes, and whether it is shown. */
  draft = $state<Draft>({ topic: "", payload: "", qos: 0, retain: false });
  publishing = $state(false);
  private started: Promise<void> | undefined;

  start(): Promise<void> {
    this.started ??= on("mqtt-messages", (batch) => this.feed.receive(batch)).then(() => this.feed.load());
    return this.started;
  }

  /** The messages the list shows: frozen while paused. */
  get view(): MqttMessage[] {
    return this.paused ? this.frozen : this.feed.items;
  }

  /** Those of them that pass the filters. */
  get matching(): MqttMessage[] {
    const { query, node, direction, retainedOnly, prefix } = this;
    if (!query.trim() && !node && direction === "all" && !retainedOnly) return this.view;
    return this.view.filter(
      (m) =>
        (direction === "all" || m.direction === direction) &&
        (!retainedOnly || m.retained) &&
        (!node || isNodeTopic(m.topic, prefix, node)) &&
        textMatches(query, m, prefix),
    );
  }

  clearFilters(): void {
    this.query = this.node = "";
    this.direction = "all";
    this.retainedOnly = false;
  }

  /** The prefix of the gateway's topics, as the bridge writes it. */
  get prefix(): string {
    return normalizePrefix(live.settings?.prefix ?? "");
  }

  /** Messages that came since the pause. */
  get missed(): number {
    if (!this.paused) return 0;
    const last = this.frozen.at(-1)?.seq ?? 0;
    return this.feed.items.filter((m) => m.seq > last).length;
  }

  /** Topics seen, the newest first, for the publish form. */
  get topics(): string[] {
    const seen = new Set<string>();
    const { items } = this.feed;
    for (let i = items.length - 1; i >= 0 && seen.size < SEEN_TOPICS; i--) seen.add(items[i].topic);
    return [...seen];
  }

  pause(): void {
    this.frozen = this.feed.items;
    this.paused = true;
  }

  resume(): void {
    this.paused = false;
    this.frozen = [];
  }

  async clear(): Promise<void> {
    await api.clearMqttLog();
    this.feed.clear();
    this.frozen = [];
    this.open = null;
  }

  /** Open or close a message; an open one stays put (new ones would scroll it away). */
  toggle(seq: number): void {
    this.open = this.open === seq ? null : seq;
    if (this.open !== null) this.follow = false;
  }

  /** Put a message into the form to publish it again. */
  republish(m: MqttMessage): void {
    this.draft = { topic: m.topic, payload: again(m, this.prefix), qos: m.qos === 1 ? 1 : 0, retain: false };
    this.publishing = true;
  }

  togglePin(topic: string): void {
    this.pins = this.pins.includes(topic) ? this.pins.filter((p) => p !== topic) : [...this.pins, topic];
    try {
      localStorage.setItem(PINS_KEY, JSON.stringify(this.pins));
    } catch {
      // Private mode: the pins last until the app closes.
    }
  }

  /** The newest message of a topic. */
  latest(topic: string): MqttMessage | undefined {
    const { items } = this.feed;
    for (let i = items.length - 1; i >= 0; i--) if (items[i].topic === topic) return items[i];
    return undefined;
  }
}

export const mqttFeed = new MqttFeed();
