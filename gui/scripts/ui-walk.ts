// A user who does anything: walks over the pages of the browser preview at random, clicks, chooses, types
// (nonsense, too), drags charts and presses keys, in a situation that is random as well. For what nobody thought of a case
// for (ui-cases.ts); what it finds becomes one. It fails on what the smoke test fails on, and on a page that
// went away.
//
//   just walk [walks] [first] [--webkit]
//
// A walk is named by its number: `just walk 1 <number>` takes the same steps again.

import type { Page } from "playwright-core";
import { answerForGithub, looksWrong, openPreview } from "./preview-browser.ts";

const [walks = 40, first = 1] = process.argv.slice(2).filter((a) => !a.startsWith("--")).map(Number);
const STEPS = 400;
const AT_ONCE = 8;

/** What the preview can be told (the head of src/preview.ts); each of them in a third of the walks. */
const SITUATIONS: Record<string, string[]> = {
  gateway: ["asking", "flashing", "busy", "refused", "lost", "off", "remote"],
  nodes: ["0", "1", "3"],
  devices: ["0"],
  dongles: ["0", "2"],
  pairing: ["open", "joined", "refused"],
  link: ["connecting", "failed"],
  simulated: ["1"],
  messages: ["empty"],
  flash: ["fail"],
  console: ["busy", "mismatch"],
  flows: ["running", "safe", "failed", "unpacking"],
  r1: ["1"],
  history: ["empty"],
  rules: ["none"],
  set: ["fail"],
  board: ["orphan", "lost_key", "elsewhere"],
  lang: ["cs", "sk", "de", "pl"],
  theme: ["dark"],
};
const WORDS = ["", " ", "0", "-5", "21.5", "99999999", "1e9", "12:30", "#ff00aa", "a/b#+", "ž☃ <b>", "x".repeat(300)];
const KEYS = ["Escape", "Enter", "Tab", "Space", "ArrowDown", "ArrowUp", "ArrowRight", "Delete", "End", "Home", "?", "+", "-", "0", "Shift+ArrowLeft"];

