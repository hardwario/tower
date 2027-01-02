// The open console mirrored in the window (docs/gui/design.md, *Console*): its state, its lines, and what
// the page keeps while another one is open: the filters, the line being written, the commands sent.

import { api, on } from "./api";
import { isShell, keepLast, type Least, type LogLine, type ShellLine } from "./console-lines";
import { SeqFeed } from "./seq-feed.svelte";
import type { ConsoleLine, ConsoleState } from "./types";

const HISTORY_KEY = "tower-playground.console.history";
const HISTORY_KEPT = 200;

function readHistory(): string[] {
  try {
    const lines: unknown = JSON.parse(localStorage.getItem(HISTORY_KEY) ?? "[]");
    return Array.isArray(lines) ? lines.filter((l): l is string => typeof l === "string") : [];
  } catch {
    return [];
  }
}

class ConsoleStore {
  /** `null`: no console is open. */
  state = $state.raw<ConsoleState | null>(null);
  feed = new SeqFeed<ConsoleLine>(async () => {
    const events = this.events;
    const { console, lines } = await api.console();
    // An event that came meanwhile is newer.
    if (events === this.events) this.state = console;
    return lines;
  }, keepLast);
  /** The log's filter. */
  query = $state("");
  least = $state<Least>("Trace");
  /** The line in the prompt. */
  line = $state("");
  /** The commands sent, oldest first. */
  history = $state.raw<string[]>(readHistory());
  private events = 0;

  async start(): Promise<void> {
    await on("console", ({ console, lines }) => {
      this.events++;
      this.state = console;
      this.feed.receive(lines);
    });
    await this.feed.load();
  }

  /** Open it on a board; the lines of another board go. */
  async open(port: string): Promise<void> {
    await api.openConsole(port);
    await this.feed.load();
  }

  async close(): Promise<void> {
    await api.closeConsole();
  }

  async restart(): Promise<void> {
    await api.consoleRestart();
  }

  async clear(): Promise<void> {
    await api.clearConsole();
    this.feed.clear();
  }

  /** Send the line in the prompt. One that was not sent comes back, unless the next one is written already. */
  async run(): Promise<void> {
    const line = this.line.trim();
    if (!line) return;
    this.line = "";
    this.history = [...this.history.filter((l) => l !== line), line].slice(-HISTORY_KEPT);
    try {
      localStorage.setItem(HISTORY_KEY, JSON.stringify(this.history));
    } catch {
      // Private mode: the history lasts until the app closes.
    }
    try {
      await api.consoleRun(line);
    } catch (e) {
      this.line ||= line;
      throw e;
    }
  }

  get log(): LogLine[] {
    return this.feed.items.filter((l): l is LogLine => !isShell(l));
  }

  get shell(): ShellLine[] {
    return this.feed.items.filter(isShell);
  }
}

export const consoleStore = new ConsoleStore();
