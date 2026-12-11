#!/usr/bin/env node
// Smoke test of the UI in the browser preview (preview.html, mocked backend): every case loads,
// renders and passes its steps. Fails on page errors, console errors and visible "undefined",
// "NaN" or unfilled "{placeholder}" text. The cases grow with the pages (gui/TASKS.md).
//
//   npm run test:ui            in Chrome (Windows renders the app with Chromium)
//   npm run test:ui:webkit     in WebKit (macOS and Linux render the app with it)
//
// Chrome is the installed one (CHROME_PATH=/path/to/chrome overrides it);
// WebKit is Playwright's build: npx playwright-core install webkit.

import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium, webkit } from "playwright-core";
import { createServer } from "vite";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");

/** [query, the text the page must show once it has rendered] */
const CASES = [["", "Version"]];

const server = await createServer({
  root: ROOT,
  logLevel: "error",
  server: { port: 1431, strictPort: false },
});
await server.listen();
const url = server.resolvedUrls?.local[0] ?? "http://localhost:1431/";
const engine = process.argv.includes("--webkit") ? "webkit" : "chrome";
const browser =
  engine === "webkit"
    ? await webkit.launch()
    : await chromium.launch(
        process.env.CHROME_PATH ? { executablePath: process.env.CHROME_PATH } : { channel: "chrome" },
      );
console.log(`UI smoke test in ${engine}`);

const failures = [];
try {
  for (const [query, ready] of CASES) {
    const page = await browser.newPage({ viewport: { width: 1060, height: 820 } });
    const problems = [];
    page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
    page.on("console", (m) => {
      if (m.type() === "error") problems.push(`console: ${m.text()}`);
    });
    try {
      await page.goto(`${url}preview.html?${query}`);
      await page.getByText(ready).first().waitFor({ timeout: 10000 });
      const text = await page.evaluate(() => document.querySelector("main")?.innerText ?? "");
      for (const bad of [/\bundefined\b/, /\bNaN\b/, /\{[a-z_]+\}/]) {
        const m = text.match(bad);
        if (m) problems.push(`shows "${m[0]}"`);
      }
    } catch (e) {
      problems.push(e.message.split("\n")[0]);
    }
    await page.close();
    if (problems.length) failures.push(`${query || "(default)"}\n  ${[...new Set(problems)].join("\n  ")}`);
    else console.log(`ok  ${query || "(default)"}`);
  }
} finally {
  await browser.close();
  await server.close();
}

if (failures.length) {
  console.error(`\n${failures.length} case(s) failed:\n${failures.join("\n")}`);
  process.exit(1);
}
