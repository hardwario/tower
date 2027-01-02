// The browser preview (preview.html, the whole front end on made-up nodes) in a browser of its own, for the
// scripts that use the app as a person does: ui-smoke.ts, ui-walk.ts, pictures.ts.
//
// Chrome is the installed one (CHROME_PATH=/path/to/chrome overrides it); `--webkit` takes Playwright's
// WebKit instead: npx playwright-core install webkit.

import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { type Browser, chromium, type Page, webkit } from "playwright-core";
import { createServer } from "vite";

export const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");

export interface Preview {
  browser: Browser;
  engine: "chrome" | "webkit";
  /** The address of the preview with this query. */
  at: (query: string) => string;
  close: () => Promise<void>;
}

export async function openPreview(port: number, chromeArgs: string[] = []): Promise<Preview> {
  const server = await createServer({ root: ROOT, logLevel: "error", server: { port, strictPort: false } });
  await server.listen();
  const url = server.resolvedUrls?.local[0] ?? `http://localhost:${port}/`;
  const engine = process.argv.includes("--webkit") ? "webkit" : "chrome";
  const { CHROME_PATH } = process.env;
  const browser =
    engine === "webkit"
      ? await webkit.launch()
      : await chromium.launch({ ...(CHROME_PATH ? { executablePath: CHROME_PATH } : { channel: "chrome" }), args: chromeArgs });
  return {
    browser,
    engine,
    at: (query) => `${url}preview.html?${query}`,
    close: async () => {
      await browser.close();
      await server.close();
    },
  };
}

/** GitHub's answer to "is there a newer version": ours, so that no test needs the internet. */
export async function answerForGithub(page: Page, tag = "v0.0.1"): Promise<void> {
  await page.route("https://api.github.com/**", (r) => r.fulfill({ json: { tag_name: tag, html_url: `https://github.com/${tag}` } }));
}

/** Text that only a rendering bug puts on screen. */
const BAD_TEXT: RegExp[] = [/\bundefined\b/, /\bNaN\b/, /\[object \w+\]/, /\{[a-z_]+\}/];

/** What is wrong with the page as it is now: such text, and what has more in it than its width shows. */
export async function looksWrong(page: Page): Promise<string[]> {
  const text = await page.evaluate(() => document.querySelector("main")?.innerText ?? "");
  const shows = BAD_TEXT.flatMap((bad) => text.match(bad)?.slice(0, 1) ?? []).map((bad) => `shows "${bad}"`);
  return [...shows, ...(await page.evaluate(tooWide))];
}

/** In the page. What is cut on purpose ends in an ellipsis. */
function tooWide(): string[] {
  return [...document.querySelectorAll<HTMLElement>("body, main, main *")]
    .filter((el) => el.scrollWidth > el.clientWidth + 1 && el.clientWidth > 1)
    .filter((el) => {
      const style = getComputedStyle(el);
      return style.overflowX !== "visible" && style.textOverflow !== "ellipsis" && !el.matches("input, textarea, pre[tabindex]");
    })
    .map((el) => `<${el.tagName.toLowerCase()} class="${el.className}"> is ${el.scrollWidth - el.clientWidth} px too wide`);
}
