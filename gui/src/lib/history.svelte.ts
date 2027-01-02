// The values of some properties over the last hours or days, for a chart: read from the history once, and
// kept current by what the nodes say.

import { api, follow } from "./api";
import type { Point } from "./chart";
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

/**
 * Follow the history of what `wanted` names, for as long as the component that calls this is there (call
 * it while the component is set up).
 */
export function followHistory(wanted: () => Wanted) {
  let values = $state.raw<Values[]>([]);
  let loading = $state(true);
  let error = $state.raw<unknown>(null);
  let to = $state(now());
  const span = $derived(wanted().span);
  // Only another question is asked again, not a list made anew.
  const question = $derived(JSON.stringify(wanted()));

  $effect(() => {
    const { series, span, end, points } = JSON.parse(question) as Wanted;
    let current = true;
    const said: StateSample[] = [];
    const sample = (s: StateSample) => {
      if (end || !series.some((w) => w.addr === s.addr && w.prop === s.prop)) return;
      said.push(s);
      if (!loading) values = values.map((v) => added(v, s, span));
    };
    const streams = [follow("node-state", sample), follow("radio", sample)];
    loading = true;
    void Promise.all(streams.map((s) => s.ready)).then(async () => {
      try {
        const until = end ?? now() + 1;
        const read = series.length ? await api.history(series, until - span, until, points) : [];
        if (!current) return;
        // What was said while it was read.
        values = said.reduce((all, s) => all.map((v) => added(v, s, span)), read);
        [to, error] = [until, null];
      } catch (e) {
        if (current) error = e;
      } finally {
        if (current) loading = false;
      }
    });
    return () => {
      current = false;
      for (const { stop } of streams) stop();
    };
  });

  // The window goes on with the time, as often as it shows.
  $effect(() => {
    const at = Math.floor(live.nowMs / 1000);
    if (!loading && !wanted().end && at - to > Math.max(span / 500, 2)) to = at;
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
      return { from: to - span, to };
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
