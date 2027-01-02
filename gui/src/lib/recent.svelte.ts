// The newest event of every node, for the lists: what a button or a motion detector has to say is not a
// value but what happened last.

import { api, on } from "./api";
import type { EventSample } from "./types";

class Recent {
  private events = $state.raw<Record<number, EventSample>>({});

  async start(): Promise<void> {
    await on("node-event", (e) => this.add([e]));
    try {
      this.add(await api.events({ limit: 500 }));
    } catch {
      // No history: the events from now on will do.
    }
  }

  private add(events: EventSample[]): void {
    const next = { ...this.events };
    for (const e of events) if (!next[e.addr] || next[e.addr].ts <= e.ts) next[e.addr] = e;
    this.events = next;
  }

  of(addr: number): EventSample | undefined {
    return this.events[addr];
  }
}

export const recent = new Recent();
