import { expect, it } from "vitest";
import { PAGES, pageFor, shortcut } from "./nav.svelte";

const press = (code: string, key: string, more = {}) =>
  pageFor({ code, key, metaKey: false, ctrlKey: false, altKey: false, shiftKey: false, ...more });
// The one that this computer uses, and the other.
const [mod, other] = shortcut("dashboard").startsWith("⌘") ? ["metaKey", "ctrlKey"] : ["ctrlKey", "metaKey"];

it("opens the pages from the keyboard", () => {
  expect(PAGES.slice(0, 9).map((_, i) => press(`Digit${i + 1}`, "?", { [mod]: true }))).toEqual(PAGES.slice(0, 9).map((p) => p.key));
  expect(press("Comma", ",", { [mod]: true })).toBe("settings");
  expect(press("F1", "F1")).toBe("manual");
});

it("leaves every other key alone", () => {
  expect(press("Digit1", "1")).toBeUndefined();
  expect(press("Digit1", "1", { [other]: true })).toBeUndefined();
  expect(press("Digit1", "1", { [mod]: true, altKey: true })).toBeUndefined();
  expect(press("Digit0", "0", { [mod]: true })).toBeUndefined();
  expect(press("KeyC", "c", { [mod]: true })).toBeUndefined();
});

it("says a key of its own for each page", () => {
  expect(new Set(PAGES.map((p) => shortcut(p.key))).size).toBe(PAGES.length);
});
