import { describe, expect, it } from "vitest";
import { cs } from "./cs";
import { en } from "./en";
import { DICTS, fill, i18n, plural } from "./index.svelte";

function keys(o: object, prefix = ""): string[] {
  return Object.entries(o).flatMap(([k, v]) =>
    v && typeof v === "object" && !("one" in v) ? keys(v, `${prefix}${k}.`) : [`${prefix}${k}`],
  );
}

describe("i18n", () => {
  it("every language has the same keys as English", () => {
    const reference = keys(en).sort();
    for (const dict of Object.values(DICTS)) expect(keys(dict).sort()).toEqual(reference);
  });

  it("keeps placeholders in translations", () => {
    const placeholders = (s: string) => (s.match(/\{\w+\}/g) ?? []).sort().join();
    const flat = (o: object): Record<string, string> =>
      Object.fromEntries(
        Object.entries(o).flatMap(([k, v]) =>
          typeof v === "string" ? [[k, v]] : Object.entries(flat(v)).map(([kk, vv]) => [`${k}.${kk}`, vv]),
        ),
      );
    const ref = flat(en);
    for (const dict of Object.values(DICTS)) {
      const f = flat(dict);
      for (const [k, v] of Object.entries(ref)) {
        if (k.includes(".one") || k.includes(".few") || k.includes(".many") || k.includes(".other")) continue;
        expect(placeholders(f[k] ?? ""), k).toBe(placeholders(v));
      }
    }
  });

  it("fills placeholders", () => {
    expect(fill("Updated {ago}", { ago: "now" })).toBe("Updated now");
    expect(fill("keep {unknown}", {})).toBe("keep {unknown}");
  });

  it("has every plural form each language needs, with the same placeholders", () => {
    const plurals = (o: object, prefix = ""): [string, Record<string, string>][] =>
      Object.entries(o).flatMap(([k, v]) =>
        v && typeof v === "object"
          ? "one" in v
            ? [[`${prefix}${k}`, v as Record<string, string>]]
            : plurals(v, `${prefix}${k}.`)
          : [],
      );
    const placeholders = (s: string) => (s.match(/\{\w+\}/g) ?? []).sort().join();
    const reference = Object.fromEntries(plurals(en));
    for (const [lang, dict] of Object.entries(DICTS)) {
      const needed = new Intl.PluralRules(lang).resolvedOptions().pluralCategories;
      const forms = plurals(dict);
      expect(forms.length, lang).toBe(Object.keys(reference).length);
      for (const [key, plural] of forms) {
        for (const category of needed) {
          // "other" covers decimals where a language has a separate form for them.
          if (category === "many") continue;
          expect(plural[category] ?? plural.other, `${lang} ${key}.${category}`).toBeTruthy();
          if (category !== "other" && category !== "one") {
            expect(plural[category], `${lang} ${key} needs "${category}"`).toBeDefined();
          }
        }
        for (const form of Object.values(plural)) {
          expect(placeholders(form), `${lang} ${key}`).toBe(placeholders(reference[key].other));
        }
      }
    }
  });

  it("uses Czech plural forms", () => {
    i18n.set("cs");
    expect(plural(cs.units.minutes, 1)).toBe("1 minuta");
    expect(plural(cs.units.minutes, 3)).toBe("3 minuty");
    expect(plural(cs.units.minutes, 5)).toBe("5 minut");
    expect(plural(cs.nodes.count, 3)).toBe("3 uzly");
  });

  it("uses English plural forms", () => {
    i18n.set("en");
    expect(plural(en.units.seconds, 30)).toBe("30 seconds");
    expect(plural(en.nodes.count, 1)).toBe("1 node");
  });
});
