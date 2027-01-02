import { describe, expect, it } from "vitest";
import { ALL_NODES } from "../preview-data";
import tables from "../preview-tables.json";
import { en } from "./i18n/en";
import {
  asDuration,
  bars,
  breaksAfter,
  byName,
  countText,
  eventText,
  fitted,
  grouped,
  healthText,
  newestFirst,
  propName,
  quantityName,
  settingGroups,
  shownText,
} from "./props";
import type { Node, Prop, PropTable } from "./types";

const TABLES = Object.values(tables) as unknown as PropTable[];
const table = (kind: string) => TABLES.find((t) => t.kind === kind) as PropTable;
const prop = (kind: string, name: string) => table(kind).props.find((p) => p.name === name) as Prop;

describe("the properties of the standard apps", () => {
  it("have names, and their choices too", () => {
    for (const p of TABLES.flatMap((t) => t.props)) {
      expect(en.props.names[p.name], p.name).toBeDefined();
      if (p.access === "event") expect(en.props.events[p.name], p.name).toBeDefined();
      for (const name of p.names ?? []) {
        expect(en.props.values[p.name]?.[name] ?? en.props.values.any[name], `${p.name}=${name}`).toBeDefined();
      }
    }
  });

  it("are grouped by what a person does with them", () => {
    const climate = grouped(table("climate"));
    expect(climate.values.map((p) => p.name)).toEqual([
      "temperature/climate",
      "humidity",
      "co2",
      "tvoc",
      "illuminance",
      "pressure",
    ]);
    expect(climate.others.map((p) => p.name)).toContain("temperature/system");
    expect(grouped(table("actuator")).controls.map((p) => p.name)).toContain("power-relay");
    expect(settingGroups(grouped(table("actuator")).settings)[0]).toMatchObject({
      key: "app",
      props: [{ name: "relay-boot" }],
    });
  });

  it("have a meter's count among the readings, and where it is set among the settings", () => {
    const sensor = grouped(table("sensor"));
    expect(sensor.values.map((p) => p.name).slice(0, 2)).toEqual(["count-a", "count-b"]);
    expect(sensor.controls).toEqual([]);
    expect(settingGroups(sensor.settings)[0].props.map((p) => p.name)).toContain("count-a");
    // The number behind the moisture is for who calibrates the sensor.
    expect(sensor.values.map((p) => p.name)).toContain("moisture");
    expect(sensor.others.map((p) => p.name)).toContain("moisture-raw");
  });

  it("are those that the node has", () => {
    // A Core Module without the Climate Module: its own thermometer is the reading then.
    const bare = grouped(fitted(table("climate"), { "temperature/system": { value: 24.1, ts: 1 } }));
    expect(bare.values.map((p) => p.name)).toEqual(["temperature/system"]);
    expect(bare.others).toEqual([]);
    expect(bare.events.map((p) => p.name)).toContain("button");
    expect(bare.settings.length).toBeGreaterThan(5);
  });

  it("keeps every setting in one group", () => {
    for (const t of TABLES) {
      const { settings } = grouped(t);
      const names = settingGroups(settings).flatMap((g) => g.props.map((p) => p.name));
      expect([...names].sort()).toEqual(settings.map((p) => p.name).sort());
    }
  });
});

describe("a value as a person reads it", () => {
  const temperature = prop("climate", "temperature/climate");

  it("is as long as it is useful", () => {
    expect(shownText(en, temperature, 21.437)).toBe("21.4 °C");
    expect(shownText(en, temperature, 21.43, true)).toBe("21.43 °C");
    expect(shownText(en, prop("climate", "illuminance"), 412.6)).toBe("413 lx");
    expect(shownText(en, prop("thermostat", "demand"), true)).toBe("Heating");
    expect(shownText(en, prop("actuator", "power-relay"), false)).toBe("Off");
    expect(shownText(en, prop("actuator", "strip-effect"), "fire")).toBe("Fire");
    expect(shownText(en, temperature, null)).toBe("-");
  });

  it("names what no dictionary has", () => {
    expect(propName(en, "soil-moisture")).toBe("Soil moisture");
    expect(propName(en, "temperature/left-probe")).toBe("Temperature (left probe)");
    expect(quantityName(en, "temperature/system")).toBe("Temperature");
  });

  it("says long times in words", () => {
    const heartbeat = prop("climate", "heartbeat");
    expect(asDuration(en, heartbeat, 900)).toBe("15 minutes");
    expect(asDuration(en, heartbeat, 60)).toBe(null);
    expect(asDuration(en, heartbeat, 86_400)).toBe("24 hours");
  });
});

describe("events", () => {
  it("are said as what happened", () => {
    expect(eventText(en, "button", "hold")).toBe("Button held");
    expect(eventText(en, "motion", 1)).toBe("Motion");
    expect(eventText(en, "motion", 4)).toBe("Motion, 4 times");
    expect(eventText(en, "doorbell", "rang")).toBe("Doorbell: Rang");
  });

  it("come once, the newest first", () => {
    const e = (ts: number, counter: number) => ({ addr: 1, prop: "button", value: "click", count: 1, counter, ts });
    expect(newestFirst([e(1, 1), e(2, 2), e(1, 1), e(2, 3)]).map((x) => x.counter)).toEqual([3, 2, 1]);
  });
});

it("a signal has bars, and a line breaks after two missed reports", () => {
  expect([null, -60, -80, -95, -110].map(bars)).toEqual([0, 4, 3, 2, 1]);
  const node = { states: { heartbeat: { value: 600, ts: 0 } } };
  expect(breaksAfter(node, 3600, 400)).toBe(1500);
  expect(breaksAfter(node, 30 * 86_400, 400)).toBe(16_200);
});

describe("the nodes", () => {
  it("say when they were heard, and that it is long ago", () => {
    const now = 1_700_000_000_000;
    const heard_ts = now / 1000 - 600;
    expect(healthText(en, { health: "good", heard_ts }, now)).toBe("heard 10 min ago");
    expect(healthText(en, { health: "lost", heard_ts }, now)).toBe("Silent · heard 10 min ago");
    expect(healthText(en, { health: "good", heard_ts }, now + 60_000)).toBe("heard 11 min ago");
  });

  it("are counted, those apart that the gateway has not heard yet", () => {
    const of = (...health: Node["health"][]) => countText(en, health.map((h) => ({ health: h })), true);
    expect(of()).toBeUndefined();
    expect(of("good", "good")).toBe("2 nodes, all reporting");
    expect(of("good", "lost", "late")).toBe("3 nodes, 1 reporting");
    expect(of("unknown", "unknown")).toBe("2 nodes, waiting for reports");
    expect(of("good", "unknown", "lost")).toBe("3 nodes, 1 reporting, 1 not heard yet");
  });

  it("are in the order of their names as the language has it", () => {
    const named = ["Žďár", "chodba", "Cela", "hala"].map((name, i) => ({ ...ALL_NODES[0], addr_num: i, name }));
    expect(byName(en, named, "cs").map((n) => n.name)).toEqual(["Cela", "hala", "chodba", "Žďár"]);
  });
});