/** Numbers from 0 to 1 that follow from `seed` (mulberry32). */
function dice(seed: number): () => number {
  let a = Math.imul(seed, 0x9e3779b9);
  return () => {
    a = (a + 0x6d2b79f5) | 0;
    let t = Math.imul(a ^ (a >>> 15), a | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
  };
}

/** In the page: use something in it, as the numbers say, and tell what was done. The menu comes up less often
 * than the page. What leaves the app is left alone: links, files, the demo's start and end. */
function use([where, which, how]: number[], words: string[]): string {
  const all = [...document.querySelectorAll<HTMLElement>("button, input, select, textarea, summary, [tabindex='0']")].filter(
    (el) => el.checkVisibility() && !el.matches(":disabled, [inert] *, [type=file], [data-action$=demo]"),
  );
  const page = all.filter((el) => el.closest("main"));
  const from = page.length && where < 0.85 ? page : all;
  const el = from[Math.floor(which * from.length)];
  if (!el) return "nothing to use";
  let done = `${el.tagName.toLowerCase()} "${(el.ariaLabel || el.textContent).trim().slice(0, 40)}"`;
  el.focus();
  const typed = el instanceof HTMLTextAreaElement || (el instanceof HTMLInputElement && !["checkbox", "radio"].includes(el.type));
  if (el instanceof HTMLSelectElement || typed) {
    if (el instanceof HTMLSelectElement) el.selectedIndex = Math.floor(how * el.length);
    else if (el instanceof HTMLInputElement && el.type === "range") el.valueAsNumber = Number(el.min) + how * (Number(el.max) - Number(el.min));
    else el.value = words[Math.floor(how * words.length)].slice(0, el.maxLength < 0 ? undefined : el.maxLength);
    for (const event of ["input", "change"]) el.dispatchEvent(new Event(event, { bubbles: true }));
    done += ` := ${el.value.slice(0, 20)}`;
  } else {
    el.click();
  }
  return done;
}

/** Drag in one of the charts, or turn the wheel over it, with or without a key held. */
async function moveChart(page: Page, roll: () => number): Promise<string> {
  const charts = await page.locator(".chart:visible, .activity:visible, .switched ul:visible").all();
  const box = charts.length ? await charts[Math.floor(roll() * charts.length)].boundingBox().catch(() => null) : null;
  if (!box) return "no chart";
  const at = () => [box.x + roll() * box.width, box.y + roll() * box.height] as const;
  const [key, wheel] = [["Shift", "Control", null][Math.floor(roll() * 3)], roll() < 0.5];
  if (key) await page.keyboard.down(key);
  await page.mouse.move(...at());
  if (wheel) {
    await page.mouse.wheel(0, roll() * 600 - 300);
  } else {
    await page.mouse.down();
    await page.mouse.move(...at(), { steps: 3 });
    await page.mouse.up();
  }
  if (key) await page.keyboard.up(key);
  return `${key ?? "plain"} ${wheel ? "wheel" : "drag"} in a chart`;
}

/** One walk: what went wrong, after which steps. */
async function walk(page: Page, seed: number): Promise<string | null> {
  const roll = dice(seed);
  const one = <T,>(list: T[]) => list[Math.floor(roll() * list.length)];
  const query = Object.entries(SITUATIONS)
    .filter(() => roll() < 1 / 3)
    .map(([key, values]) => `${key}=${one(values)}`)
    .join("&");
  const trail: string[] = [];
  const problems: string[] = [];
  page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
  page.on("console", (m) => {
    // The browser warns of our nonsense in a number's field; what Svelte warns of is a mistake. (Node-RED may
    // not take the focus, and the browser says so when it tries.)
    const mistake = m.type() === "error" || m.text().includes("[svelte]");
    if (mistake && !m.text().includes("focus-without-user-activation")) problems.push(`console: ${m.text()}`);
  });
  await answerForGithub(page);
  await page.goto(preview.at(query));
  await page.locator("h1").first().waitFor();
  for (let i = 1; i <= STEPS && !problems.length; i++) {
    trail.push(await page.evaluate(`(${use})(${JSON.stringify([roll(), roll(), roll()])}, ${JSON.stringify(WORDS)})`));
    if (roll() < 0.15) {
      const key = one(KEYS);
      trail.push(`key ${key}`);
      await page.keyboard.press(key);
    }
    if (roll() < 0.1) trail.push(await moveChart(page, roll));
    if (roll() < 0.3) await page.waitForTimeout(roll() * 150);
    if (i % 20 === 0) {
      await page.waitForTimeout(100); // a chart follows a new width a moment later
      problems.push(...(await looksWrong(page)));
    }
  }
  return problems.length ? `walk ${seed} (${query})\n  ${[...new Set(problems)].join("\n  ")}\n  after: ${trail.slice(-8).join(", ")}` : null;
}

const preview = await openPreview(1434);
console.log(`${walks} walks of ${STEPS} steps in ${preview.engine}, from number ${first}`);
const failures: string[] = [];
const numbers = Array.from({ length: walks }, (_, i) => first + i);
const work = async () => {
  for (let seed = numbers.shift(); seed !== undefined; seed = numbers.shift()) {
    const page = await preview.browser.newPage({ viewport: seed % 2 ? { width: 1060, height: 820 } : { width: 780, height: 560 } });
    const failure = await walk(page, seed).catch((e) => `walk ${seed}\n  ${e}`);
    if (failure) failures.push(failure);
    await page.close();
  }
};
await Promise.all(Array.from({ length: AT_ONCE }, work));
await preview.close();

if (failures.length) {
  console.error(`${failures.length} walk(s) failed:\n${failures.join("\n")}`);
  process.exit(1);
}
