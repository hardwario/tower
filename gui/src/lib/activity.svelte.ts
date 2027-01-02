// How often something happened at the nodes over the last hours or days, for a bar chart: counted by the
// history, and again when something happens.

import { api, follow } from "./api";
import { clockFloor, reading, stretchOf } from "./chart";
import { live } from "./live.svelte";
import type { Wanted, Window } from "./history.svelte";
import type { Activity } from "./types";

/** What is counted, all of `series` together. */
export type Counted = Pick<Activity, "stretch" | "counts">;

/**
 * Call it while a component is set up: it follows for as long as that is there. `points` is how many bars there
 * are at the most: each stands for a round stretch of the clock, where it stays while the time passes.
 */
export function followActivity(wanted: () => Wanted) {
  let read = $state.raw<Counted | null>(null);
  let error = $state.raw<unknown>(null);
  let happened = $state(0);
  const minute = $derived(Math.floor(live.nowMs / 60_000));
  const stretch = $derived(stretchOf(wanted().span, wanted().points));
  const window = $derived.by((): Window => {
    const { span, end } = wanted();
    const to = clockFloor((end ?? minute * 60 + 60) - 1, stretch) + stretch;
    return { from: to - Math.ceil(span / stretch) * stretch, to };
  });
  const question = $derived.by(() => {
    const { series, end } = wanted();
    if (!end) return JSON.stringify({ series, stretch, ...window });
    const around = reading(window.to - window.from, window.to, 1);
    const from = clockFloor(around.from ?? 0, stretch);
    const to = from + (Math.ceil(around.length / stretch) + 1) * stretch;
    // What had not happened yet when it was read.
    return JSON.stringify({ series, stretch, from, to, minute: to > minute * 60 ? minute : 0 });
  });
  // (Zoomed, it shows the old bars until the new ones are there.)
  const activity = $derived(read && { ...read, counts: read.counts.filter(([ts]) => ts >= window.from && ts < window.to) });

  const followed = $derived(JSON.stringify(wanted().end ? [] : wanted().series));
  $effect(() => {
    const series = JSON.parse(followed) as Wanted["series"];
    return follow("node-event", (e) => {
      if (!series.some((w) => w.addr === e.addr && w.prop === e.prop)) return;
      // Its event reaches the history's file within a second.
      setTimeout(() => happened++, 1200);
    }).stop;
  });

  $effect(() => {
    const { series, stretch, from, to } = JSON.parse(question) as { series: Wanted["series"]; stretch: number } & Window;
    void happened;
    let current = true;
    api.activity(series, from, to, (to - from) / stretch).then(
      (all) => {
        if (current) [read, error] = [together(all, stretch), null];
      },
      (e) => current && (error = e),
    );
    return () => (current = false);
  });

  return {
    get activity() {
      return activity;
    },
    get window() {
      return window;
    },
    get error() {
      return error;
    },
    get total() {
      return activity?.counts.reduce((sum, [, n]) => sum + n, 0) ?? 0;
    },
  };
}

function together(all: Activity[], stretch: number): Counted {
  const counts = new Map<number, number>();
  for (const [begin, n] of all.flatMap((a) => a.counts)) counts.set(begin, (counts.get(begin) ?? 0) + n);
  return { stretch, counts: [...counts].sort((a, b) => a[0] - b[0]) };
}
