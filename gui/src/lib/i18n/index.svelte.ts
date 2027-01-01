import { cs } from "./cs";
import { en, type Messages } from "./en";
import type { Plural } from "./plural";
import type { DateFormat, DecimalSeparator, TimeFormat } from "../types";

// `sk`, `de` and `pl` come in phase 7 (D29).
export type Lang = "en" | "cs";
export type LanguagePref = "system" | Lang;
export type { Messages, Plural };

/** Languages in the order shown in settings, with their native names. */
export const LANGUAGES: { code: Lang; name: string }[] = [
  { code: "en", name: "English" },
  { code: "cs", name: "Čeština" },
];

const DICTS: Record<Lang, Messages> = { en, cs };

/** The system's language as the webview has it, until the app's settings are here (or if they never are). */
function webviewLang(): Lang {
  const lang = typeof navigator === "undefined" ? "" : navigator.language.slice(0, 2).toLowerCase();
  return LANGUAGES.find((l) => l.code === lang)?.code ?? "en";
}

class I18n {
  lang = $state<Lang>(webviewLang());
  dateFormat = $state<DateFormat>("auto");
  timeFormat = $state<TimeFormat>("auto");
  decimal = $state<DecimalSeparator>("auto");

  get m(): Messages {
    return DICTS[this.lang];
  }

  /** Locale for `Intl` formatting (English follows the system region, e.g. en-GB or en-US). */
  get locale(): string {
    if (this.lang === "en") {
      const nav = typeof navigator === "undefined" ? "" : navigator.language;
      return nav.toLowerCase().startsWith("en") ? nav : "en-GB";
    }
    return this.lang;
  }

  set(lang: Lang) {
    this.lang = lang;
    if (typeof document !== "undefined") document.documentElement.lang = lang;
  }
}

export const i18n = new I18n();

/** Current dictionary. Reading it inside markup or `$derived` is reactive. */
export const t = (): Messages => i18n.m;

/** Replace `{name}` placeholders. */
export function fill(template: string, vars: Record<string, string | number>): string {
  return template.replace(/\{(\w+)\}/g, (match, key: string) => (key in vars ? String(vars[key]) : match));
}

const rulesCache = new Map<string, Intl.PluralRules>();

/** A number with the chosen decimal separator (as `separated` in format.ts). */
function number(f: Intl.NumberFormat, v: number): string {
  if (i18n.decimal === "auto") return f.format(v);
  const decimal = i18n.decimal === "comma" ? "," : ".";
  return f
    .formatToParts(v)
    .map((p) => (p.type === "decimal" ? decimal : p.type === "group" && p.value === decimal ? "\u202f" : p.value))
    .join("");
}

/** Pick the plural form for `n` and fill `{n}` (locale formatted) and `vars`. */
export function plural(forms: Plural, n: number, vars: Record<string, string | number> = {}): string {
  const locale = i18n.locale;
  let rules = rulesCache.get(locale);
  if (!rules) {
    rules = new Intl.PluralRules(locale);
    rulesCache.set(locale, rules);
  }
  const category = rules.select(n) as keyof Plural;
  const template = forms[category] ?? forms.other;
  return fill(template, { n: number(new Intl.NumberFormat(locale), n), ...vars });
}

export function resolveLang(pref: LanguagePref, system: Lang | undefined): Lang {
  return pref === "system" ? (system ?? "en") : pref;
}

/** Name of a language in its own language. */
export function languageName(code: Lang): string {
  return LANGUAGES.find((l) => l.code === code)?.name ?? code;
}
