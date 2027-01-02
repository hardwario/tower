// The Messages page's topic helpers (docs/gui/design.md, *Messages*): the prefix as the bridge normalizes
// it, MQTT wildcard matching for the filter box, and the request topics the bridge refuses
// retained. Pure, so the unit tests cover them.

import type { MqttMessage } from "./types";

/** `tower_mqtt::topics::normalize_prefix`: no slashes around it, one after; empty stays empty. */
export function normalizePrefix(prefix: string): string {
  const p = prefix.replace(/^\/+|\/+$/g, "");
  return p ? `${p}/` : "";
}

/** The topic under the prefix, or the whole topic outside it. */
export function shortTopic(topic: string, prefix: string): string {
  return prefix && topic.startsWith(prefix) ? topic.slice(prefix.length) : topic;
}

/** Whether an MQTT topic filter (`+` one level, `#` the rest) matches a topic. */
export function topicMatches(filter: string, topic: string): boolean {
  const f = filter.split("/");
  const t = topic.split("/");
  for (let i = 0; i < f.length; i++) {
    if (f[i] === "#") return i === f.length - 1;
    if (i >= t.length) return false;
    if (f[i] !== "+" && f[i] !== t[i]) return false;
  }
  return f.length === t.length;
}

/**
 * The filter box: with `+` or `#` for a whole level, an MQTT filter on the topic (under the prefix or
 * whole); otherwise words that must all appear in the topic, the payload or the node's name, case ignored
 * (`#00ff00` is a word).
 */
export function textMatches(query: string, message: MqttMessage, prefix: string, name = ""): boolean {
  const q = query.trim();
  if (!q) return true;
  if (!/\s/.test(q) && q.split("/").some((level) => level === "+" || level === "#")) {
    return topicMatches(q, message.topic) || topicMatches(q, shortTopic(message.topic, prefix));
  }
  const haystack = `${message.topic}\n${name}\n${message.payload ?? ""}`.toLowerCase();
  return q
    .toLowerCase()
    .split(/\s+/)
    .every((word) => haystack.includes(word));
}

/** The address of the node whose topic it is (`nodes/{addr}` and under it). */
export function addrOf(topic: string, prefix: string): string | null {
  if (prefix && !topic.startsWith(prefix)) return null;
  return /^nodes\/([^/]+)/.exec(shortTopic(topic, prefix))?.[1] ?? null;
}

/** A request topic: the bridge refuses it retained (the MQTT API, *Retained*). */
export function isRequestTopic(topic: string, prefix: string): boolean {
  if (prefix && !topic.startsWith(prefix)) return false;
  const rest = shortTopic(topic, prefix);
  return rest === "gateway/cmd" || /^nodes\/[^/]+\/set\/[^/]+$/.test(rest) || /^nodes\/[^/]+\/shell\/req$/.test(rest);
}

/** What the service writes in place of a secret value (`tower_mqtt::payload::redact_secrets`). */
const REDACTED = '"<redacted>"';

/** Whether a message can be published again: the whole of it is here, as text and with its secrets. */
export function repeatable(m: MqttMessage): boolean {
  return m.payload !== null && !m.truncated && !m.payload.includes(REDACTED);
}

/**
 * A message's payload to publish again. A request gets a new id: the bridge drops one it has seen as a
 * redelivery (the MQTT API, *Request ids*).
 */
export function again(m: MqttMessage, prefix: string): string {
  const payload = m.payload ?? "";
  if (!isRequestTopic(m.topic, prefix)) return payload;
  try {
    const request: unknown = JSON.parse(payload);
    if (request && typeof request === "object" && "id" in request) {
      return JSON.stringify({ ...request, id: crypto.randomUUID() });
    }
  } catch {
    // Not a request the bridge would take either.
  }
  return payload;
}

/** Whether a topic can be published: not empty, no wildcard, no NUL. */
export function publishable(topic: string): boolean {
  return topic.length > 0 && !/[+#\u0000]/.test(topic);
}
