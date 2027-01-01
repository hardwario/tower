// Smoke test of the UI in the browser preview (preview.html, mocked backend): every case loads,
// renders and passes its steps. Fails on page errors, console errors, visible "undefined", "NaN",
// "[object Object]" or unfilled "{placeholder}" text, and on anything wider than its place.
//
//   npm run test:ui            in Chrome (Windows renders the app with Chromium)
//   npm run test:ui:webkit     in WebKit (macOS and Linux render the app with it)
//
// Chrome is the installed one (CHROME_PATH=/path/to/chrome overrides it);
// WebKit is Playwright's build: npx playwright-core install webkit.
//
// Node runs this file as it is (type stripping): erasable TypeScript only, no enums or
// parameter properties; svelte-check type-checks it with the rest (tsconfig.json).

import { readFileSync } from "node:fs";
import { createServer as serve } from "node:http";
import type { AddressInfo } from "node:net";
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
  /** In the smallest window the app has (`open_main_window` in lib.rs). */
  small?: boolean;
  /** What to do then; each step waits for what it expects to see. */
  steps?: (page: Page) => Promise<void>;
}

const ALL: Case[] = [
  { query: "", ready: "kitchen" },
  { query: "nodes=0", ready: "No nodes yet" },
  { query: "gateway=asking&dongles=0&nodes=0", ready: "Plug the Radio Dongle into USB" },
  {
    // The chosen dongle is unplugged: its nodes stay, so another one is asked about first.
    query: "gateway=asking&dongles=2",
    ready: "Choose the Radio Dongle for the gateway",
    steps: async (page) => {
      await page.getByRole("button", { name: "kitchen", exact: true }).waitFor();
      const second = page.locator('li[data-dongle="bc-usb-dongle-1.0-0003"]');
      await second.locator('[data-action="use-as-gateway"]').click();
      await second.getByText("Move the gateway to this Radio Dongle?").waitFor();
      await page.getByRole("button", { name: "kitchen", exact: true }).waitFor();
      await second.getByRole("button", { name: "Yes", exact: true }).click();
      await page.getByRole("button", { name: "greenhouse", exact: true }).waitFor();
      await page.getByText("Choose the Radio Dongle for the gateway").waitFor({ state: "detached" });
    },
  },
  {
    // The first choice: one click.
    query: "gateway=asking&chosen=none&nodes=0",
    ready: "Choose the Radio Dongle for the gateway",
    steps: async (page) => {
      await page.locator('[data-action="use-as-gateway"]').click();
      await page.getByRole("button", { name: "greenhouse", exact: true }).waitFor();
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
  { query: "gateway=refused", ready: "flash radio_gateway onto it on the Devices page" },
  {
    // The broker's port is taken: said once.
    query: "gateway=lost",
    ready: "The MQTT broker could not start",
    steps: async (page) => {
      if (await page.getByText("The gateway could not start").count()) throw new Error("two banners for one cause");
    },
  },
  { query: "service=fail", ready: "The app's service did not start" },
  { query: "link=mismatch", ready: "built from another version" },
  { query: "link=failed", ready: "Cannot reach the MQTT broker" },
  { query: "simulated=1", ready: "Simulated mode" },
  { query: "pairing=open", ready: "Waiting for a node" },
  {
    query: "pairing=refused",
    ready: "kitchen asks to join, but it is in the list already",
    steps: async (page) => {
      await page.locator('[data-action="remove-refused"]').click();
      await page.getByText("0xab10 is out of the list").waitFor();
      await page.locator('tr[data-addr="0x0000ab10"]').waitFor({ state: "detached" });
    },
  },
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
      await page.getByRole("button", { name: "Start pairing" }).click();
      await page.getByText("Waiting for a node").waitFor();
      await page.getByText("Node 0xcd34 joined").waitFor({ timeout: 8_000 });
      await page.getByRole("button", { name: "Done" }).click();
      const row = page.locator('tr[data-addr="0x0000cd34"]');
      await row.waitFor();
      // Removed and paired again, the same node shows its join again.
      await row.locator('[data-action="remove"]').click();
      await row.locator('[data-action="yes"]').click();
      await row.waitFor({ state: "detached" });
      await page.getByRole("button", { name: "Pair a node" }).click();
      await page.getByRole("button", { name: "Start pairing" }).click();
      await page.getByText("Node 0xcd34 joined").waitFor({ timeout: 8_000 });
    },
  },
  {
    query: "nodes=2",
    ready: "kitchen",
    steps: async (page) => {
      await page.getByRole("button", { name: "kitchen", exact: true }).click();
      const input = page.getByRole("textbox", { name: "Name" });
      await input.fill("living room");
      await input.press("Enter");
      await page.getByText("The gateway refused it").waitFor();
      await input.fill("pantry");
      // The editor of one row stays open while another row's action is done.
      await page.locator('tr[data-addr="0x0000ab11"] [data-action="renew"]').click();
      await input.press("Enter");
      await page.getByRole("button", { name: "pantry", exact: true }).waitFor();
      // A new key: the row says that it is on its way until the node has it.
      const pantry = page.locator('tr[data-addr="0x0000ab10"]');
      const renew = pantry.getByRole("button", { name: "Give it a new key" });
      await renew.click();
      await pantry.getByRole("img", { name: /Waiting for a new key/ }).waitFor();
      if (!(await renew.isDisabled())) throw new Error("a second request while the first one waits");
      await pantry.getByRole("img", { name: /Waiting for a new key/ }).waitFor({ state: "detached" });
      const row = page.locator('tr[data-addr="0x0000ab11"]');
      const remove = row.locator('[data-action="remove"]');
      await remove.click();
      await page.getByText("Remove living room?").waitFor();
      // The keyboard starts on the answer that changes nothing, and Escape is it.
      await page.keyboard.press("Escape");
      await page.getByText("Remove living room?").waitFor({ state: "detached" });
      await page.waitForFunction(() => document.activeElement?.getAttribute("data-action") === "remove");
      await remove.click();
      await row.locator('[data-action="yes"]').click();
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
    query: "nodes=2&messages=",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="messages"]').click();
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
      await page.locator('[data-action="publish"]').click();
      await page.getByRole("combobox", { name: "Topic" }).fill("tower/nodes/0x0000ab10/set/led");
      await page.getByRole("textbox", { name: "Payload" }).fill('{"value":true}');
      if (!(await page.getByRole("switch", { name: "Retain", exact: true }).isDisabled()))
        throw new Error("Retain is offered for a request topic");
      await page.getByRole("button", { name: "Publish", exact: true }).click();
      await page.getByText("Published", { exact: true }).waitFor();
      await page.locator('[data-action="newest"]').waitFor({ state: "detached" });
      await page.waitForFunction(() => {
        const list = document.querySelector('[role="log"]');
        return !!list && list.scrollHeight - list.scrollTop - list.clientHeight < 24;
      });
      const row = page.locator(".row", { hasText: "nodes/0x0000ab10/set/led" });
      await row.locator("button.line").click();
      await row.getByRole("button", { name: "Pin" }).click();
      await page.locator('.pin[data-topic="tower/nodes/0x0000ab10/set/led"]').waitFor();
      await page.locator('[data-action="pause"]').click();
      await page.locator('[data-action="resume"]').click();
      // What was typed is still there after a look at another page.
      await filter.fill("nothing like this");
      await page.locator('[data-tab="nodes"]').click();
      await page.locator('[data-tab="messages"]').click();
      await page.locator('[data-action="clear-filters"]').click();
      await page.getByText("gateway/status", { exact: true }).waitFor();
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
      // The flash goes on while another page is open, and the board is not offered another one.
      await blank.getByRole("progressbar").waitFor();
      await page.locator('[data-tab="nodes"]').click();
      await page.locator('[data-tab="devices"]').click();
      await blank.getByRole("progressbar").waitFor();
      if (!(await blank.locator('[data-action="flash"]').isDisabled())) throw new Error("two flashes of one board");
      await blank.getByText(/Flashed radio_climate \(\d+ KB\)/).waitFor({ timeout: 8_000 });
      await blank.locator('[data-action="pair-next"]').click({ timeout: 8_000 });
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
      await node.locator('[data-action="retry"]').click();
      await node.getByText("Choose the firmware").waitFor();
    },
  },
  {
    // A board's console from its card: the log, the filter, the shell with Tab and the history, a restart.
    query: "console=",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="devices"]').click();
      await page.locator('section[data-port="/dev/cu.usbserial-14140"] [data-action="console"]').click();
      await page.getByText("Connected to radio_button").waitFor();
      const log = page.locator('[data-pane="log"]');
      await log.getByText("2.91 V, below 3.0 V").waitFor();
      await log.getByRole("combobox", { name: "Level" }).selectOption("Warn");
      await log.getByText("on channel 3").waitFor({ state: "detached" });
      await log.getByText("2.91 V, below 3.0 V").waitFor();
      await log.getByRole("combobox", { name: "Level" }).selectOption("Trace");

      const shell = page.locator('[data-pane="shell"]');
      const prompt = shell.getByRole("combobox", { name: "Command" });
      await shell.locator('[data-action="help"]').click();
      await shell.getByText("the board and its firmware").waitFor();
      await shell.getByText("Done", { exact: true }).waitFor();
      // Tab: the only one that fits, then the choice of its values with the arrows.
      await prompt.fill("l");
      await prompt.press("Tab");
      await page.waitForFunction(() => document.querySelector<HTMLInputElement>('[name="command"]')?.value === "led ");
      await prompt.press("Tab");
      await shell.getByRole("option", { name: "off" }).waitFor();
      await prompt.press("ArrowDown");
      await prompt.press("ArrowDown");
      await prompt.press("Enter");
      await prompt.press("Enter");
      await shell.locator('[data-kind="sent"]', { hasText: "led off" }).waitFor();
      await prompt.press("ArrowUp");
      if ((await prompt.inputValue()) !== "led off") throw new Error("the history does not bring the line back");
      await prompt.fill("nonsense");
      await prompt.press("Enter");
      await shell.getByText("Not found").waitFor();

      await page.locator('[data-action="restart"]').click();
      await log.getByText("radio_button started").waitFor();
      // It stays open while another page is shown, until it is disconnected.
      await page.locator('[data-tab="nodes"]').click();
      await page.locator('[data-tab="console"]').click();
      await log.getByText("radio_button started").waitFor();
      await page.locator('[data-action="disconnect"]').click();
      await page.locator('[data-link="closed"]').waitFor();
    },
  },
  {
    // The console of a board that is being flashed steps aside and comes back.
    query: "console=&theme=dark",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="console"]').click();
      await page.locator('[data-open="/dev/cu.usbserial-14140"]').click();
      await page.locator('[data-link="cable"]').waitFor();
      await page.locator('[data-tab="devices"]').click();
      const node = page.locator('section[data-port="/dev/cu.usbserial-14140"]');
      await node.locator('[data-action="flash"]').click();
      await node.locator('[data-action="next"]').click();
      await node.locator('[data-action="flash-now"]').click();
      await page.locator('[data-tab="console"]').click();
      await page.getByText("radio_button is being flashed onto it").waitFor();
      await page.locator('[data-link="cable"]').waitFor({ timeout: 8_000 });
    },
  },
  {
    query: "console=busy",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="console"]').click();
      await page.locator('[data-open="/dev/cu.usbmodem14101"]').click();
      await page.getByText("Another program has its port open").waitFor();
    },
  },
  {
    query: "flows=running&download=saved",
    ready: "kitchen",
    small: true,
    steps: async (page) => {
      await page.locator('[data-tab="flows"]').click();
      await page.getByText("Saved: /Users/eva/Downloads/flows.json").waitFor();
      await page.locator("[data-download] button").click();
      await page.locator("[data-download]").waitFor({ state: "detached" });
    },
  },
  {
    query: "flows=running&download=failed&lang=cs",
    ready: "Spárovat uzel",
    steps: async (page) => {
      await page.locator('[data-tab="flows"]').click();
      await page.getByText("Soubor se nepodařilo uložit: /Users/eva/Downloads/flows.json").waitFor();
    },
  },
  {
    // The question on top takes its place from the page, which still fits the window.
    query: "flows=running&closing=flows_unsaved",
    ready: "changes in Flows that you have not deployed",
    steps: async (page) => {
      await page.locator('[data-tab="flows"]').click();
      await page.locator('iframe[title="Editor"]').waitFor();
      const over = await page.evaluate(() => {
        const main = document.querySelector("main");
        return main === null ? 0 : main.scrollHeight - main.clientHeight;
      });
      if (over > 0) throw new Error(`the page is ${over} px too high for the window`);
      await page.locator('main [data-action="no"]').click();
      await page.getByText("changes in Flows that you have not deployed").waitFor({ state: "detached" });
    },
  },
  {
    query: "console=mismatch",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="console"]').click();
      await page.locator('[data-open="/dev/cu.usbmodem14101"]').click();
      await page.locator("p.error", { hasText: "radio_gateway v0.1.0 was built from another version" }).waitFor();
      const line = page.getByPlaceholder("Flash the board first");
      await line.fill("help");
      if (await page.locator('[data-action="send"]').isEnabled()) throw new Error("a command for a board that reads none");
    },
  },
  {
    query: "lang=cs&console=",
    ready: "Spárovat uzel",
    small: true,
    steps: async (page) => {
      await page.locator('[data-tab="console"]').click();
      await page.getByText("Žádná konzole není otevřená").waitFor();
      await page.locator('[data-open="/dev/cu.usbmodem14101"]').click();
      await page.getByText("Připojeno, brána na ní běží dál").waitFor();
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
    query: "messages=empty",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="messages"]').click();
      await page.getByText("No messages yet").waitFor();
    },
  },
  {
    // Node-RED: turned on, a change that is not deployed stays while another page is shown, and is asked about.
    query: "nodes=3",
    ready: "kitchen",
    steps: async (page) => {
      await page.route("**/dashboard", (r) => r.fulfill({ contentType: "text/html", body: "<h1>My nodes</h1>" }));
      await page.locator('[data-tab="flows"]').click();
      await page.getByText("Automate with Node-RED").waitFor();
      await page.locator('[data-action="turn-on"]').click();
      await page.locator('[data-flows="running"]').waitFor();
      const editor = page.frameLocator('iframe[title="Editor"]');
      await editor.getByRole("textbox", { name: "A flow" }).fill("lamp");
      await page.locator('[data-tab="nodes"]').click();
      await page.getByRole("button", { name: "kitchen", exact: true }).waitFor();
      await page.locator('[data-tab="flows"]').click();
      await page.locator('[data-view="dashboard"]').click();
      await page.frameLocator('iframe[title="Dashboard"]').getByText("My nodes").waitFor();
      await page.locator('[data-action="log"]').click();
      await page.locator('[data-pane="flows-log"]').getByText("Started flows").waitFor();
      await page.locator('[data-action="restart"]').click();
      await page.locator('[data-flows="starting"]').waitFor();
      await page.locator('[data-flows="running"]').waitFor();
      await page.locator('[data-view="editor"]').click();
      const flow = editor.getByRole("textbox", { name: "A flow" });
      if ((await flow.inputValue()) !== "lamp") throw new Error("the editor was loaded again");
      await page.locator('[data-action="turn-off"]').click();
      await page.getByText("changes in Flows that you have not deployed").waitFor();
      await page.locator('[data-action="no"]').click();
      await editor.getByRole("button", { name: "Deploy" }).click();
      await page.locator('[data-action="turn-off"]').click();
      await page.locator('[data-action="turn-on"]').waitFor();
    },
  },
  {
    query: "flows=safe",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="flows"]').click();
      await page.getByText("they are shown but do not run").waitFor();
      await page.getByRole("button", { name: "Show the log" }).click();
      await page.locator('[data-level="error"]').waitFor();
    },
  },
  {
    query: "flows=failed&theme=dark",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-tab="flows"]').click();
      await page.getByText("ended three times in a row").waitFor();
      await page.locator('[data-pane="flows-log"]').waitFor();
      await page.locator('[data-action="again"]').click();
      await page.locator('[data-flows="running"]').waitFor();
    },
  },
  {
    query: "flows=unpacking&lang=cs",
    ready: "Spárovat uzel",
    small: true,
    steps: async (page) => {
      await page.locator('[data-tab="flows"]').click();
      await page.getByText("Flows se připravuje").waitFor();
    },
  },
  {
    query: "lang=cs&messages=quiet&theme=dark",
    ready: "Spárovat uzel",
    steps: async (page) => {
      await page.locator('[data-tab="messages"]').click();
      await page.getByText("gateway/status", { exact: true }).waitFor();
      await page.locator('[data-action="publish"]').click();
      await page.getByRole("button", { name: "Publikovat", exact: true }).waitFor();
      await page.getByRole("radio", { name: "Do brány" }).click();
      await page.getByText("Filtru neodpovídá žádná zpráva.").waitFor();
    },
  },
];

