import { describe, expect, it } from "vitest";
import { ago, clock, explain, health, nameBytes, remaining, shortAddr, uptime } from "./format";
import { cs } from "./i18n/cs";
import { en } from "./i18n/en";
import type { Node } from "./types";

function node(heard: number | null, heartbeat?: number): Node {
  return {
    addr: "0x0000ab12",
    addr_num: 0xab12,
    name: "kitchen",
    kind: "button",
    table: null,
    sleeping: true,
    unnamed: false,
    last_seen: null,
    rssi: null,
    uplinks: 0,
    queued: 0,
    renewing: false,
    pending: [],
    states: heartbeat === undefined ? {} : { heartbeat: { value: heartbeat, ts: 0 } },
    heard_ts: heard,
  };
}

describe("format", () => {
  it("writes relative times", () => {
    const now = 1_000_000_000_000;
    const s = now / 1000;
    expect(ago(en, null, now)).toBe("never");
    expect(ago(en, s - 2, now)).toBe("just now");
    expect(ago(en, s - 42, now)).toBe("42 s ago");
    expect(ago(en, s - 600, now)).toBe("10 min ago");
    expect(ago(cs, s - 7200, now)).toBe("před 2 h");
  });

  it("writes countdowns, uptimes and addresses", () => {
    expect(remaining(en, 45)).toBe("45 seconds");
    expect(remaining(en, 300)).toBe("5 minutes");
    expect(uptime(3725)).toBe("01:02:05");
    expect(uptime(93784)).toBe("1 d 02:03:04");
    expect(shortAddr("0x0000ab12")).toBe("0xab12");
    expect(shortAddr("0x00000012")).toBe("0x0012");
    expect(shortAddr("0x12345678")).toBe("0x12345678");
    expect(nameBytes("kuchyň")).toBe(7);
  });

  it("judges health by the node's heartbeat", () => {
    expect(health(node(null), 1000)).toBe("unknown");
    expect(health(node(0), 1800)).toBe("good");
    expect(health(node(0), 3000)).toBe("late");
    expect(health(node(0), 4000)).toBe("lost");
    expect(health(node(0, 60), 400)).toBe("lost");
  });

  it("translates known error codes and keeps the gateway's words otherwise", () => {
    expect(explain(en, { code: "timeout", message: "x" })).toBe(en.errors.timeout);
    expect(explain(en, { code: "failed", message: "unknown node" })).toBe("unknown node");
    expect(explain(en, "plain")).toBe("plain");
  });
});

describe("clock", () => {
  it("shows the local time with milliseconds", () => {
    const at = new Date(2026, 11, 14, 9, 5, 7, 42).getTime();
    expect(clock(at)).toBe("09:05:07.042");
  });
});
