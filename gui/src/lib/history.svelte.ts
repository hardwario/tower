// The values of some properties over the last hours or days, for a chart: read from the history once, and
// kept current by what the nodes say.

import { api, follow } from "./api";
import { reading, type Point } from "./chart";
import { live } from "./live.svelte";
import type { Series, StateSample, Values } from "./types";

export interface Window {
  from: number;
  to: number;
}

const now = () => Math.floor(Date.now() / 1000);

export interface Wanted {
  series: Series[];
  /** How much time (seconds). */
  span: number;
  /** When it ends (Unix seconds); without it, now, and it goes on with the time. */
  end?: number | null;
  points: number;
}

/** What is asked for while a chart is being moved waits this long for the next move (ms). */
const SETTLES = 80;

/**
 * Follow the history of what `wanted` names, for as long as the component that calls this is there (call
 * it while the component is set up). The values reach further than the window.
 */
export function followHistory(wanted: () => Wanted) {
  let values = $state.raw<Values[]>([]);
  let loading = $state(true);
  let error = $state.raw<unknown>(null);
  let to = $state(now());
  // Only another question is asked again, not a list made anew.
  const question = $derived.by(() => {
    const { series, span, end = null, points } = wanted();
    const read = reading(span, end, points);
    // What was not there yet when it was read.
    const minute = read.from !== null && read.from + read.length > live.nowMs / 1000 ? Math.floor(live.nowMs / 60_000) : 0;
    return JSON.stringify({ series, minute, ...read });
  });

  $effect(() => {
    const { series, from, length, points } = JSON.parse(question) as { series: Series[] } & ReturnType<typeof reading>;
    let current = true;
    const said: StateSample[] = [];
    const sample = (s: StateSample) => {
      if (!series.some((w) => w.addr === s.addr && w.prop === s.prop)) return;
      said.push(s);
      if (!loading) values = values.map((v) => added(v, s, length));
    };
    const streams = from === null ? [follow("node-state", sample), follow("radio", sample)] : [];
    loading = true;
    const read = async () => {
      await Promise.all(streams.map((s) => s.ready));
      const until = from === null ? now() + 1 : from + length;
      try {
        const read = series.length ? await api.history(series, until - length, until, points) : [];
        if (!current) return;
        // What was said while it was read.
        values = said.reduce((all, s) => all.map((v) => added(v, s, length)), read);
        error = null;
        if (from === null) to = until;
      } catch (e) {
        if (current) error = e;
      } finally {
        if (current) loading = false;
      }
    };
    const wait = setTimeout(read, from === null ? 0 : SETTLES);
    return () => {
      current = false;
      clearTimeout(wait);
      for (const { stop } of streams) stop();
    };
  });

  // The window goes on with the time, as often as it shows.
  $effect(() => {
    const at = Math.floor(live.nowMs / 1000);
    if (!loading && !wanted().end && at - to > Math.max(wanted().span / 500, 2)) to = at;
  });

  return {
    /** In the order they were asked for. */
    get values() {
      return values;
    },
    get loading() {
      return loading;
    },
    get error() {
      return error;
    },
    get window(): Window {
      const { span, end } = wanted();
      return { from: (end ?? to) - span, to: end ?? to };
    },
    of(series: Series): Values | undefined {
      return values.find((v) => v.addr === series.addr && v.prop === series.prop);
    },
  };
}

/** With what a node says now, without what has left the last `span` seconds since. */
export function added(values: Values, s: StateSample, span: number): Values {
  if (values.addr !== s.addr || values.prop !== s.prop) return values;
  const value = typeof s.value === "boolean" ? Number(s.value) : s.value;
  if (typeof value !== "number") return values;
  const last = values.points.at(-1);
  if (last && last[0] >= s.ts) return values;
  const points: Point[] = [...values.points, [s.ts, value, value, value]];
  // The line comes from the last point before them.
  const cut = points.findIndex((p) => p[0] >= s.ts - span) - 1;
  if (cut <= 0) return { ...values, points };
  return { ...values, before: points[cut - 1][3], points: points.slice(cut) };
}
