import { describe, expect, it } from "vitest";
import { tokens, pretty } from "./json-tokens";
import {
  addrOf, again, isRequestTopic, normalizePrefix, publishable, repeatable, shortTopic, textMatches, topicMatches,
} from "./topic-filter";
import type { MqttMessage } from "./types";

function message(topic: string, payload: string | null): MqttMessage {
  return {
    seq: 1,
    ts_ms: 0,
    topic,
    payload,
    size: payload?.length ?? 0,
    truncated: false,
    retained: false,
    qos: 0,
    direction: "from_gateway",
    ours: false,
  };
}

describe("topic filter", () => {
  it("normalizes the prefix as the bridge does", () => {
    expect(normalizePrefix("tower")).toBe("tower/");
    expect(normalizePrefix("/a/b/")).toBe("a/b/");
    expect(normalizePrefix("")).toBe("");
    expect(shortTopic("tower/gateway/status", "tower/")).toBe("gateway/status");
    expect(shortTopic("other/x", "tower/")).toBe("other/x");
  });

  it("matches MQTT wildcards", () => {
    expect(topicMatches("nodes/+/state/#", "nodes/0x1/state/temperature/climate")).toBe(true);
    expect(topicMatches("nodes/+/state/#", "nodes/0x1/state")).toBe(true);
    expect(topicMatches("nodes/+/event/+", "nodes/0x1/event/a/b")).toBe(false);
    expect(topicMatches("#", "anything/at/all")).toBe(true);
    expect(topicMatches("a/b", "a/b/c")).toBe(false);
  });

  it("filters by words or by an MQTT filter", () => {
    const m = message("tower/nodes/0x0000ab12/event/click", '{"value":1,"count":3}');
    expect(textMatches("", m, "tower/")).toBe(true);
    expect(textMatches("CLICK count", m, "tower/")).toBe(true);
    expect(textMatches("click relay", m, "tower/")).toBe(false);
    expect(textMatches("Hall click", m, "tower/", "Hallway")).toBe(true);
    // A colour is a word, not a filter.
    expect(textMatches("#00ff00", { ...m, payload: '{"value":"#00ff00"}' }, "tower/")).toBe(true);
    expect(textMatches("nodes/+/event/#", m, "tower/")).toBe(true);
    expect(textMatches("tower/nodes/+/state/#", m, "tower/")).toBe(false);
  });

  it("knows the request topics and the node topics", () => {
    expect(isRequestTopic("tower/gateway/cmd", "tower/")).toBe(true);
    expect(isRequestTopic("tower/nodes/0x1/set/power-relay", "tower/")).toBe(true);
    expect(isRequestTopic("tower/nodes/0x1/shell/req", "tower/")).toBe(true);
    expect(isRequestTopic("tower/nodes/0x1/state/power-relay", "tower/")).toBe(false);
    expect(isRequestTopic("other/gateway/cmd", "tower/")).toBe(false);
    expect(addrOf("tower/nodes/0x1/state/x", "tower/")).toBe("0x1");
    expect(addrOf("tower/nodes/0x10", "tower/")).toBe("0x10");
    expect(addrOf("tower/gateway/stats", "tower/")).toBe(null);
    expect(addrOf("other/nodes/0x1", "tower/")).toBe(null);
    expect(publishable("a/b")).toBe(true);
    expect(publishable("a/+")).toBe(false);
    expect(publishable("")).toBe(false);
  });
});

describe("json tokens", () => {
  it("splits JSON and keeps every character", () => {
    const text = '{"value": 21.5, "ok": true, "name": "a\\"b"}';
    const t = tokens(text);
    expect(t.map((x) => x.text).join("")).toBe(text);
    expect(t.find((x) => x.kind === "key")?.text).toBe('"value"');
    expect(t.find((x) => x.kind === "number")?.text).toBe("21.5");
    expect(t.find((x) => x.kind === "literal")?.text).toBe("true");
  });

  it("survives text that is not JSON", () => {
    const text = 'plain "unterminated';
    expect(tokens(text).map((x) => x.text).join("")).toBe(text);
    expect(pretty("not json")).toBe("not json");
    expect(pretty('{"a":1}')).toBe('{\n  "a": 1\n}');
  });
});

describe("a message to publish again", () => {
  const message = (topic: string, payload: string | null, truncated = false): MqttMessage => ({
    seq: 1,
    ts_ms: 0,
    topic,
    payload,
    size: 0,
    truncated,
    retained: false,
    qos: 1,
    direction: "other",
    ours: false,
  });

  it("gives a request a new id, and leaves everything else", () => {
    const request = '{"id":"u1","op":"node_list"}';
    const sent = JSON.parse(again(message("tower/gateway/cmd", request), "tower/"));
    expect(sent.op).toBe("node_list");
    expect(sent.id).toMatch(/^[A-Za-z0-9_.-]{1,64}$/);
    expect(sent.id).not.toBe("u1");
    expect(again(message("other/gateway/cmd", request), "tower/")).toBe(request);
    expect(again(message("tower/nodes/0x0000ab10/set/led", "true"), "tower/")).toBe("true");
    expect(again(message("tower/gateway/cmd", "{broken"), "tower/")).toBe("{broken");
  });

  it("takes only what is there as a whole", () => {
    expect(repeatable(message("a", "1"))).toBe(true);
    expect(repeatable(message("a", null))).toBe(false);
    expect(repeatable(message("a", "1", true))).toBe(false);
    expect(repeatable(message("a", '{"key":"<redacted>"}'))).toBe(false);
  });
});
