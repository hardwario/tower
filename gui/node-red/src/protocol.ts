// What the app's service (`crates/hub/src/flows.rs`) and this program say to each other: one JSON object a
// line, the service's on the standard input, ours on the standard output. The token and the broker's password
// come this way, not as arguments or in the environment the program starts with, which other programs can read.

/** The first line: what to run with. */
export interface Config {
  /** The user's folder: the flows, their logins, the nodes they added. */
  dir: string;
  /** What opens the editor and its API. New for each run of the app. */
  token: string;
  /** The port to listen on, if it is free; then the next ones, then any. */
  port: number;
  /** The pages that may show the editor in a frame: the app's window. */
  frames: string[];
  mqtt: { url: string; username: string; password: string; prefix: string };
  language: "en" | "cs" | "sk" | "de" | "pl";
  /** Show the flows without running them: they ended Node-RED twice in a row. */
  safe: boolean;
}

/** A later line. */
export interface Command {
  /** A code that opens the editor in the browser, once. */
  code: string;
}

/** What we say. */
export type Said =
  | { ready: { port: number } }
  | { log: { level: "error" | "warn" | "info"; text: string } }
  /** The flows run: at the start, or once the user deployed them after a start without them (`safe`). */
  | { flows: "started" }
  /** Every two seconds, so the service can tell a busy Node-RED from one that hangs. */
  | { alive: true };

export function say(said: Said): void {
  process.stdout.write(`${JSON.stringify(said)}\n`);
}