/** Text that only a rendering bug puts on screen. */
const BAD_TEXT: RegExp[] = [/\bundefined\b/, /\bNaN\b/, /\[object \w+\]/, /\{[a-z_]+\}/];

/** Every page that is built, in the smallest window, in both languages: nothing is cut off. */
for (const lang of ["en", "cs"]) {
  for (const tab of ["nodes", "messages", "flows", "devices", "console"]) {
    ALL.push({
      query: `lang=${lang}&page=${tab}`,
      ready: lang === "en" ? "Pair a node" : "Spárovat uzel",
      small: true,
      steps: async (page) => {
        await page.locator(`[data-tab="${tab}"]`).click();
        await page.waitForTimeout(700);
      },
    });
  }
}

/** Cases that run at the same time, each in a page of its own. */
const AT_ONCE = 6;

/** `--only=<text>`: the cases whose query has it, for work on one of them. */
const only = process.argv.find((a) => a.startsWith("--only="))?.slice("--only=".length);
const CASES = only === undefined ? ALL : ALL.filter((c) => c.query.includes(only));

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

/** In the page: what has more in it than its width shows. What is cut on purpose ends in an ellipsis. */
function tooWide(): string[] {
  return [...document.querySelectorAll<HTMLElement>("body, main, main *")]
    .filter((el) => el.scrollWidth > el.clientWidth + 1 && el.clientWidth > 1)
    .filter((el) => {
      const style = getComputedStyle(el);
      return style.overflowX !== "visible" && style.textOverflow !== "ellipsis" && !el.matches("input, textarea");
    })
    .map((el) => `<${el.tagName.toLowerCase()} class="${el.className}"> is ${el.scrollWidth - el.clientWidth} px too wide`);
}

/** The problems of one case: none means it passed. */
async function run({ query, ready, small, steps }: Case): Promise<string[]> {
  const page = await browser.newPage({ viewport: small ? { width: 780, height: 560 } : { width: 1060, height: 820 } });
  page.setDefaultTimeout(10_000);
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
    problems.push(...(await page.evaluate(tooWide)));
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
      const name = `${c.query || "(default)"}${c.small ? ", small" : ""}`;
      const problems = await run(c);
      if (problems.length) failures.push(`${name}\n  ${problems.join("\n  ")}`);
      else console.log(`ok  ${name}`);
      if (queue.length === CASES.length - 1) return;
    }
  };
  await work();
  await Promise.all(Array.from({ length: AT_ONCE }, work));
} finally {
  await browser.close();
  await server.close();
}

if (failures.length) {
  console.error(`\n${failures.length} case(s) failed:\n${failures.join("\n")}`);
  process.exit(1);
}
