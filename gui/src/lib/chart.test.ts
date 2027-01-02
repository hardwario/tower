import { describe, expect, it } from "vitest";
import {
  clockFloor,
  filled,
  heldOn,
  holding,
  linePath,
  nearest,
  pieces,
  reading,
  stats,
  stretchOf,
  timeTicks,
  valueTicks,
  within,
  type Point,
} from "./chart";

const at = (ts: number, v = 0): Point => [ts, v, v, v];

it("a chart is as long as there is something to show", () => {
  const [minute, hour, day] = [60, 3600, 86_400];
  expect(filled(day, 0)).toBe(10 * minute);
  expect(filled(day, 2.5 * hour)).toBe(3 * hour);
  expect(filled(day, 30 * day)).toBe(day);
  expect(filled(hour, 2.5 * hour)).toBe(hour);
  expect(filled(720 * hour, 5 * day)).toBe(7 * day);
});

describe("the ticks", () => {
  it("are round numbers around the values", () => {
    expect(valueTicks(20.3, 23.9)).toEqual([20, 21, 22, 23, 24]);
    expect(valueTicks(0, 1)).toEqual([0, 0.25, 0.5, 0.75, 1]);
    expect(valueTicks(412, 1180)).toEqual([400, 600, 800, 1000, 1200]);
    // No label says 23.3 for 23.25, nor 939 twice.
    expect(valueTicks(23.02, 23.43, 2, 1)).toEqual([23, 23.5]);
    expect(valueTicks(938.2, 939.1, 4, 0)).toEqual([938, 939, 940]);
    expect(valueTicks(21.2, 21.3, 4, 1)).toEqual([21.2, 21.3]);
    // A value that does not change is in the middle.
    const same = valueTicks(21.5, 21.5);
    expect(same[0]).toBeLessThan(21.5);
    expect(same.at(-1)).toBeGreaterThan(21.5);
  });

  it("are at round hours, and at midnight for days", () => {
    const from = new Date(2027, 0, 1, 10, 7).getTime() / 1000;
    const hours = timeTicks(from, from + 6 * 3600, 6);
    expect(hours.step).toBe(3600);
    expect(hours.ticks.map((t) => new Date(t * 1000).getHours())).toEqual([11, 12, 13, 14, 15, 16]);
    const days = timeTicks(from, from + 7 * 86_400, 8);
    expect(days.ticks).toHaveLength(7);
    expect(days.ticks.every((t) => new Date(t * 1000).getHours() === 0)).toBe(true);
    expect(timeTicks(from, from + 365 * 86_400, 8).ticks.length).toBeLessThanOrEqual(8);
  });

  it("are at midnight and at round hours on the days when the clock changes", () => {
    const zone = process.env.TZ;
    process.env.TZ = "Europe/Prague";
    for (const [month, day] of [[2, 28], [9, 31]]) {
      const from = new Date(2027, month, day - 3).getTime() / 1000;
      const days = timeTicks(from, from + 7 * 86_400, 8).ticks;
      expect(days.every((t) => new Date(t * 1000).getHours() === 0)).toBe(true);
      const night = new Date(2027, month, day - 1, 20).getTime() / 1000;
      for (const hours of [6, 12, 24, 48]) {
        const { ticks } = timeTicks(night, night + hours * 3600, 8);
        expect(new Set(ticks).size).toBe(ticks.length);
        expect(ticks).toEqual([...ticks].sort((a, b) => a - b));
      }
    }
    process.env.TZ = zone;
  });

  it("stay where they are while the time passes", () => {
    const from = new Date(2027, 0, 1, 10, 7).getTime() / 1000;
    const before = timeTicks(from, from + 30 * 86_400, 6).ticks;
    const after = timeTicks(from + 86_400, from + 31 * 86_400, 6).ticks;
    expect(after.filter((t) => before.includes(t)).length).toBeGreaterThanOrEqual(before.length - 1);
  });
});

describe("the line", () => {
  it("breaks where nothing was said for long", () => {
    const line = pieces([at(0), at(10), at(20), at(100), at(110)], 30);
    expect(line.map((p) => p.length)).toEqual([3, 2]);
    expect(pieces([], 30)).toEqual([]);
  });

  it("goes straight, or in steps", () => {
    expect(linePath([[0, 1], [10, 2.04]])).toBe("M0 1L10 2");
    expect(linePath([[0, 1], [10, 2]], true)).toBe("M0 1H10V2");
  });
});

