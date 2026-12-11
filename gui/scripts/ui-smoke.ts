// Smoke test of the UI in the browser preview (preview.html, mocked backend): every case loads,
// renders and passes its steps. Fails on page errors, console errors and visible "undefined",
// "NaN" or unfilled "{placeholder}" text. The cases grow with the pages (gui/TASKS.md).
//
//   npm run test:ui            in Chrome (Windows renders the app with Chromium)
//   npm run test:ui:webkit     in WebKit (macOS and Linux render the app with it)
//
// Chrome is the installed one (CHROME_PATH=/path/to/chrome overrides it);
// WebKit is Playwright's build: npx playwright-core install webkit.
//
// Node runs this file as it is (type stripping): erasable TypeScript only, no enums or
// parameter properties; svelte-check type-checks it with the rest (tsconfig.json).

import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { type Browser, chromium, webkit } from "playwright-core";
import { createServer } from "vite";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");

/** One page load of the preview. */
interface Case {
  /** The preview's query string (its parameters select the mocked state). */
  query: string;
  /** Text the page shows once it has rendered. */
  ready: string;
}

const CASES: Case[] = [{ query: "", ready: "Version" }];

/** Text that only a rendering bug puts on screen. */
const BAD_TEXT: RegExp[] = [/\bundefined\b/, /\bNaN\b/, /\{[a-z_]+\}/];

const server = await createServer({
  root: ROOT,
  logLevel: "error",
  server: { port: 1431, strictPort: false },
});
await server.listen();
const url = server.resolvedUrls?.local[0] ?? "http://localhost:1431/";
const engine = process.argv.includes("--webkit") ? "webkit" : "chrome";
const browser: Browser =
  engine === "webkit"
    ? await webkit.launch()
    : await chromium.launch(
        process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: "chrome" },
      );
console.log(`UI smoke test in ${engine}`);

/** The problems of one case: none means it passed. */
async function run({ query, ready }: Case): Promise<string[]> {
  const page = await browser.newPage({ viewport: { width: 1060, height: 820 } });
  const problems: string[] = [];
  page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
  page.on("console", (m) => {
    if (m.type() === "error") problems.push(`console: ${m.text()}`);
  });
  try {
    await page.goto(`${url}preview.html?${query}`);
    await page.getByText(ready).first().waitFor({ timeout: 10_000 });
    const text = await page.evaluate(() => document.querySelector("main")?.innerText ?? "");
    for (const bad of BAD_TEXT) {
      const m = text.match(bad);
      if (m) problems.push(`shows "${m[0]}"`);
    }
  } catch (e) {
    problems.push((e instanceof Error ? e.message : String(e)).split("\n")[0]);
  } finally {
    await page.close();
  }
  return [...new Set(problems)];
}

const failures: string[] = [];
try {
  for (const c of CASES) {
    const name = c.query || "(default)";
    const problems = await run(c);
    if (problems.length) failures.push(`${name}\n  ${problems.join("\n  ")}`);
    else console.log(`ok  ${name}`);
  }
} finally {
  await browser.close();
  await server.close();
}

if (failures.length) {
  console.error(`\n${failures.length} case(s) failed:\n${failures.join("\n")}`);
  process.exit(1);
}
