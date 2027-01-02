// The arithmetic of a chart over time: its ticks, its lines, what is under the pointer. Pure, unit-tested;
// `TimeChart.svelte` and `Sparkline.svelte` draw it.

import type { Values } from "./types";

/** `[ts, mean, min, max]`, as the history has it. */
export type Point = Values["points"][number];

/**
 * About `count` round numbers from `min` to `max`, with room around the values. `decimals`: as many as are
 * shown, so that no label is rounded to what is not there.
 */
export function valueTicks(min: number, max: number, count = 4, decimals = 12): number[] {
  if (!(max > min)) {
    // One value, or none: a line in the middle.
    const around = Math.max(Math.abs(min) * 0.05, 1);
    return valueTicks(min - around, max + around, count, decimals);
  }
  const rough = Math.max((max - min) / count, 10 ** -decimals);
  const power = 10 ** Math.floor(Math.log10(rough));
  // A sum of such fractions is a hair off.
  const hair = 1e-9;
  const whole = (s: number) => Math.abs(Number(s.toFixed(decimals)) - s) < hair * s;
  const step = [1, 2, 2.5, 5, 10].map((m) => m * power).find((s) => s >= rough * (1 - hair) && whole(s)) ?? 10 * power;
  const first = Math.floor(min / step + hair);
  const last = Math.ceil(max / step - hair);
  return Array.from({ length: last - first + 1 }, (_, i) => Number(((first + i) * step).toPrecision(12)));
}

const MINUTE = 60;
const HOUR = 3600;
const DAY = 86_400;
const STEPS = [
  MINUTE, 2 * MINUTE, 5 * MINUTE, 10 * MINUTE, 15 * MINUTE, 30 * MINUTE,
  HOUR, 2 * HOUR, 3 * HOUR, 6 * HOUR, 12 * HOUR, DAY, 2 * DAY, 7 * DAY, 14 * DAY, 30 * DAY, 60 * DAY, 90 * DAY, 180 * DAY,
];

/** `span` seconds, or the round time that holds it all where there is a history of only `age` seconds. */
export function filled(span: number, age: number): number {
  return Math.min(span, STEPS.find((s) => s >= Math.max(age, 10 * MINUTE)) ?? span);
}

/** The room a label under the axis needs, in pixels. */
export const TICK_WIDTH = 62;

/** Times (Unix seconds) at round hours and days of the computer's clock, `count` at the most. */
export function timeTicks(from: number, to: number, count: number): { ticks: number[]; step: number } {
  const step = STEPS.find((s) => (to - from) / s <= count) ?? 365 * DAY;
  const ticks: number[] = [];
  const days = Math.max(1, step / DAY);
  const begin = new Date(from * 1000);
  const [year, month] = [begin.getFullYear(), begin.getMonth()];
  // Counted from a fixed day, so that the ticks stay where they are while the time passes.
  const first = begin.getDate() - ((Date.UTC(year, month, begin.getDate()) / 1000 / DAY) % days);
  for (let day = first; new Date(year, month, day).getTime() / 1000 <= to; day += days) {
    // By the clock on the wall: the day on which it changes has an hour more or less.
    for (let s = 0; s < DAY; s += step) ticks.push(new Date(year, month, day, 0, 0, s).getTime() / 1000);
  }
  // Once each: two times of the hour that the clock leaves out in spring are the same moment.
  return { ticks: [...new Set(ticks)].filter((t) => t >= from && t <= to), step };
}

/** The pieces of a line: it breaks where nothing was said for longer than `gap` seconds. */
export function pieces(points: Point[], gap: number): Point[][] {
  const all: Point[][] = [];
  let last = -Infinity;
  for (const p of points) {
    if (p[0] - last > gap) all.push([]);
    all[all.length - 1].push(p);
    last = p[0];
  }
  return all;
}

/** An SVG path through points, straight from one to the next, or in steps (a value that holds). */
export function linePath(points: [number, number][], step = false): string {
  return points
    .map(([x, y], i) => {
      const to = `${round(x)} ${round(y)}`;
      if (i === 0) return `M${to}`;
      return step ? `H${round(x)}V${round(y)}` : `L${to}`;
    })
    .join("");
}

const round = (x: number) => Math.round(x * 10) / 10;

/** The point nearest to a time: the crosshair's. */
export function nearest(points: Point[], ts: number): Point | undefined {
  let low = 0;
  let high = points.length;
  while (low < high) {
    const mid = (low + high) >> 1;
    if (points[mid][0] < ts) low = mid + 1;
    else high = mid;
  }
  const [before, after] = [points[low - 1], points[low]];
  if (!before || !after) return before ?? after;
  return ts - before[0] <= after[0] - ts ? before : after;
}

/**
 * The value that holds at a time, of a property that is reported when it changes: the last one before
 * it.
 */
export function holding(values: Values, ts: number): number | null {
  let found = values.before;
  for (const [at, , , max] of values.points) {
    if (at > ts) break;
    found = max;
  }
  return found;
}

/** When something was on, from `from` to `to`: what it was last holds until it says something else. */
export function heldOn(values: Values, from: number, to: number): [number, number][] {
  const all: [number, number][] = [];
  let since = values.before ? from : null;
  for (const [ts, , min, max] of values.points) {
    if (ts < from) {
      since = max ? from : null;
      continue;
    }
    if (max && since === null) since = ts;
    // A point that stands for both counts as on.
    if (!max && !min && since !== null) {
      all.push([since, ts]);
      since = null;
    }
  }
  if (since !== null) all.push([since, to]);
  return all;
}

/** The least, the greatest and the mean of what is shown. */
export function stats(points: Point[]): { min: number; max: number; mean: number } | null {
  if (!points.length) return null;
  return {
    min: Math.min(...points.map((p) => p[2])),
    max: Math.max(...points.map((p) => p[3])),
    mean: points.reduce((sum, p) => sum + p[1], 0) / points.length,
  };
}
