// The values that a node has been asked to take and has not confirmed yet (docs/gui/design.md, *Values
// and controls*). A listening node confirms in a moment; a sleeping one takes a value after its next
// report, minutes from now. Its control shows the new value all the while, marked as waiting, and the
// node's own report ends it. A value that someone else asked for waits in the gateway's queue, and is
// shown from there.

import { api, on } from "./api";
import { live } from "./live.svelte";
import type { Node } from "./types";

export interface Pending {
  value: unknown;
  /** Why the node will not get it, until the user asks again or dismisses it. */
  error: unknown;
}

interface Asked extends Pending {
  timer: ReturnType<typeof setTimeout> | undefined;
}

/** How much later than it should a node may confirm a value, as its report may need a few attempts. */
const SLACK_S = 30;

class PendingSets {
  private asked = $state<Record<string, Asked>>({});
  private listening: Promise<unknown> | undefined;

  /** What `prop` of a node is being set to. */
  of(node: Pick<Node, "addr_num" | "queue">, prop: string): Pending | undefined {
    const mine = this.asked[key(node.addr_num, prop)];
    if (mine) return mine;
    const queued = node.queue.filter((q) => q.kind === "set" && q.prop === prop).at(-1);
    return queued?.kind === "set" ? { value: queued.value, error: null } : undefined;
  }

  async set(node: Node, prop: string, value: unknown): Promise<void> {
    const addr = node.addr_num;
    this.listening ??= Promise.all([
      on("node-state", (s) => this.reported(s.addr, s.prop, s.value)),
      on("set-rejected", (r) => {
        const asked = this.asked[key(r.addr, r.prop)];
        if (asked && same(asked.value, r.value)) {
          this.fail(asked, { code: "refused", refusal: r.error.code, message: r.error.message });
        }
      }),
    ]);
    const id = key(addr, prop);
    clearTimeout(this.asked[id]?.timer);
    this.asked[id] = { value, error: null, timer: undefined };
    // The proxy: what is written to it is seen.
    const mine = this.asked[id];
    try {
      await this.listening;
      const { confirmed } = await api.setProperty(addr, prop, value);
      if (this.asked[id] !== mine) return; // a newer value, or the report was faster
      if (confirmed) delete this.asked[id];
      else {
        const late = () => this.asked[id] === mine && this.fail(mine, { code: "not_confirmed" });
        mine.timer = setTimeout(late, (confirmsWithin(node) + SLACK_S) * 1000);
      }
    } catch (error) {
      if (this.asked[id] === mine) this.fail(mine, error);
    }
  }

  private fail(asked: Asked, error: unknown): void {
    clearTimeout(asked.timer);
    asked.error = error;
  }

  /**
   * The node said what the value is. Another one than asked for is the old one while the new one still
   * waits for the node, as a node reports everything now and then; after that it is the truth.
   */
  private reported(addr: number, prop: string, value: unknown): void {
    const id = key(addr, prop);
    const asked = this.asked[id];
    if (!asked) return;
    const waits = live.nodes.find((n) => n.addr_num === addr)?.queue.some((q) => q.kind === "set" && q.prop === prop);
    if (same(asked.value, value) || (asked.timer !== undefined && !waits)) this.dismiss(addr, prop);
  }

  dismiss(addr: number, prop: string): void {
    const id = key(addr, prop);
    clearTimeout(this.asked[id]?.timer);
    delete this.asked[id];
  }
}

const key = (addr: number, prop: string) => `${addr}/${prop}`;

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** How long a node may take to confirm a value (seconds): a sleeping one until its next report. */
export function confirmsWithin(node: Pick<Node, "class" | "states">): number {
  const heartbeat = node.states.heartbeat?.value;
  return node.class === "listening" ? 5 : typeof heartbeat === "number" ? heartbeat : 900;
}

export const pending = new PendingSets();