describe("what is under the pointer", () => {
  it("is the nearest point", () => {
    const points = [at(0), at(10), at(20)];
    expect(nearest(points, 14)?.[0]).toBe(10);
    expect(nearest(points, 16)?.[0]).toBe(20);
    expect(nearest(points, -5)?.[0]).toBe(0);
    expect(nearest(points, 99)?.[0]).toBe(20);
    expect(nearest([], 5)).toBeUndefined();
  });

  it("is what still holds, of a value that is reported when it changes", () => {
    const relay = { addr: 1, prop: "power-relay", before: 0, points: [at(10, 1), at(20, 0)] };
    expect([5, 10, 15, 25].map((t) => holding(relay, t))).toEqual([0, 1, 1, 0]);
  });
});

it("says the least, the greatest and the mean", () => {
  expect(stats([[0, 2, 1, 3], [1, 4, 3, 9]])).toEqual({ min: 1, max: 9, mean: 3 });
  expect(stats([])).toBeNull();
});

describe("what was on", () => {
  const values = (points: Point[], before: number | null = null) => ({ points, before }) as Parameters<typeof heldOn>[0];

  it("holds until it is said to be off", () => {
    expect(heldOn(values([at(10, 1), at(20, 0), at(30, 1)]), 0, 40)).toEqual([[10, 20], [30, 40]]);
  });

  it("was on already when the chart begins", () => {
    expect(heldOn(values([at(15, 0)], 1), 10, 40)).toEqual([[10, 15]]);
    expect(heldOn(values([at(5, 1), at(8, 0), at(9, 1), at(15, 0)]), 10, 40)).toEqual([[10, 15]]);
    expect(heldOn(values([], 1), 10, 40)).toEqual([[10, 40]]);
    expect(heldOn(values([], 0), 10, 40)).toEqual([]);
  });

  it("counts a point that stands for both as on", () => {
    expect(heldOn(values([[10, 0.4, 0, 1], at(20, 0)]), 0, 40)).toEqual([[10, 20]]);
  });
});

describe("what is read for a window", () => {
  it("reaches beyond it on both sides, is fine enough, and seldom changes while it moves", () => {
    for (const span of [300, 3600, 5000, 86_400, 30 * 86_400]) {
      const asked = new Set<number>();
      for (let moved = 0; moved < span; moved += span / 97) {
        const end = 1_800_000_000 + Math.round(moved);
        const { from, length, points } = reading(span, end, 400);
        if (from === null) throw new Error("it ends at a time");
        expect(from).toBeLessThanOrEqual(end - span - span / 4);
        expect(from + length).toBeGreaterThanOrEqual(end + span / 4);
        expect(length / points).toBeLessThanOrEqual(span / 400);
        expect(Number.isInteger(from)).toBe(true);
        asked.add(from);
      }
      expect(asked.size).toBeLessThanOrEqual(3);
    }
    expect(reading(86_400, null, 400)).toEqual({ from: null, length: 131_072, points: 800 });
  });

  it("draws the points in it, and its line goes on to the next ones", () => {
    const points = [at(10), at(20), at(30), at(40)];
    const ts = (all: Point[]) => all.map((p) => p[0]);
    const { shown, drawn } = within(points, 15, 30);
    expect([ts(shown), ts(drawn)]).toEqual([[20, 30], [10, 20, 30, 40]]);
    expect(ts(within(points, 0, 100).drawn)).toEqual([10, 20, 30, 40]);
    // Between two points, after the last, before the first.
    expect([ts(within(points, 22, 28).shown), ts(within(points, 22, 28).drawn)]).toEqual([[], [20, 30]]);
    expect(ts(within(points, 50, 60).drawn)).toEqual([40]);
    expect(ts(within(points, 0, 5).drawn)).toEqual([10]);
    expect(within([], 0, 5)).toEqual({ shown: [], drawn: [] });
  });
});

it("a bar stands for a round stretch of the clock on the wall", () => {
  expect(stretchOf(86_400, 48)).toBe(1800);
  expect(stretchOf(7 * 86_400, 48)).toBe(6 * 3600);
  expect(stretchOf(600, 48)).toBe(60);
  const noon = new Date(2027, 5, 7, 12, 34, 56).getTime() / 1000;
  expect(clockFloor(noon, 86_400)).toBe(new Date(2027, 5, 7).getTime() / 1000);
  expect(clockFloor(noon, 1800)).toBe(new Date(2027, 5, 7, 12, 30).getTime() / 1000);
});

it("what comes after the time shown is not on yet", () => {
  const values = { addr: 1, prop: "power-relay", before: 0, points: [at(10, 1), at(20, 0), at(70, 1), at(80, 0)] };
  expect(heldOn(values, 0, 50)).toEqual([[10, 20]]);
  expect(heldOn(values, 15, 75)).toEqual([[15, 20], [70, 75]]);
});
