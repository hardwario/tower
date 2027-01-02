// Which stretch of time a page looks at: the last hours or days (the choice of the whole app), or as long a
// stretch before them, step by step back to where the history begins.

import { live } from "./live.svelte";
import { view } from "./view.svelte";

const now = () => Math.floor(Date.now() / 1000);

export class Span {
  /** When it ends (Unix seconds); `null`: now, and it goes on with the time. */
  end = $state<number | null>(null);

  get seconds(): number {
    return this.end === null ? view.span : Number(view.hours) * 3600;
  }

  get from(): number {
    return this.to - this.seconds;
  }

  get to(): number {
    return this.end ?? Math.floor(live.nowMs / 1000);
  }

  earlier(): void {
    this.end = this.from;
  }

  later(): void {
    const to = this.to + this.seconds;
    this.end = to < now() - 60 ? to : null;
  }

  /** As it was when it was asked for: for a question that should not be asked again each second. */
  fixed(): { from_ts: number; to_ts: number | undefined } {
    const to = this.end ?? now();
    return { from_ts: to - this.seconds, to_ts: this.end ?? undefined };
  }
}
