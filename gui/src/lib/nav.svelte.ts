// Which page is open. A page that leads to another one (the console of a board) sets it here.

import { ctrl } from "./i18n/index.svelte";
import type { IconName } from "./icons";

export type Tab =
  | "dashboard"
  | "nodes"
  | "rules"
  | "flows"
  | "history"
  | "messages"
  | "devices"
  | "console"
  | "connect"
  | "settings"
  | "manual";

/** The pages, in the order of the menu. */
export const PAGES: { key: Tab; icon: IconName }[] = [
  { key: "dashboard", icon: "gauge" },
  { key: "nodes", icon: "nodes" },
  { key: "rules", icon: "rules" },
  { key: "flows", icon: "flow" },
  { key: "history", icon: "history" },
  { key: "messages", icon: "message" },
  { key: "devices", icon: "usb" },
  { key: "console", icon: "terminal" },
  { key: "connect", icon: "link" },
  { key: "settings", icon: "sliders" },
  { key: "manual", icon: "book" },
];

export const MAC = /^Mac/.test(navigator.platform);

/** The key of a page, with Command or Ctrl: the first nine by their place, the settings as in other programs. */
const keyOf = (page: Tab) => (page === "settings" ? "," : String(PAGES.findIndex((p) => p.key === page) + 1));

/** How a page is opened from the keyboard: "⌘1", "Ctrl+1". */
export function shortcut(page: Tab): string {
  return page === "manual" ? "F1" : MAC ? `⌘${keyOf(page)}` : `${ctrl()}+${keyOf(page)}`;
}

/** The page that a key opens. A digit by its place on the keyboard: on a Czech one it is a letter. */
export function pageFor(e: Pick<KeyboardEvent, "key" | "code" | "metaKey" | "ctrlKey" | "altKey" | "shiftKey">): Tab | undefined {
  if (e.altKey || e.shiftKey) return undefined;
  if (e.key === "F1") return "manual";
  if (MAC ? !e.metaKey || e.ctrlKey : !e.ctrlKey || e.metaKey) return undefined;
  const key = e.key === "," ? "," : /^Digit([1-9])$/.exec(e.code)?.[1];
  return PAGES.find((p) => p.key !== "manual" && keyOf(p.key) === key)?.key;
}

/** Nothing of a page is open: its own overview. */
const OVERVIEW = null;

class Nav {
  tab = $state<Tab>("dashboard");
  /** What is open on the Nodes page: a node by its address number, the gateway, or the list. */
  node = $state<number | "gateway" | typeof OVERVIEW>(OVERVIEW);
  /** What to open in the card of a board once the Devices page shows it. */
  board = $state.raw<{ port: string; panel: "flash" | "pair" } | null>(null);

  /** The open chapter of the manual: a page's has the page's name. */
  chapter = $state("start");

  /** Open a page at its overview. */
  open(tab: Tab): void {
    this.tab = tab;
    this.node = OVERVIEW;
  }

  openNode(node: number | "gateway"): void {
    this.tab = "nodes";
    this.node = node;
  }

  openManual(chapter: string): void {
    this.chapter = chapter;
    this.open("manual");
  }

  /** Choose firmware for a board, or pair it by cable. */
  openBoard(port: string, panel: "flash" | "pair"): void {
    this.board = { port, panel };
    this.open("devices");
  }
}

export const nav = new Nav();
