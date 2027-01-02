// What the charts show: how much time, and which lines beside the values. One choice for the whole app,
// remembered on this machine.

import { filled } from "./chart";
import { live } from "./live.svelte";

export const HOURS = ["1", "6", "24", "168", "720", "2160", "8760"] as const;
export type Hours = (typeof HOURS)[number];

/** A line across the chart: at the least, the mean and the greatest of the values shown. */
export const LEVELS = ["min", "mean", "max"] as const;
export type Level = (typeof LEVELS)[number];

const TIME = "tower-playground.chart.hours";
const LINES = "tower-playground.chart.levels";

class View {
  private kept = $state<Hours>(HOURS.find((h) => h === stored(TIME)) ?? "24");
  levels = $state.raw<Level[]>(LEVELS.filter((l) => stored(LINES)?.split(",").includes(l)));
  /** In seconds, of a chart that ends now. */
  readonly span = $derived(soFar(Number(this.kept) * 3600));

  get hours(): Hours {
    return this.kept;
  }

  set hours(hours: Hours) {
    this.kept = hours;
    store(TIME, hours);
  }

  /** Draw a line, or no longer. */
  toggle(level: Level): void {
    this.levels = LEVELS.filter((l) => this.levels.includes(l) !== (l === level));
    store(LINES, this.levels.join());
  }
}

/** The last `span` seconds, or less: a chart of a day is not empty for most of the first one. */
export function soFar(span: number): number {
  return live.since === null ? span : filled(span, live.nowMs / 1000 - live.since);
}

function stored(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

function store(key: string, value: string): void {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Private mode: the choice lasts as long as the window.
  }
}

export const view = new View();
