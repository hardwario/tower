import { describe, expect, it } from "vitest";
import { complete, keepLast, logMatches, recall, shellRows, type LogLine, type ShellLine } from "./console-lines";
import type { Completions, ConsoleLine, LogSaid, ShellSaid } from "./types";

const log = (said: LogSaid): LogLine => ({ seq: 1, ts_ms: 0, ...said });
const shell = (seq: number, said: ShellSaid): ShellLine => ({ seq, ts_ms: 0, ...said });
const record = (level: "Error" | "Info" | "Debug") =>
  log({ kind: "record", uptime_us: 1, level, module: "radio", message: "Joined" });

describe("the log's filter", () => {
  it("keeps to the level and the text", () => {
    expect(logMatches(record("Debug"), "", "Trace")).toBe(true);
    expect(logMatches(record("Debug"), "", "Info")).toBe(false);
    expect(logMatches(record("Error"), "", "Error")).toBe(true);
    expect(logMatches(record("Info"), "RADIO: joined", "Trace")).toBe(true);
    expect(logMatches(record("Info"), "left", "Trace")).toBe(false);
  });

  it("shows an event with the ordinary records, and trouble always", () => {
    const event = log({ kind: "event", name: "button", fields: [["count", "3"]] });
    expect(logMatches(event, "count=3", "Info")).toBe(true);
    expect(logMatches(event, "", "Warn")).toBe(false);
    expect(logMatches(log({ kind: "lost", records: 4 }), "left", "Error")).toBe(true);
  });
});

describe("the shell", () => {
  it("puts an answer together that came in pieces", () => {
    const rows = shellRows([
      shell(1, { kind: "sent", line: "help" }),
      shell(2, { kind: "text", text: "sys", joined: false }),
      shell(3, { kind: "text", text: "tem", joined: true }),
      shell(4, { kind: "text", text: "radio", joined: false }),
      shell(5, { kind: "done", result: "NotFound" }),
    ]);
    expect(rows.map((r) => ("text" in r ? r.text : r.kind))).toEqual(["help", "system", "radio", "done"]);
    expect(rows.map((r) => r.seq)).toEqual([1, 2, 4, 5]);
  });

  it("is not pushed out by the log", () => {
    const lines: ConsoleLine[] = [
      shell(1, { kind: "sent", line: "help" }),
      ...[2, 3, 4].map((seq) => ({ ...record("Info"), seq })),
    ];
    expect(keepLast(lines, 2).map((l) => l.seq)).toEqual([1, 3, 4]);
    expect(keepLast(lines, 9)).toBe(lines);
  });
});

describe("Tab", () => {
  const item = (text: string) => ({ text, then: " ", kind: "Menu" as const });
  const found = (kept: string, common: string, ...items: string[]): Completions => ({
    asked: `${kept}s`,
    kept,
    common,
    items: items.map(item),
    more: false,
  });

  it("completes the one there is", () => {
    expect(complete(found("radio ", "status", "status"))).toEqual({ before: "radio status ", choices: [] });
  });

  it("goes as far as all of them agree, and offers them", () => {
    const done = complete(found("", "s", "system", "settings"));
    expect(done.before).toBe("s");
    expect(done.choices.map((c) => c.text)).toEqual(["system", "settings"]);
    expect(complete(found("", "")).before).toBe("s");
  });
});

describe("the arrow keys", () => {
  const sent = ["help", "system status", "system reset", "radio status"];

  it("walk through the commands that begin alike, and back to the line", () => {
    expect(recall(sent, "", null, -1)).toBe(3);
    expect(recall(sent, "sys", null, -1)).toBe(2);
    expect(recall(sent, "sys", 2, -1)).toBe(1);
    expect(recall(sent, "sys", 1, -1)).toBe(1);
    expect(recall(sent, "sys", 1, 1)).toBe(2);
    expect(recall(sent, "sys", 2, 1)).toBe(null);
  });
});
