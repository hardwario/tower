// Smoke test of the UI in the browser preview (preview.html, mocked backend): every case (ui-cases.ts) loads,
// renders and passes its steps. Fails on page errors, console errors, visible "undefined", "NaN",
// "[object Object]" or unfilled "{placeholder}" text, and on anything wider than its place.
//
//   npm run test:ui            in Chrome (Windows renders the app with Chromium)
//   npm run test:ui:webkit     in WebKit (macOS and Linux render the app with it)
//
// Which Chrome and which WebKit: preview-browser.ts.
//
// Node runs this file as it is (type stripping): erasable TypeScript only, no enums or
// parameter properties; svelte-check type-checks it with the rest (tsconfig.json).

import { readFileSync } from "node:fs";
import { createServer as serve } from "node:http";
import type { AddressInfo } from "node:net";
import { availableParallelism } from "node:os";
import { join } from "node:path";
import { answerForGithub, looksWrong, openPreview, ROOT } from "./preview-browser.ts";
import { type Case, CASES as ALL } from "./ui-cases.ts";

/** Cases that run at the same time, each in a page of its own: half the computer, as each keeps the browser busy
 * beside the page. */
const AT_ONCE = Math.min(12, Math.max(4, Math.floor(availableParallelism() / 2)));

/** `--only=<text>`: the cases whose page or query has it, for work on one of them. */
const only = process.argv.find((a) => a.startsWith("--only="))?.slice("--only=".length);
const CASES = only === undefined ? ALL : ALL.filter((c) => `${c.tab ?? "dashboard"} ${c.query}`.includes(only));

const preview = await openPreview(1431);
const { browser } = preview;
console.log(`UI smoke test in ${preview.engine}`);

/** The problems of one case: none means it passed. */
async function run({ query, tab, ready, small, timezone, steps }: Case): Promise<string[]> {
  const page = await browser.newPage({
    viewport: small ? { width: 780, height: 560 } : { width: 1060, height: 820 },
    timezoneId: timezone,
  });
  page.setDefaultTimeout(10_000);
  const problems: string[] = [];
  page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
  page.on("console", (m) => {
    if (m.type() === "error") problems.push(`console: ${m.text()}`);
  });
  await answerForGithub(page, query.includes("newer") ? "v99.0.0" : undefined);
  try {
    await page.goto(preview.at(query));
    if (tab) await page.locator(`[data-tab="${tab}"]`).click();
    const shown = ready === undefined ? page.locator("main h1") : page.getByText(ready);
    await shown.first().waitFor({ timeout: 10_000 });
    await steps?.(page);
    problems.push(...(await looksWrong(page)));
    const menu = await page.evaluate(() => {
      const el = document.querySelector("aside");
      return el ? el.scrollHeight - el.clientHeight : 0;
    });
    if (menu > 0) problems.push(`the menu is ${menu} px too high for the window`);
  } catch (e) {
    // The first line, and what it waited for.
    const text = e instanceof Error ? e.message : String(e);
    problems.push(text.split("\n").filter((line, i) => i === 0 || line.includes("waiting for")).join("\n  "));
  } finally {
    await page.close();
  }
  return [...new Set(problems)];
}

/** The editor of the Flows page exports a file by opening a `data:` address in its frame. WebKit asks the
 * app's content security policy about that, and says nothing when it refuses. */
async function exportsFromAFrame(): Promise<string[]> {
  const config = JSON.parse(readFileSync(join(ROOT, "src-tauri/tauri.conf.json"), "utf8"));
  const html = { "content-type": "text/html" };
  const link = `<a href="data:application/json,%5B%5D" download="flows.json">Export</a>`;
  const editor = serve((_, res) => res.writeHead(200, html).end(link)).listen(0, "127.0.0.1");
  await new Promise((done) => editor.once("listening", done));
  const frame = `<iframe src="http://127.0.0.1:${(editor.address() as AddressInfo).port}/"></iframe>`;
  const headers = { ...html, "content-security-policy": config.app.security.csp };
  const app = serve((_, res) => res.writeHead(200, headers).end(frame)).listen(0, "127.0.0.1");
  await new Promise((done) => app.once("listening", done));
  const page = await browser.newPage();
  try {
    await page.goto(`http://127.0.0.1:${(app.address() as AddressInfo).port}/`);
    const download = page.waitForEvent("download", { timeout: 10_000 });
    await page.frameLocator("iframe").getByText("Export").click();
    return (await download).suggestedFilename() === "flows.json" ? [] : ["another file"];
  } catch (e) {
    return [e instanceof Error ? e.message : String(e)];
  } finally {
    await page.close();
    editor.close();
    app.close();
  }
}

const failures: string[] = [];
try {
  if (only === undefined) {
    const problems = await exportsFromAFrame();
    if (problems.length) failures.push(`a file exported from a frame\n  ${problems.join("\n  ")}`);
    else console.log("ok  a file exported from a frame");
  }
  // The first one alone: it has Vite transform the app for all of them.
  const queue = [...CASES];
  const work = async () => {
    for (let c = queue.shift(); c; c = queue.shift()) {
      const name = `${c.tab ?? "dashboard"} ${c.query}${c.small ? ", small" : ""}`;
      const problems = await run(c);
      if (problems.length) failures.push(`${name}\n  ${problems.join("\n  ")}`);
      else console.log(`ok  ${name}`);
      if (queue.length === CASES.length - 1) return;
    }
  };
  await work();
  await Promise.all(Array.from({ length: AT_ONCE }, work));
} finally {
  await preview.close();
}

if (failures.length) {
  console.error(`\n${failures.length} case(s) failed:\n${failures.join("\n")}`);
  process.exit(1);
}
