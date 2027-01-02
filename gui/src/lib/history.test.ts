import { describe, expect, it } from "vitest";
import type { Point } from "./chart";
import { added } from "./history.svelte";
import type { StateSample, Values } from "./types";

const at = (ts: number, v: number): Point => [ts, v, v, v];
const says = (ts: number, value: StateSample["value"], prop = "co2"): StateSample => ({ addr: 1, prop, ts, value });

describe("what a node says now", () => {
  const values: Values = { addr: 1, prop: "co2", before: 400, points: [at(10, 500), at(20, 600), at(30, 700)] };

  it("goes to the end of its line alone", () => {
    expect(added(values, says(40, 800), 100).points.at(-1)).toEqual(at(40, 800));
    expect(added(values, says(40, 800, "humidity"), 100)).toBe(values);
    expect(added(values, says(30, 800), 100)).toBe(values);
    expect(added({ ...values, prop: "power-relay" }, says(40, true, "power-relay"), 100).points.at(-1)).toEqual(at(40, 1));
  });

  it("pushes out what has left the window, and the line still comes from somewhere", () => {
    const moved = added(values, says(45, 800), 20);
    expect(moved.points.map((p) => p[0])).toEqual([20, 30, 45]);
    expect(moved.before).toBe(500);
    // A page left open for weeks.
    let line = values;
    for (let ts = 100; ts < 100_000; ts += 10) line = added(line, says(ts, ts), 1000);
    expect(line.points.length).toBeLessThanOrEqual(102);
  });
});
