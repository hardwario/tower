import { describe, expect, test } from "vitest";
import tables from "../preview-tables.json";
import { fitted } from "./props";
import { topicsOf, type Described } from "./topics";
import type { PropTable } from "./types";

const table = (kind: string) => Object.values(tables as unknown as Record<string, PropTable>).find((t) => t.kind === kind) as PropTable;
const node = (kind: string, has: string[]): Described => {
  const states = Object.fromEntries(has.map((name) => [name, { value: 21.5, ts: 1 }]));
  return { addr: "0x0000ab12", name: "garage", table: fitted(table(kind), states), states };
};

describe("the topics of a node", () => {
  test("are those it has said something of, and its events", () => {
    const topics = topicsOf("tower/", node("climate", ["temperature/climate", "heartbeat"]));
    expect(topics.find((t) => t.prop.name === "temperature/climate")).toMatchObject({
      says: "tower/nodes/0x0000ab12/state/temperature/climate",
      takes: null,
    });
    expect(topics.map((t) => t.prop.name)).toContain("button");
    expect(topics.map((t) => t.prop.name)).not.toContain("co2");
    expect(topics.map((t) => t.prop.name)).not.toContain("heartbeat");
  });

  test("of a control say where to send a value, with the one it has as the example", () => {
    const target = topicsOf("", node("thermostat", ["setpoint"])).find((t) => t.prop.name === "setpoint");
    expect(target?.takes).toEqual({ topic: "nodes/0x0000ab12/set/setpoint", example: "21.5" });
  });
});
