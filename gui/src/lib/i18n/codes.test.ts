// The codes the service sends and the window explains are written in two languages: this reads them where the
// Rust side has them, so one that is added there without a text here does not go unseen.
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { NOISE, SIGNAL } from "../radio";
import { en } from "./en";

const source = (path: string) => readFileSync(new URL(`../../../../crates/${path}`, import.meta.url), "utf8");

/** The texts a `fn code` answers. */
function codes(path: string): string[] {
  const body = /pub fn code\(&self\) -> &'static str \{([\s\S]*?)\n {4}\}/.exec(source(path))?.[1] ?? "";
  return [...body.matchAll(/=> "(\w+)"/g)].map((m) => m[1]);
}

/** The variants of an enum as serde writes them. */
function variants(path: string, name: string): string[] {
  const body = new RegExp(`pub enum ${name} \\{([\\s\\S]*?)\\n\\}`).exec(source(path))?.[1] ?? "";
  return [...body.matchAll(/^ {4}([A-Z]\w*)/gm)].map((m) =>
    m[1].replace(/(?!^)([A-Z])/g, "_$1").toLowerCase(),
  );
}

describe("the codes of the service", () => {
  it.each(["hub/src/error.rs", "hub/src/devices.rs"])("%s: every error has its text", (path) => {
    const found = codes(path);
    expect(found.length).toBeGreaterThan(10);
    for (const code of found) expect(en.errors, code).toHaveProperty(code);
  });

  it("every reason why the gateway does not run has its text", () => {
    expect(variants("hub/src/state.rs", "RefusedWhy").sort()).toEqual(Object.keys(en.banners.refused).sort());
    expect(variants("hub/src/state.rs", "LostWhy").sort()).toEqual(Object.keys(en.banners.lost).sort());
  });

  it("every reason why Node-RED does not run has its text", () => {
    expect(variants("hub/src/flows.rs", "FlowsWhy").sort()).toEqual(Object.keys(en.flows.failed).sort());
  });

  it("what the history has of the radio has its name", () => {
    const kept = [...source("hub/src/radio.rs").matchAll(/pub const \w+: &str = "(radio\/\w+)"/g)].map((m) => m[1]);
    expect(kept).toEqual([SIGNAL.name, NOISE.name]);
    for (const name of kept) expect(en.props.names, name).toHaveProperty([name]);
  });

  it("the gateway's refusals with a text are codes of the gateway", () => {
    const found = variants("mqtt/src/api/error.rs", "ErrorCode");
    for (const code of Object.keys(en.refusals)) expect(found).toContain(code);
  });

  it("every action that takes the console's board has its text", () => {
    const body = /fn code\(&self\)[\s\S]*?\n {4}\}/.exec(source("hub/src/ports.rs"))?.[0] ?? "";
    const found = [...body.matchAll(/"(\w+)"/g)].map((m) => m[1]);
    expect(found.sort()).toEqual(Object.keys(en.console.aside).sort());
  });
});
