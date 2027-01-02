import { describe, expect, it } from "vitest";
import { ALL_NODES, TABLES } from "../preview-data";
import { en } from "./i18n/en";
import { silenced } from "./notices.svelte";
import {
  actionOf,
  asText,
  daysText,
  happened,
  ideas,
  ifSaid,
  lasting,
  mentions,
  newRule,
  problemOf,
  propAt,
  ruleName,
  settable,
  tableAt,
  thenSaid,
  typed,
  triggerOf,
  watched,
  whenSaid,
} from "./rules";
import type { Prop, Rule, Trigger } from "./types";

const net = { nodes: ALL_NODES, tables: TABLES };
const of = (kind: string) => ALL_NODES.find((n) => n.kind === kind) as (typeof ALL_NODES)[number];
const prop = (kind: string, name: string) => propAt(net, { addr: of(kind).addr, prop: name }) as Prop;
const when = (w: Trigger) => asText(whenSaid(en, net, w));

describe("a rule in words", () => {
  it("says what starts it", () => {
    const co2 = triggerOf(of("climate").addr, prop("climate", "co2"));
    expect(when(co2)).toBe("living room: CO₂ above 1,200 ppm");
    expect(when({ ...co2, for_ms: 300_000 } as Trigger)).toBe("living room: CO₂ above 1,200 ppm for 5 min");
    const click = triggerOf(of("button").addr, prop("button", "button"));
    expect(when(click)).toBe("kitchen: Button clicked");
    expect(when({ ...click, times: 2, within_ms: 2000 } as Trigger)).toBe("kitchen: Button clicked 2× within 2 s");
    expect(when({ kind: "silent", addr: of("motion").addr })).toBe("hallway: Goes silent");
    expect(when({ kind: "time", at: { hour: 6, minute: 5 }, days: 0x1f })).toMatch(/^0?6:05.*, on weekdays$/);
  });

  it("says what it does", () => {
    const at = { kind: "set", addr: of("thermostat").addr, prop: "setpoint" } as const;
    const then = (a: Parameters<typeof thenSaid>[2]) => asText(thenSaid(en, net, a));
    expect(then({ ...at, to: { value: 18.5 } })).toBe("bedroom: Target temperature: 18.5 °C");
    expect(then({ ...at, to: { add: -2 } })).toBe("bedroom: Target temperature down by 2 °C");
    expect(then({ kind: "set", addr: of("actuator").addr, prop: "power-relay", to: "toggle" })).toBe("garage: Power relay: toggle");
    expect(then({ kind: "wait", ms: 90_000 })).toBe("Wait 90 s");
  });

  it("does not need the node", () => {
    const gone = thenSaid(en, net, { kind: "set", addr: "0x0000beef", prop: "power-relay", to: { value: true } });
    expect(gone).toMatchObject({ gone: true, node: "0xbeef", text: "Power relay: On" });
  });

  it("names the days and the times", () => {
    expect(daysText(en, 0x7f)).toBe("every day");
    expect(daysText(en, 0x60)).toBe("at the weekend");
    expect(daysText(en, 0b101)).toBe("Mon, Wed");
    expect([0, 45_000, 60_000, 90_000, 7_200_000].map(lasting)).toEqual(["0 s", "45 s", "1 min", "90 s", "2 h"]);
    const condition = { kind: "time", from: { hour: 22, minute: 0 }, to: { hour: 6, minute: 0 }, days: 0x7f } as const;
    expect(ifSaid(en, net, condition).text).toMatch(/ to /);
  });

  it("is a name for it, and what the user is told", () => {
    const rule = { ...newRule(net), then: [{ kind: "notify", text: "" } as const] };
    expect(ruleName(en, net, { ...rule, name: "Mine" })).toBe("Mine");
    expect(ruleName(en, net, rule)).toContain(" → ");
    const warm = triggerOf(of("climate").addr, prop("climate", "temperature/climate"));
    expect(happened(en, net, warm, 24.5)).toBe("living room: Temperature: 24.5 °C");
    expect(happened(en, net, warm, undefined)).toBe("living room: Temperature above 26 °C");
  });
});

describe("a new rule", () => {
  it("is about what the nodes have", () => {
    // What should happen nobody has said yet.
    expect(newRule(net)).toMatchObject({ when: { addr: net.nodes[0].addr }, then: [] });
    expect(problemOf(newRule(net))).toBe("nothing");
    expect(newRule({ nodes: [], tables: {} }).when.kind).toBe("time");
    for (const node of ALL_NODES) {
      const table = tableAt(net, node.addr);
      const { events, values } = watched(table);
      expect(events[0].name).toBe(events.some((e) => e.name === node.kind) ? node.kind : events[0].name);
      for (const p of [...events, ...values]) expect(when(triggerOf(node.addr, p))).toContain(": ");
      for (const p of settable(table)) expect(actionOf(node.addr, p)).toMatchObject({ kind: "set", prop: p.name });
    }
  });

  it("is about a node when it begins on the node's page", () => {
    const relay = newRule(net, of("actuator").addr);
    expect(relay.then).toMatchObject([{ kind: "set", addr: of("actuator").addr }]);
    expect(relay.when).not.toMatchObject({ addr: of("actuator").addr });
    const moved = newRule(net, of("motion").addr);
    expect(moved).toMatchObject({ when: { addr: of("motion").addr, prop: "motion" }, then: [] });
    expect([relay, moved].map((r) => mentions(r, of("motion").addr))).toEqual([false, true]);
  });

  it("has ideas for these nodes only", () => {
    const keys = (nodes: typeof ALL_NODES) => ideas(en, { nodes, tables: TABLES }).map((i) => i.key);
    expect(keys(ALL_NODES)).toEqual(["switch", "light", "air", "night"]);
    expect(keys([of("climate"), of("motion")])).toEqual(["air", "visit", "warm"]);
    expect(keys([])).toEqual([]);
    for (const { rule } of ideas(en, net)) expect(problemOf(rule)).toBeNull();
  });

  it("is not kept while something is missing", () => {
    const rule = newRule(net, of("actuator").addr);
    expect(problemOf(rule)).toBeNull();
    const problem = (part: Partial<Rule>) => problemOf({ ...rule, ...part });
    expect(problem({ then: [{ kind: "wait", ms: 1000 }] })).toBe("nothing");
    expect(problem({ when: { kind: "time", at: { hour: 1, minute: 0 }, days: 0 } })).toBe("days");
    expect(problem({ pause_ms: NaN })).toBe("number");
  });
});

it("a number's field says what was taken from it", () => {
  const field = (valueAsNumber: number) => ({ value: "as typed", valueAsNumber });
  for (const [number, min, taken] of [
    [2.5, 0, 2.5],
    [-5, 0, 0],
    [-5, undefined, -5],
    [NaN, 0, 0],
  ] as const) {
    const f = field(number);
    expect(typed(f, min)).toBe(taken);
    expect(f.value).toBe(String(taken));
  }
});

it("a node that was heard and is lost now is news, once", () => {
  const nodes = [
    { addr: "a", health: "lost" },
    { addr: "b", health: "lost" },
    { addr: "c", health: "lost" },
    { addr: "d", health: "good" },
  ] as const;
  expect(silenced({ a: "good", b: "lost", c: "unknown", d: "late" }, [...nodes])).toEqual(["a"]);
});
