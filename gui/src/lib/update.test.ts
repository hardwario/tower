import { expect, it } from "vitest";
import { isNewer } from "./update.svelte";

it("knows a newer version", () => {
  expect(isNewer("v1.3.0", "1.2.0")).toBe(true);
  expect(isNewer("v1.10.0", "1.9.9")).toBe(true);
  expect(isNewer("v2.0.0", "1.9.9")).toBe(true);
  expect(isNewer("v1.2.0", "1.2.0")).toBe(false);
  expect(isNewer("v1.2.9", "1.3.0")).toBe(false);
});

it("takes nothing else for one: the command line had releases of its own, and a trial is no release", () => {
  expect(isNewer("cli-v9.0.0", "1.2.0")).toBe(false);
  expect(isNewer("v1.3.0-rc.1", "1.2.0")).toBe(false);
  expect(isNewer("", "1.2.0")).toBe(false);
});
