// The manual inside the app (docs/gui/manual/, one Markdown file a language): its chapters, each of them shown
// alone. The files have the same chapters in the same order, and those about a page have its name.

import { lexer, type Token, type Tokens } from "marked";
import cs from "../../../docs/gui/manual/cs.md?raw";
import de from "../../../docs/gui/manual/de.md?raw";
import en from "../../../docs/gui/manual/en.md?raw";
import pl from "../../../docs/gui/manual/pl.md?raw";
import sk from "../../../docs/gui/manual/sk.md?raw";
import type { Lang } from "./i18n/index.svelte";

const SOURCES: Record<Lang, string> = { en, cs, sk, de, pl };
const IMG = "../../../docs/gui/manual/";
const PICTURES = import.meta.glob<string>("../../../docs/gui/manual/img/*.webp", { eager: true, query: "?url", import: "default" });

/** The picture that a chapter names, in the colours of the theme (scripts/pictures.ts takes both). */
export const picture = (href: string, theme: "light" | "dark"): string | undefined =>
  PICTURES[IMG + (theme === "dark" ? href.replace(/\.webp$/, ".dark.webp") : href)];

/** What the app calls the chapters (those about a page as the page), in the order of the files. */
export const CHAPTERS = [
  "start",
  "dashboard",
  "nodes",
  "rules",
  "flows",
  "history",
  "messages",
  "devices",
  "console",
  "connect",
  "settings",
  "trouble",
  "words",
] as const;

export interface Chapter {
  key: string;
  title: string;
  /** What links call it, as GitHub does: `#first-steps`. */
  anchor: string;
  tokens: Token[];
  /** Its words, for searching. */
  text: string;
}

const isHeading = (token: Token, depth: number): token is Tokens.Heading => token.type === "heading" && token.depth === depth;

const anchored = (title: string) => title.toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, "").replace(/\s/g, "-");

export function chapters(lang: Lang): Chapter[] {
  const all: Chapter[] = [];
  for (const token of lexer(SOURCES[lang])) {
    if (isHeading(token, 2)) {
      const title = token.text;
      all.push({ key: CHAPTERS[all.length] ?? "", title, anchor: `#${anchored(title)}`, tokens: [], text: "" });
    } else if (all.length) {
      const chapter = all[all.length - 1];
      chapter.tokens.push(token);
      chapter.text += `${words(token.raw)}\n`;
    }
  }
  return all;
}

/** Markdown without its marks and its pictures; the cells of a table with a dot between them. */
const words = (raw: string) =>
  raw.replace(/!\[[^\]]*\]\([^)]*\)/g, "").replace(/\]\([^)]*\)/g, "").replace(/^[#>| -]+|[| ]+$/gm, "").replace(/ *\| */g, " · ").replace(/[*`[\]]/g, "");

/** As it is searched: without accents and capitals, each letter in its place. Two letters are more than one
 * with a mark on it, for Unicode. */
const plain = (text: string) =>
  text.replace(/[^\0-\x7f]/g, (c) => c.normalize("NFD").charAt(0)).toLowerCase().replace(/ł/g, "l").replace(/ß/g, "s");

/** A piece of a line, and whether it is one of the words asked for. */
export interface Piece {
  text: string;
  hit: boolean;
}

/** How much of a line is shown. */
const WIDTH = 90;
const WORD = /[\p{L}\p{N}]+/gu;

/** The same word, or its beginning, or with another ending: "battery" finds "batteries". */
function means(word: string, asked: string): boolean {
  let same = 0;
  while (same < asked.length && word[same] === asked[same]) same++;
  return same === asked.length || (same >= 4 && same >= asked.length - 2);
}

/** Where the words `asked` for are in a line. */
function hits(line: string, asked: string[]) {
  return [...plain(line).matchAll(WORD)].flatMap(({ 0: word, index }) => {
    const which = asked.findIndex((a) => means(word, a));
    return which < 0 ? [] : [{ which, at: index, end: index + word.length }];
  });
}

/** Some words of a line around the first hit. */
function excerpt(line: string, found: ReturnType<typeof hits>): Piece[] {
  const from = line.lastIndexOf(" ", found[0].at - 20) + 1;
  const to = line.length <= from + WIDTH ? line.length : line.lastIndexOf(" ", from + WIDTH);
  const pieces: Piece[] = [];
  let at = from;
  for (const { at: start, end } of found.filter((h) => h.end <= to)) {
    pieces.push({ text: line.slice(at, start), hit: false }, { text: line.slice(start, end), hit: true });
    at = end;
  }
  return [...pieces, { text: line.slice(at, to) + (to < line.length ? "…" : ""), hit: false }].filter((p) => p.text);
}

/** The chapters with the most of the words in `asked`, each with the line that has the most of them; `[]`: a
 * chapter with them in its title alone. */
export function search(all: Chapter[], asked: string): { chapter: Chapter; line: Piece[] }[] {
  const words = [...new Set(plain(asked).match(WORD))];
  const several = (found: ReturnType<typeof hits>) => new Set(found.map((h) => h.which)).size;
  const found = all.map((chapter) => {
    const title = hits(chapter.title, words);
    const lines = chapter.text.split("\n").map((line) => ({ line, of: hits(line, words) }));
    const best = lines.reduce((a, b) => (several(b.of) > several(a.of) ? b : a));
    return {
      count: several([...title, ...lines.flatMap((l) => l.of)]),
      chapter,
      line: best.of.length ? excerpt(best.line, best.of) : [],
    };
  });
  const most = Math.max(1, ...found.map((f) => f.count));
  return found.filter((f) => f.count === most);
}
