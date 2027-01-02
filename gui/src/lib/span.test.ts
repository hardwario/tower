import { beforeEach, describe, expect, it, vi } from "vitest";
import { live } from "./live.svelte";
import { Span } from "./span.svelte";
import { view } from "./view.svelte";

const NOW = 1_800_000_000;
const [HOUR, DAY] = [3600, 86_400];

beforeEach(() => {
  vi.useFakeTimers({ now: NOW * 1000, toFake: ["Date"] });
  live.nowMs = NOW * 1000;
  live.since = NOW - 30 * DAY;
  view.hours = "24";
});

describe("the time that the charts of a page share", () => {
  it("is the last hours until it is moved, and again with one click", () => {
    const span = new Span();
    expect([span.from, span.to, span.end, span.moved, span.hours]).toEqual([NOW - DAY, NOW, null, false, "24"]);
    span.move(-0.5);
    expect([span.from, span.to, span.moved, span.hours]).toEqual([NOW - 1.5 * DAY, NOW - DAY / 2, true, null]);
    span.last();
    expect([span.from, span.to, span.moved]).toEqual([NOW - DAY, NOW, false]);
    span.move(-2);
    span.last("6");
    expect([span.seconds, span.moved, view.hours]).toEqual([6 * HOUR, false, "6"]);
  });

  it("is zoomed around the time pointed at", () => {
    const span = new Span();
    const at = NOW - 18 * HOUR;
    span.zoom(at, 0.5);
    expect(span.seconds).toBe(12 * HOUR);
    // It was a quarter from the left, and still is.
    expect((at - span.from) / span.seconds).toBeCloseTo(0.25);
    // And no further than five minutes, where it stays.
    for (let i = 0; i < 20; i++) span.zoom(at, 0.5);
    expect(span.seconds).toBe(300);
    const { from } = span;
    span.zoom(at, 0.5);
    expect(Math.abs(span.from - from)).toBeLessThan(2);
  });

  it("goes on with the time when its end is now", () => {
    const span = new Span();
    span.zoom(NOW, 0.5);
    expect([span.end, span.seconds, span.moved]).toEqual([null, 12 * HOUR, true]);
    live.nowMs += 60_000;
    expect(span.to).toBe(NOW + 60);
    // Back to the length it had, nothing was moved.
    span.zoom(span.to, 2);
    expect(span.moved).toBe(false);
  });

  it("stays between the beginning of the history and now", () => {
    const span = new Span();
    span.move(3);
    expect([span.from, span.to, span.moved]).toEqual([NOW - DAY, NOW, false]);
    span.move(-100);
    expect([span.from, span.seconds]).toEqual([NOW - 30 * DAY, DAY]);
    span.zoom(NOW - 29 * DAY, 1000);
    expect([span.from, span.to, span.end]).toEqual([NOW - 30 * DAY, NOW, null]);
    // On the first day a chart is longer than the history: it is not shortened by a zoom out.
    live.since = NOW - 2.2 * HOUR;
    const first = new Span();
    expect(first.seconds).toBe(3 * HOUR);
    first.zoom(NOW - HOUR, 2);
    expect([first.seconds, first.moved]).toEqual([3 * HOUR, false]);
  });

  it("is a step of its own length with the arrows", () => {
    const span = new Span();
    span.show(NOW - 10 * HOUR, NOW - 8 * HOUR);
    span.earlier();
    expect([span.from, span.to]).toEqual([NOW - 12 * HOUR, NOW - 10 * HOUR]);
    for (let i = 0; i < 9; i++) span.later();
    expect([span.end, span.seconds]).toEqual([null, 2 * HOUR]);
  });
});
