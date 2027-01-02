// The rules' log as the window mirrors it, and the rule being written (docs/gui/design.md, *Rules*). The rules
// themselves are `live.rules`.

import { api, on } from "./api";
import { SeqFeed } from "./seq-feed.svelte";
import type { Rule, RuleLine } from "./types";

/** The log lines the window keeps, as many as the service. */
const LINES = 500;

class Rules {
  feed = new SeqFeed<RuleLine>(api.ruleLog, (lines) => lines.slice(-LINES));
  /** What the form has, a new object with every change; it stays while the user looks something up on another
   * page. */
  draft = $state.raw<Rule | null>(null);

  /** When each rule was last done (Unix seconds), since the app started. */
  readonly ran = $derived(
    Object.fromEntries(
      this.feed.items.filter((l) => l.what === "started" && l.ended === "done").map((l) => [l.rule.id, l.ts_ms / 1000]),
    ),
  );

  async start(): Promise<void> {
    await on("rule-log", (lines) => this.feed.receive(lines));
    await this.feed.load();
  }

  /** What the form began with. */
  private begun: string | null = null;

  /** Whether the form has something that was not saved. */
  get unsaved(): boolean {
    return this.draft !== null && JSON.stringify(this.draft) !== this.begun;
  }

  /** Open the form with `rule`. */
  edit(rule: Rule): void {
    this.begun = JSON.stringify(rule);
    this.draft = rule;
  }
}

export const rules = new Rules();
