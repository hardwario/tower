// How often something happened at the nodes over the last hours or days, for a bar chart: counted by the
// history, and again when something happens.

import { api, follow } from "./api";
import { live } from "./live.svelte";
import type { Wanted, Window } from "./history.svelte";
import type { Activity } from "./types";

/** What is counted, all of `series` together. */
export type Counted = Pick<Activity, "stretch" | "counts">;

/** Call it while a component is set up: it follows for as long as that is there. */
export function followActivity(wanted: () => Wanted) {
  let activity = $state.raw<Counted | null>(null);
  let window = $state.raw<Window>({ from: 0, to: 1 });
  let error = $state.raw<unknown>(null);
  let happened = $state(0);
  const question = $derived(JSON.stringify(wanted()));
  const minute = $derived(Math.floor(live.nowMs / 60_000));

  $effect(() => {
    const { series, end } = JSON.parse(question) as Wanted;
    return follow("node-event", (e) => {
      if (end || !series.some((w) => w.addr === e.addr && w.prop === e.prop)) return;
      // Its event reaches the history's file within a second.
      setTimeout(() => happened++, 1200);
    }).stop;
  });

  $effect(() => {
    const { series, span, end, points } = JSON.parse(question) as Wanted;
    void happened;
    // Whole stretches of the clock: the bars stay where they are while the time passes.
    const stretch = span / points;
    const to = Math.ceil((end ?? minute * 60 + 60) / stretch) * stretch;
    let current = true;
    api.activity(series, to - span, to, points).then(
      (all) => {
        if (current) [activity, window, error] = [together(all, stretch), { from: to - span, to }, null];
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
  return { stretch: all[0]?.stretch ?? stretch, counts: [...counts].sort((a, b) => a[0] - b[0]) };
}
