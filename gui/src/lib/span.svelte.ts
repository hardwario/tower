// Which stretch of time a page looks at: the last hours or days (the choice of the whole app), or any other as
// far back as the history goes, moved and zoomed in its charts (`moving.ts`) or step by step. All charts of a
// page share one.

import type { Window } from "./history.svelte";
import { live } from "./live.svelte";
import { view, type Hours } from "./view.svelte";

/** The shortest stretch (seconds): nodes report every minute at the most. */
const SHORTEST = 300;

const now = () => Math.floor(Date.now() / 1000);

export class Span {
  /** When it ends (Unix seconds); `null`: now, and it goes on with the time. */
  end = $state<number | null>(null);
  /** The moment pointed at (Unix seconds): every chart shows what it has there. */
  at = $state<number | null>(null);
  /** The part that is being chosen with the pointer. */
  choosing = $state.raw<Window | null>(null);
  /** How long it is, once it was zoomed. */
  private length = $state<number | null>(null);

  get seconds(): number {
    return this.length ?? (this.end === null ? view.span : Number(view.hours) * 3600);
  }

  get from(): number {
    return this.to - this.seconds;
  }

  get to(): number {
    return this.end ?? Math.floor(live.nowMs / 1000);
  }

  /** It is not the last hours or days. */
  get moved(): boolean {
    return this.end !== null || this.length !== null;
  }

  /** The choice it is as long as, if any. */
  get hours(): Hours | null {
    return this.length === null ? view.hours : null;
  }

  /** The last hours or days again, until now. */
  last(hours: Hours = view.hours): void {
    view.hours = hours;
    this.end = this.length = null;
  }

  earlier(): void {
    this.end = this.from;
  }

  later(): void {
    const to = this.to + this.seconds;
    this.end = to < now() - 60 ? to : null;
  }

  /** From `from` to `to`, as near to it as the history allows. */
  show(from: number, to: number): void {
    const last = now();
    // A chart of the first day is longer than the history.
    const first = Math.min(live.since ?? last, last - view.span);
    const length = Math.round(Math.min(Math.max(to - from, SHORTEST), last - first));
    const end = Math.round(Math.min(Math.max(to, first + length), last));
    // Moved to the end it goes on with the time.
    this.end = end < last - length / 500 ? end : null;
    this.length = this.end === null && Math.abs(length - view.span) < view.span / 100 ? null : length;
  }

  /** `part` of its length later, or earlier. */
  move(part: number): void {
    this.show(this.from + part * this.seconds, this.to + part * this.seconds);
  }

  /** `factor` times as long, where `at` stays in its place. */
  zoom(at: number, factor: number): void {
    const { from, seconds } = this;
    const length = Math.max(SHORTEST, seconds * factor);
    const start = at - ((at - from) / seconds) * length;
    this.show(start, start + length);
  }

  /** As it was when it was asked for: for a question that should not be asked again each second. */
  fixed(): { from_ts: number; to_ts: number | undefined } {
    const to = this.end ?? now();
    return { from_ts: to - this.seconds, to_ts: this.end ?? undefined };
  }
}
