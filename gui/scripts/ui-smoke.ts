// Smoke test of the UI in the browser preview (preview.html, mocked backend): every case loads,
// renders and passes its steps. Fails on page errors, console errors and visible "undefined",
// "NaN" or unfilled "{placeholder}" text. The cases grow with the pages (TASKS.md, T41 onwards).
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
import { type Browser, type Page, chromium, webkit } from "playwright-core";
import { createServer } from "vite";

const ROOT = join(dirname(fileURLToPath(import.meta.url)), "..");

/** One page load of the preview. */
interface Case {
  /** The preview's query string (its parameters select the mocked state). */
  query: string;
  /** Text the page shows once it has rendered. */
  ready: string;
  /** What to do then; each step waits for what it expects to see. */
  steps?: (page: Page) => Promise<void>;
}

const CASES: Case[] = [
  { query: "", ready: "kitchen" },
  { query: "nodes=0", ready: "No nodes yet" },
  { query: "gateway=asking&dongles=0&nodes=0", ready: "Plug the Radio Dongle into USB" },
  {
    // The chosen dongle is unplugged: its nodes stay, so another one is asked about first.
    query: "gateway=asking&dongles=2",
    ready: "Choose the Radio Dongle for the gateway",
    steps: async (page) => {
      await page.getByRole("button", { name: "kitchen" }).waitFor();
      const second = page.locator('li[data-dongle="bc-usb-dongle-1.0-0003"]');
      await second.locator('[data-action="use-as-gateway"]').click();
      await second.getByText("Move the gateway to this Radio Dongle?").waitFor();
      await page.getByRole("button", { name: "kitchen" }).waitFor();
      await second.getByRole("button", { name: "Yes", exact: true }).click();
      await page.getByRole("button", { name: "greenhouse" }).waitFor();
      await page.getByText("Choose the Radio Dongle for the gateway").waitFor({ state: "detached" });
    },
  },
  {
    // The first choice: one click.
    query: "gateway=asking&chosen=none&nodes=0",
    ready: "Choose the Radio Dongle for the gateway",
    steps: async (page) => {
      await page.locator('[data-action="use-as-gateway"]').click();
      await page.getByRole("button", { name: "greenhouse" }).waitFor();
    },
  },
  {
    // From a running gateway: asked once, inline.
    query: "dongles=1",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="devices"]').click();
      const board = page.locator('section[data-port="/dev/cu.usbmodem14201"]');
      const use = board.locator('[data-action="use-as-gateway"]');
      await use.click();
      await board.getByText("Move the gateway to this Radio Dongle?").waitFor();
      await board.getByRole("button", { name: "No", exact: true }).click();
      await use.click();
      await board.getByRole("button", { name: "Yes", exact: true }).click();
      await board.getByText("In use by the gateway").waitFor();
      // The one it left is offered now.
      await page.locator('section[data-port="/dev/cu.usbmodem14101"] [data-action="use-as-gateway"]').waitFor();
    },
  },
  {
    query: "gateway=asking&chosen=none&choose=fail",
    ready: "Choose the Radio Dongle for the gateway",
    steps: async (page) => {
      await page.locator('[data-action="use-as-gateway"]').click();
      await page.getByText("does not run the gateway's firmware").waitFor();
      await page.locator('[data-action="use-as-gateway"]').waitFor();
    },
  },
  {
    query: "lang=cs&gateway=asking",
    ready: "Vyberte Radio Dongle pro bránu",
    steps: async (page) => {
      await page.getByRole("button", { name: "Použít jako bránu" }).waitFor();
    },
  },
  { query: "gateway=busy", ready: "Another program holds the Radio Dongle" },
  { query: "gateway=refused", ready: "cannot be the gateway" },
  { query: "gateway=lost", ready: "The gateway could not start" },
  { query: "link=mismatch", ready: "built from another version" },
  { query: "link=failed", ready: "Cannot reach the MQTT broker" },
  { query: "simulated=1", ready: "Simulated mode" },
  { query: "pairing=open", ready: "Waiting for a node" },
  {
    query: "pairing=joined",
    ready: "Node 0xcd34 joined",
    steps: async (page) => {
      await page.locator(".pairing").getByRole("button", { name: "Close" }).click();
      await page.locator(".pairing").waitFor({ state: "detached" });
    },
  },
  { query: "lang=cs", ready: "Spárovat uzel" },
  { query: "theme=dark&nodes=1", ready: "kitchen" },
  {
    query: "pairing=",
    ready: "Pair a node",
    steps: async (page) => {
      await page.getByRole("button", { name: "Pair a node" }).click();
      await page.getByRole("button", { name: "Open the window" }).click();
      await page.getByText("Waiting for a node").waitFor();
      await page.getByText("Node 0xcd34 joined").waitFor({ timeout: 8_000 });
      await page.getByRole("button", { name: "Done" }).click();
      const row = page.locator('tr[data-addr="0x0000cd34"]');
      await row.waitFor();
      // Removed and paired again, the same node shows its join again.
      await row.getByRole("button", { name: "Remove" }).click();
      await row.getByRole("button", { name: "Remove" }).click();
      await row.waitFor({ state: "detached" });
      await page.getByRole("button", { name: "Pair a node" }).click();
      await page.getByRole("button", { name: "Open the window" }).click();
      await page.getByText("Node 0xcd34 joined").waitFor({ timeout: 8_000 });
    },
  },
  {
    query: "nodes=2",
    ready: "kitchen",
    steps: async (page) => {
      await page.getByRole("button", { name: "kitchen" }).click();
      const input = page.getByRole("textbox", { name: "Name" });
      await input.fill("pantry");
      await input.press("Enter");
      await page.getByRole("button", { name: "pantry" }).waitFor();
      // A new key: the row says that it is on its way until the node has it.
      const pantry = page.locator('tr[data-addr="0x0000ab10"]');
      const renew = pantry.getByRole("button", { name: "Give it a new key" });
      await renew.click();
      await pantry.getByRole("img", { name: /Waiting for a new key/ }).waitFor();
      if (!(await renew.isDisabled())) throw new Error("a second request while the first one waits");
      await pantry.getByRole("img", { name: /Waiting for a new key/ }).waitFor({ state: "detached" });
      const row = page.locator('tr[data-addr="0x0000ab11"]');
      await row.getByRole("button", { name: "Remove" }).click();
      await page.getByText("Remove living room?").waitFor();
      await row.getByRole("button", { name: "Remove" }).click();
      await row.waitFor({ state: "detached" });
    },
  },
  {
    query: "nodes=1",
    ready: "kitchen",
    steps: async (page) => {
      await page.getByRole("button", { name: "Gateway log" }).click();
      await page.getByText("serial: opened").waitFor();
      await page.locator('[data-tab="rules"]').click();
      await page.getByText("Coming in a later version").waitFor();
    },
  },
  {
    query: "nodes=2&mqtt=",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="mqtt"]').click();
      await page.getByText("gateway/status", { exact: true }).waitFor();
      // The mock streams a message every 2 s; the first is the button's.
      await page.getByText("nodes/0x0000ab10/event/button").first().waitFor({ timeout: 6_000 });
      const filter = page.getByRole("searchbox", { name: "Filter" });
      await filter.fill("nodes/+/event/#");
      await page.getByText("gateway/status", { exact: true }).waitFor({ state: "detached" });
      await filter.fill("");
      // An open row stops following; what arrives meanwhile is counted, and a publish follows again.
      await page.locator(".row button.line").first().click();
      await page.locator('[data-action="newest"]').waitFor({ timeout: 6_000 });
      await page.getByRole("combobox", { name: "Topic" }).fill("tower/nodes/0x0000ab10/set/led");
      await page.getByRole("textbox", { name: "Payload" }).fill('{"value":true}');
      if (!(await page.getByRole("switch", { name: "Retain", exact: true }).isDisabled()))
        throw new Error("Retain is offered for a request topic");
      await page.getByRole("button", { name: "Publish", exact: true }).click();
      await page.getByText("Published", { exact: true }).waitFor();
      await page.locator('[data-action="newest"]').waitFor({ state: "detached" });
      await page.waitForFunction(() => {
        const list = document.querySelector(".list");
        return !!list && list.scrollHeight - list.scrollTop - list.clientHeight < 24;
      });
      const row = page.locator(".row", { hasText: "nodes/0x0000ab10/set/led" });
      await row.locator("button.line").click();
      await row.getByRole("button", { name: "Pin" }).click();
      await page.locator('.pin[data-topic="tower/nodes/0x0000ab10/set/led"]').waitFor();
      await page.locator('[data-action="pause"]').click();
      await page.locator('[data-action="resume"]').click();
    },
  },
  {
    query: "devices=",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="devices"]').click();
      await page.getByText("In use by the gateway").waitFor();
      await page.getByText("Paired to this gateway as kitchen").waitFor();
      if (await page.locator('[data-pairing="broken"]').count()) throw new Error("a good pairing is flagged");
      const blank = page.locator('section[data-port="/dev/cu.usbserial-14130"]');
      await blank.getByText("No TOWER firmware").waitFor();
      await blank.locator('[data-action="flash"]').click();
      await blank.getByText("radio_climate", { exact: true }).click();
      if (await blank.getByText("radio_gateway", { exact: true }).count())
        throw new Error("the gateway is offered for a Core Module");
      await blank.locator('[data-action="next"]').click();
      await blank.getByText("Flash radio_climate?").waitFor();
      await blank.locator('[data-action="flash-now"]').click();
      await blank.getByText(/Flashed radio_climate \(\d+ KB\)/).waitFor({ timeout: 8_000 });
      await blank.locator('[data-action="done"]').click();
      await blank.getByRole("textbox", { name: "Name (optional)" }).fill("attic");
      await blank.locator('[data-action="pair-now"]').click();
      await blank.getByText("Paired node 0xee01").waitFor();
    },
  },
  {
    query: "board=orphan",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="devices"]').click();
      await page.locator('[data-pairing="broken"]', { hasText: "the gateway no longer knows it" }).waitFor();
    },
  },
  {
    query: "board=lost_key",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="devices"]').click();
      await page.locator('[data-pairing="broken"]', { hasText: "knows it as kitchen" }).waitFor();
    },
  },
  {
    query: "board=elsewhere&gateway=off",
    ready: "Devices",
    steps: async (page) => {
      await page.locator('[data-tab="devices"]').click();
      await page.getByText("Holds the key of gateway 0xc0ffee").waitFor();
      if (await page.locator('[data-action="use-as-gateway"]').count())
        throw new Error("a dongle is offered as the gateway in remote mode");
    },
  },
  {
    query: "devices=0",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="devices"]').click();
      await page.getByText("No TOWER boards on USB").waitFor();
    },
  },
  {
    query: "flash=fail",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="devices"]').click();
      const node = page.locator('section[data-port="/dev/cu.usbserial-14140"]');
      await node.locator('[data-action="flash"]').click();
      await node.locator('[data-action="next"]').click();
      await node.getByText("Flash radio_button?").waitFor();
      await node.locator('[data-action="flash-now"]').click();
      await node.getByText("The board's bootloader did not answer").waitFor({ timeout: 8_000 });
    },
  },
  {
    query: "lang=cs&devices=",
    ready: "Spárovat uzel",
    steps: async (page) => {
      await page.locator('[data-tab="devices"]').click();
      await page.getByText("Desky na USB").waitFor();
      await page.getByText("Používá ji brána").waitFor();
      await page.getByText("Bez firmwaru TOWER").waitFor();
    },
  },
  {
    query: "mqtt=empty",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="mqtt"]').click();
      await page.getByText("No messages yet").waitFor();
    },
  },
  {
    query: "lang=cs&mqtt=quiet&theme=dark",
    ready: "Spárovat uzel",
    steps: async (page) => {
      await page.locator('[data-tab="mqtt"]').click();
      await page.getByText("gateway/status", { exact: true }).waitFor();
      await page.getByRole("button", { name: "Publikovat", exact: true }).waitFor();
      await page.getByRole("radio", { name: "Do brány" }).click();
      await page.getByText("Filtru neodpovídá žádná zpráva.").waitFor();
    },
  },
];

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
async function run({ query, ready, steps }: Case): Promise<string[]> {
  const page = await browser.newPage({ viewport: { width: 1060, height: 820 } });
  const problems: string[] = [];
  page.on("pageerror", (e) => problems.push(`page error: ${e.message}`));
  page.on("console", (m) => {
    if (m.type() === "error") problems.push(`console: ${m.text()}`);
  });
  try {
    await page.goto(`${url}preview.html?${query}`);
    await page.getByText(ready).first().waitFor({ timeout: 10_000 });
    await steps?.(page);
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
