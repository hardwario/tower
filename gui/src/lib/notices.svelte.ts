// What the user is told without asking (docs/gui/design.md, *Notifications*): what the rules say, a node that
// went silent, a gateway that stopped, a node that joined. In the window while it is looked at, in the system's
// notifications otherwise; the last three can be turned off.

import { untrack } from "svelte";
import { api, on } from "./api";
import { explain, shortAddr } from "./format";
import { fill, t } from "./i18n/index.svelte";
import type { IconName } from "./icons";
import { live } from "./live.svelte";
import { nav } from "./nav.svelte";
import { nodeName } from "./props";
import { happened } from "./rules";
import { overall } from "./status";
import type { Health, Node, RuleLine, Settings } from "./types";

export interface Notice {
  id: number;
  icon: IconName;
  title: string;
  body: string;
  /** Leads to what it is about. */
  open?: () => void;
}

/** How long one stays in the window, and how many at once. */
const SHOWN_MS = 12_000;
const AT_ONCE = 4;

/** The nodes that were heard in `before` and count as lost now. */
export function silenced(before: Record<string, Health>, nodes: Pick<Node, "addr" | "health">[]): string[] {
  return nodes.filter((n) => n.health === "lost" && ["good", "late"].includes(before[n.addr])).map((n) => n.addr);
}

class Notices {
  shown = $state.raw<Notice[]>([]);
  private seq = 0;

  /** From now on; `live` is there already. What it knows is followed, not the events it learns it from: those
   * come to their listeners in any order. */
  async start(): Promise<void> {
    await on("rule-log", (lines) => lines.forEach((line) => this.ofRule(line)));
    $effect.root(() => {
      let heard: Record<string, Health> = {};
      $effect(() => {
        const silent = silenced(heard, live.nodes);
        heard = Object.fromEntries(live.nodes.map((n) => [n.addr, n.health]));
        untrack(() => silent.forEach((addr) => this.ofSilent(addr)));
      });
      $effect(() => {
        const addr = live.join;
        if (addr) untrack(() => this.ofJoin(addr));
      });
      let online = false;
      $effect(() => {
        const state = overall(live.gateway, live.link, live.status, false);
        // Starting again after a change of the settings is no news.
        if (state.tone === "idle") return;
        const was = online;
        online = state.tone === "good";
        if (was && !online) untrack(() => this.ofGateway(t().status[state.key]));
      });
    });
  }

  tell(notice: Omit<Notice, "id">): void {
    const id = ++this.seq;
    this.shown = [...this.shown, { ...notice, id }].slice(-AT_ONCE);
    setTimeout(() => this.dismiss(id), SHOWN_MS);
    if (!document.hasFocus()) void api.notify(notice.title, notice.body);
  }

  dismiss(id: number): void {
    this.shown = this.shown.filter((n) => n.id !== id);
  }

  /** What the user asked for did not work, and the place where they did has no room to say so. */
  failed = (e: unknown): void => this.tell({ icon: "warning", title: explain(t(), e), body: "" });

  private ofRule(line: RuleLine): void {
    if (line.what !== "notify") return;
    const text = line.text || happened(t(), live, line.rule.when, line.value);
    this.tell({
      icon: "bell",
      title: line.rule.name || text,
      body: line.rule.name ? text : "",
      open: () => nav.open("rules"),
    });
  }

  private ofSilent(addr: string): void {
    const node = live.nodes.find((n) => n.addr === addr);
    if (!node || !this.wanted("node_lost")) return;
    this.tell({
      icon: "warning",
      title: fill(t().notices.nodeLost, { node: nodeName(t(), node) }),
      body: t().nodes.healthHint.lost,
      open: () => nav.openNode(node.addr_num),
    });
  }

  private ofGateway(body: string): void {
    if (!this.wanted("gateway_lost")) return;
    this.tell({ icon: "radio", title: t().notices.gatewayLost, body, open: () => nav.open("dashboard") });
  }

  private ofJoin(addr: string): void {
    // The list of the nodes says it itself, to who looks at it.
    const seen = nav.tab === "nodes" && nav.node === null && document.hasFocus();
    if (seen || !this.wanted("pairing")) return;
    const node = live.nodes.find((n) => n.addr === addr);
    this.tell({
      icon: "check",
      title: fill(t().notices.joined, { node: node ? nodeName(t(), node) : shortAddr(addr) }),
      body: "",
      open: () => nav.open("nodes"),
    });
  }

  private wanted(kind: keyof Settings["notifications"]): boolean {
    return live.settings?.notifications[kind] ?? false;
  }
}

export const notices = new Notices();
