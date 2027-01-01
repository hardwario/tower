// The console's lines as the page shows them: which pane one belongs to, the log's filter, the shell's
// answer put together, and what Tab does to the line being written. Pure, so the unit tests cover it.

import type { Completions, ConsoleLine, Level, LogSaid, ShellSaid } from "./types";

/** The lines kept of the log and of the shell, as the service keeps them (`CONSOLE_LINES`). */
export const KEPT = 5000;

export type LogLine = ConsoleLine & LogSaid;
export type ShellLine = ConsoleLine & ShellSaid;

const SHELL = new Set<ConsoleLine["kind"]>(["sent", "text", "done", "unanswered", "hole", "endless"]);

export function isShell(line: ConsoleLine): line is ShellLine {
  return SHELL.has(line.kind);
}

/** The last lines of each pane: a board that logs without a pause does not push out the shell's answers. */
export function keepLast(lines: ConsoleLine[], kept = KEPT): ConsoleLine[] {
  const shell = lines.reduce((n, l) => n + (isShell(l) ? 1 : 0), 0);
  let drop = { shell: shell - kept, log: lines.length - shell - kept };
  if (drop.shell <= 0 && drop.log <= 0) return lines;
  return lines.filter((l) => (isShell(l) ? drop.shell-- <= 0 : drop.log-- <= 0));
}

/** The least severe level shown. */
export type Least = Exclude<Level, "Debug">;

/** What the filter offers. */
export const LEAST: Least[] = ["Trace", "Info", "Warn", "Error"];

const SEVERITY: Record<Level, number> = { Error: 0, Warn: 1, Info: 2, Debug: 3, Trace: 4 };

/** Whether the log shows a line, as `tower console` has it. */
export function logMatches(line: LogLine, query: string, least: Least): boolean {
  const q = query.trim().toLowerCase();
  const has = (text: string) => !q || text.toLowerCase().includes(q);
  switch (line.kind) {
    case "record":
      return SEVERITY[line.level] <= SEVERITY[least] && has(`${line.module}: ${line.message}`);
    // What the app prints has no severity, and neither has an event: they go with the ordinary records.
    case "print":
      return SEVERITY[least] >= SEVERITY.Info && has(line.text);
    case "event":
      return SEVERITY[least] >= SEVERITY.Info && has(eventText(line));
    case "connected":
    case "started":
      return has(line.firmware);
    case "moved":
      return has(line.port);
    // Trouble explains what is missing, so it is always there.
    case "lost":
    case "mismatch":
    case "framing":
      return true;
  }
}

export function eventText(event: { name: string; fields: [string, string][] }): string {
  return [event.name, ...event.fields.map(([k, v]) => `${k}=${v}`)].join(" ");
}

/** A record's time since the board started, in seconds: `12.345`. */
export function uptimeText(us: number): string {
  return (us / 1_000_000).toFixed(3);
}

/** One row of the shell: the command and what came of it. */
export type ShellRow =
  | { seq: number; ts_ms: number; kind: "sent" | "text"; text: string }
  | { seq: number; ts_ms: number; kind: "done"; result: Extract<ShellSaid, { kind: "done" }>["result"] }
  | Extract<ShellLine, { kind: "unanswered" | "hole" | "endless" }>;

/** The shell's rows: a text that came in two pieces is one row. */
export function shellRows(lines: ShellLine[]): ShellRow[] {
  const rows: ShellRow[] = [];
  for (const line of lines) {
    const last = rows.at(-1);
    if (line.kind === "text" && line.joined && last?.kind === "text") {
      rows[rows.length - 1] = { ...last, text: last.text + line.text };
    } else if (line.kind === "text") {
      rows.push({ seq: line.seq, ts_ms: line.ts_ms, kind: "text", text: line.text });
    } else if (line.kind === "sent") {
      rows.push({ seq: line.seq, ts_ms: line.ts_ms, kind: "sent", text: line.line });
    } else {
      rows.push(line);
    }
  }
  return rows;
}

/** What Tab does: the line up to the cursor, and what is left to choose from. */
export interface Completed {
  before: string;
  choices: Completions["items"];
}

/** One candidate completes the line; of several, what they all begin with, and the list to choose from. */
export function complete(found: Completions): Completed {
  const [only, ...rest] = found.items;
  if (!only) return { before: found.asked, choices: [] };
  if (!rest.length) return { before: found.kept + only.text + only.then, choices: [] };
  return { before: found.common ? found.kept + found.common : found.asked, choices: found.items };
}

/** The sent commands the arrow keys walk through: those that begin as the line did, `step` away. */
export function recall(history: string[], began: string, at: number | null, step: -1 | 1): number | null {
  let i = (at ?? history.length) + step;
  while (i >= 0 && i < history.length) {
    if (history[i].startsWith(began)) return i;
    i += step;
  }
  return step < 0 ? at : null;
}
