import type { Token, Tokens } from "marked";
import { describe, expect, it } from "vitest";
import { cs } from "./i18n/cs";
import { en } from "./i18n/en";
import { CHAPTERS, chapters, picture, search } from "./manual";
import { PAGES } from "./nav.svelte";

const DICTS = { en, cs };

/** The pieces a piece is made of. */
function inside(t: Token): Token[] {
  if (t.type === "list") return (t as Tokens.List).items.flatMap((i) => i.tokens);
  if (t.type === "table") {
    const { header, rows } = t as Tokens.Table;
    return [header, ...rows].flat().flatMap((c) => c.tokens);
  }
  return ("tokens" in t && t.tokens) || [];
}

const links = (tokens: Token[]): string[] =>
  tokens.flatMap((t) => [...(t.type === "link" ? [(t as Tokens.Link).href] : []), ...links(inside(t))]);

/** What a chapter is made of, without its words. */
const shape = (tokens: Token[]): string[] =>
  tokens.filter((t) => t.type !== "space").map((t) => (["list", "table"].includes(t.type) ? `${t.type} ${inside(t).length}` : t.type));

describe.each(["en", "cs"] as const)("the manual in %s", (lang) => {
  const all = chapters(lang);

  it("has the chapters, and those of the pages have their names", () => {
    expect(all.map((c) => c.key)).toEqual([...CHAPTERS]);
    for (const { key } of PAGES.filter((p) => p.key !== "manual")) {
      expect(all.find((c) => c.key === key)?.title, key).toBe(DICTS[lang].nav[key]);
    }
  });

  it("has the same parts as in English", () => {
    expect(all.map((c) => shape(c.tokens))).toEqual(chapters("en").map((c) => shape(c.tokens)));
  });

  it("has links that lead somewhere", () => {
    for (const href of all.flatMap((c) => links(c.tokens))) {
      expect(href.startsWith("https://") || all.some((c) => c.anchor === href), href).toBe(true);
    }
  });

  it("has its pictures, in both themes", () => {
    const pictures = (tokens: Token[]): string[] =>
      tokens.flatMap((t) => [...(t.type === "image" ? [(t as Tokens.Image).href] : []), ...pictures(inside(t))]);
    const named = all.flatMap((c) => pictures(c.tokens));
    expect(named.length).toBeGreaterThan(5);
    for (const href of named) {
      expect(href).toContain(`.${lang}.`);
      expect(picture(href, "light"), href).toBeTruthy();
      expect(picture(href, "dark"), href).not.toBe(picture(href, "light"));
      expect(picture(href, "dark"), href).toBeTruthy();
    }
  });

  it("names buttons and menus as the app does", () => {
    const m = DICTS[lang];
    const source = all.map((c) => c.text).join("\n");
    const named = [m.nodes.pair, m.devices.installGateway, m.devices.next.firmware, m.devices.next.pair, m.status.online, m.rules.precisely, m.rules.run, m.common.export, m.messages.write, m.console.restart];
    for (const name of named) expect(source, name).toContain(name);
  });
});

describe("searching", () => {
  const keys = (lang: "en" | "cs", asked: string) => search(chapters(lang), asked).map((f) => f.chapter.key);
  const marked = (lang: "en" | "cs", asked: string) =>
    search(chapters(lang), asked).flatMap((f) => f.line.filter((p) => p.hit).map((p) => p.text.toLowerCase()));

  it("finds words, with or without accents and capitals", () => {
    expect(keys("cs", "PAROVANI")).toContain("nodes");
    expect(marked("cs", "parovani")).toContain("párování");
    expect(keys("en", "zzz")).toEqual([]);
  });

  it("finds a word with another ending", () => {
    expect(marked("en", "battery")).toContain("batteries");
    expect(marked("cs", "baterka")).toContain("baterie");
  });

  it("takes the words one by one, and the chapters with the most of them", () => {
    const both = keys("en", "button pair");
    expect(both).toContain("nodes");
    expect(both.length).toBeLessThan(keys("en", "button").length);
    expect(keys("en", "pair button")).toEqual(both);
    expect(keys("en", "pair zzz")).toEqual(keys("en", "pair"));
  });

  it("shows the words around", () => {
    for (const { line } of search(chapters("en"), "broker")) {
      expect(line.map((p) => p.text).join("").length).toBeLessThanOrEqual(91);
      expect(line.some((p) => p.hit)).toBe(true);
    }
  });
});
