// How much time the charts show: one choice for the whole app, remembered on this machine.

import { filled } from "./chart";
import { live } from "./live.svelte";

export const HOURS = ["1", "6", "24", "168", "720"] as const;
export type Hours = (typeof HOURS)[number];

const KEY = "tower-playground.chart.hours";

class View {
  private kept = $state<Hours>(read());
  /** In seconds, of a chart that ends now. */
  readonly span = $derived(soFar(Number(this.kept) * 3600));

  get hours(): Hours {
    return this.kept;
  }

  set hours(hours: Hours) {
    this.kept = hours;
    try {
      localStorage.setItem(KEY, hours);
    } catch {
      // Private mode: the choice lasts as long as the window.
    }
  }
}

/** The last `span` seconds, or less: a chart of a day is not empty for most of the first one. */
export function soFar(span: number): number {
  return live.since === null ? span : filled(span, live.nowMs / 1000 - live.since);
}

function read(): Hours {
  try {
    return HOURS.find((h) => h === localStorage.getItem(KEY)) ?? "24";
  } catch {
    return "24";
  }
}

export const view = new View();
