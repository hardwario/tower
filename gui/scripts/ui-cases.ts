// The cases of the UI smoke test (ui-smoke.ts): each loads the preview in a state, opens a page and uses it as
// a person would.

import type { Locator, Page } from "playwright-core";

/** One page load of the preview. */
export interface Case {
  /** The preview's query string (its parameters select the mocked state). */
  query: string;
  /** The page to open; the app starts on the Dashboard. */
  tab?: string;
  /** Text the page shows once it has rendered (its title without one). */
  ready?: string;
  /** In the smallest window the app has (`open_main_window` in lib.rs). */
  small?: boolean;
  /** Where the computer is, by its time zone. */
  timezone?: string;
  /** What to do then; each step waits for what it expects to see. */
  steps?: (page: Page) => Promise<void>;
}

/** A node in the list, by its address; a board by its port. */
const row = (page: Page, addr: string) => page.locator(`li[data-addr="0x0000${addr}"]`);
const open = (page: Page, addr: string) => row(page, addr).getByRole("button").first().click();
const part = (page: Page, key: string) => page.locator(`[data-tab-key="${key}"]`).click();
const board = (page: Page, port: string) => page.locator(`section[data-port="/dev/cu.${port}"]`);
const menu = async (page: Page, port: string, action: string) => {
  await board(page, port).getByRole("button", { name: "More" }).click();
  await board(page, port).locator(`[role="menuitem"][data-action="${action}"]`).click();
};
const BUTTON = "usbserial-14140";
const BLANK = "usbserial-14130";

const GATEWAY: Case[] = [
  { query: "gateway=asking&dongles=0&nodes=0", tab: "nodes", ready: "Plug the Radio Dongle into USB" },
  {
    // The chosen dongle is unplugged: its nodes stay, so another one is asked about first.
    query: "gateway=asking&dongles=2",
    tab: "nodes",
    ready: "Choose the Radio Dongle for the gateway",
    steps: async (page) => {
      await row(page, "ab10").waitFor();
      const second = page.locator('li[data-dongle="bc-usb-dongle-1.0-0003"]');
      await second.locator('[data-action="use-as-gateway"]').click();
      await second.getByText("Move the gateway to this Radio Dongle?").waitFor();
      await row(page, "ab10").waitFor();
      await second.locator('[data-action="yes"]').click();
      await row(page, "be01").waitFor();
      await page.getByText("Choose the Radio Dongle for the gateway").waitFor({ state: "detached" });
    },
  },
  {
    // The first choice: one click.
    query: "gateway=asking&chosen=none&nodes=0",
    tab: "nodes",
    ready: "Choose the Radio Dongle for the gateway",
    steps: async (page) => {
      await page.locator('[data-action="use-as-gateway"]').click();
      await row(page, "be01").waitFor();
    },
  },
  {
    // From a running gateway: asked once, inline.
    query: "dongles=1",
    tab: "devices",
    ready: "It is ready to be the gateway",
    steps: async (page) => {
      const spare = board(page, "usbmodem14201");
      const use = spare.locator('[data-action="use-as-gateway"]');
      await use.click();
      await spare.getByText("Move the gateway to this Radio Dongle?").waitFor();
      await spare.locator('[data-action="no"]').click();
      await use.click();
      await spare.locator('[data-action="yes"]').click();
      await spare.getByText("Your gateway runs on it.").waitFor();
      // The one it left is offered now.
      await board(page, "usbmodem14101").locator('[data-action="use-as-gateway"]').waitFor();
    },
  },
  {
    query: "gateway=asking&chosen=none&choose=fail",
    tab: "nodes",
    ready: "Choose the Radio Dongle for the gateway",
    steps: async (page) => {
      await page.locator('[data-action="use-as-gateway"]').click();
      await page.getByText("is not a gateway yet").waitFor();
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
  { query: "gateway=flashing", tab: "nodes", ready: "The gateway gets new firmware" },
  {
    // One click from what is wrong to what helps.
    query: "gateway=refused",
    ready: "It runs other firmware",
    steps: async (page) => {
      await page.locator('[data-action="install-gateway"]').click();
      await board(page, "usbmodem14101").locator('[data-action="flash-now"]').waitFor();
    },
  },
  {
    // The broker's port is taken: said once.
    query: "gateway=lost",
    ready: "The MQTT broker could not start",
    steps: async (page) => {
      if (await page.getByText("The gateway could not start").count()) throw new Error("two banners for one cause");
      await page.locator('[data-action="change-port"]').click();
      await page.getByText("Port", { exact: true }).waitFor();
    },
  },
  {
    // A dongle that is fine is not told to become the gateway: the banner has the cause.
    query: "gateway=lost&nodes=0",
    ready: "The message above says why",
    steps: async (page) => {
      if (await page.locator('[data-action="first-gateway"]').count()) throw new Error("an install that does not help");
    },
  },
  {
    query: "gateway=refused&nodes=0",
    ready: "needs to become the gateway",
    steps: async (page) => {
      await page.locator('[data-action="first-gateway"]').waitFor();
    },
  },
  {
    // Who had nodes waits for them, and is not shown the way to the first one.
    query: "gateway=busy&nodes=0&known",
    ready: "Waiting for the gateway",
    steps: async (page) => {
      if (await page.getByText("Welcome to TOWER").count()) throw new Error("the first steps of somebody who has nodes");
    },
  },
  { query: "nodes=0&known", ready: "Welcome to TOWER" },
  { query: "gateway=off&nodes=0", ready: "Waiting for the gateway" },
  { query: "gateway=remote&nodes=0", ready: "No nodes yet" },
  { query: "service=fail", ready: "The app's service did not start" },
  { query: "link=mismatch", ready: "built from another version" },
  { query: "link=failed", ready: "Cannot reach the MQTT broker" },
  // The demo leaves the boards on USB alone, and says so where they would be.
  { query: "simulated=1", tab: "devices", ready: "It leaves the boards on USB alone" },
  { query: "simulated=1", tab: "console", ready: "It leaves the boards on USB alone" },
  {
    // Without a board: into the demo, and back.
    query: "nodes=0&devices=0&gateway=asking&dongles=0",
    ready: "No boards at hand?",
    steps: async (page) => {
      await page.locator('[data-action="demo"]').click();
      await page.getByText("This is a demo").waitFor();
      await page.locator('[data-action="end-demo"]').click();
      await page.getByText("No boards at hand?").waitFor();
    },
  },
  {
    query: "nodes=1",
    tab: "nodes",
    ready: "kitchen",
    steps: async (page) => {
      await page.locator('[data-action="gateway"]').click();
      await page.getByText("serial: opened").waitFor();
      await page.locator('[data-action="reboot"]').click();
      await page.locator('[data-action="yes"]').click();
      await page.getByText("The gateway is restarting.").waitFor();
      await page.getByRole("img", { name: "Noise on the channel" }).waitFor();
      // How well it hears a node, which is a way to that node.
      await page.getByRole("button", { name: "kitchen Excellent signal" }).click();
      await page.getByRole("heading", { name: "kitchen" }).waitFor();
    },
  },
];

const DASHBOARD: Case[] = [
  {
    // Every node has its card: its value, its chart, what it can be told to do.
    query: "",
    ready: "6 nodes, 4 reporting",
    steps: async (page) => {
      const card = (addr: string) => page.locator(`section[data-addr="0x0000${addr}"]`);
      await card("ab12").locator("svg path.line").first().waitFor();
      await card("ab13").locator("svg rect").first().waitFor();
      await page.getByRole("radio", { name: "7 d" }).click();
      // A drag in one chart moves all of them, and brings back what is beside them.
      const axis = () => card("ab12").locator("svg text").last().innerHTML();
      const was = await axis();
      await drag(page, card("ab13").locator(".activity"), 0.2, 0.9);
      await noHoles(page);
      if ((await axis()) === was) throw new Error("the other charts stayed");
      await page.locator('[data-action="now"]').click();
      await card("ab14").getByRole("switch", { name: "Power relay" }).click();
      await card("ab14").getByRole("switch", { name: "Power relay", checked: false }).waitFor();
      // A large window has room for a third column.
      const size = page.viewportSize();
      await page.setViewportSize({ width: 1680, height: 1000 });
      await page.locator(".cards > .column:nth-child(3) section").first().waitFor();
      if (size) await page.setViewportSize(size);
      await card("ab12").getByRole("button").first().click();
      await page.getByRole("heading", { name: "bedroom" }).waitFor();
    },
  },
  {
    // The user puts the cards in order, by hand or with the keys, and leaves one out.
    query: "",
    ready: "6 nodes, 4 reporting",
    steps: async (page) => {
      const names = () => page.locator("li .name").allInnerTexts();
      const is = async (wanted: string) => {
        const now = (await names()).join(", ");
        if (now !== wanted) throw new Error(`the order is ${now}`);
      };
      // The rows are at their places at once.
      await page.emulateMedia({ reducedMotion: "reduce" });
      await page.locator('[data-action="arrange"]').click();
      await is("bedroom, Climate monitor, garage, hallway, kitchen, living room");
      await page.getByRole("button", { name: "Move living room up" }).focus();
      await page.keyboard.press("Enter");
      await page.keyboard.press("Enter");
      await is("bedroom, Climate monitor, garage, living room, hallway, kitchen");
      const grip = (addr: string) => row(page, addr).locator(".grip").boundingBox();
      const [from, to] = [await grip("ab10"), await grip("ab12")];
      if (!from || !to) throw new Error("no grips");
      await page.mouse.move(from.x + 5, from.y + 20);
      await page.mouse.down();
      await page.mouse.move(to.x + 5, to.y + 20, { steps: 8 });
      await page.mouse.up();
      await is("kitchen, bedroom, Climate monitor, garage, living room, hallway");
      await page.getByRole("switch", { name: "Show garage on the Dashboard" }).click();
      await page.locator('[data-action="arranged"]').click();
      const cards = page.locator("section[data-addr]");
      if ((await cards.count()) !== 5) throw new Error("the hidden card is there");
      if (!(await cards.first().innerText()).startsWith("kitchen")) throw new Error("kitchen is not the first");
      // The value that was clicked stays in the chart.
      const humidity = page.locator('section[data-addr="0x0000ab11"]').getByTitle("Humidity");
      await humidity.click();
      await page.locator('[data-tab="nodes"]').click();
      await page.locator('[data-tab="dashboard"]').click();
      await page.locator('section[data-addr="0x0000ab11"] [aria-pressed="true"][title="Humidity"]').waitFor();
    },
  },
  {
    // The first steps lead to what each of them needs.
    query: "nodes=0",
    ready: "Welcome to TOWER",
    steps: async (page) => {
      await page.locator('[data-action="first-firmware"], [data-action="first-cable"]').first().waitFor();
      await page.locator('[data-action="first-air"]').click();
      await page.getByText("Waiting for a node").waitFor();
    },
  },
  {
    // Where radios use another band, it is changed before the first node is paired.
    query: "nodes=0",
    ready: "another radio band",
    timezone: "America/Chicago",
    steps: async (page) => {
      await page.locator('[data-action="first-band"]').click();
      await page.getByText("Europe (868 MHz)").waitFor();
      await page.locator('[data-action="band"]').click();
      await page.getByText("pair each of them again").waitFor();
      await page.locator('[data-action="yes"]').click();
      await page.getByText("The gateway is on the new band").waitFor();
      await page.locator("dl").getByText("North America (915 MHz)").waitFor();
      // Who pairs over the air hears why a new board may not answer.
      await page.locator('[data-action="back"]').click();
      await page.getByRole("button", { name: "Pair a node" }).first().click();
      await page.getByText("pair it over its cable the first time").waitFor();
    },
  },
  {
    query: "nodes=0&devices=0&lang=cs",
    ready: "TOWER",
    small: true,
  },
];

const NODES: Case[] = [
  {
    query: "",
    tab: "nodes",
    ready: "kitchen",
    steps: async (page) => {
      // A relay switches in the list; the row opens the node.
      const garage = row(page, "ab14");
      await garage.getByRole("switch", { name: "Power relay" }).click();
      await garage.getByRole("switch", { name: "Power relay", checked: false }).waitFor();
      await open(page, "ab11");
      await page.getByRole("heading", { name: "living room" }).waitFor();
      await page.locator('button[data-prop="humidity"]').click();
      await page.locator("svg path.line").first().waitFor();
      await page.locator('[data-action="back"]').click();
      await garage.waitFor();
    },
  },
  {
    // A control of a node that sleeps waits for its report; a setting goes back to its default.
    query: "",
    tab: "nodes",
    ready: "bedroom",
    steps: async (page) => {
      await open(page, "ab12");
      await page.getByRole("radio", { name: "Manual" }).click();
      await page.locator('[data-prop="mode"]').getByText("Waits for the node's next report").waitFor();
      await part(page, "settings");
      const period = page.locator('[data-prop="sample-period"]');
      await period.getByRole("spinbutton").fill("120");
      await period.getByRole("spinbutton").press("Enter");
      await period.locator('[role="status"], [data-action="default"]').first().waitFor();
    },
  },
  {
    // A meter's count is a value with its chart; to set it to what the meter shows is with the settings.
    query: "nodes=7",
    tab: "nodes",
    ready: "garden",
    steps: async (page) => {
      await open(page, "ab16");
      await page.locator('button[data-prop="count-a"]').getByText("1,284").waitFor();
      await page.locator("svg path.line").first().waitFor();
      await page.getByText("Reading of the Soil Sensor").waitFor();
      await part(page, "settings");
      const count = page.locator('[data-prop="count-a"]');
      if (await count.getByRole("slider").count()) throw new Error("a slider over two thousand million pulses");
      await count.getByRole("spinbutton").fill("5021");
      await count.getByRole("spinbutton").press("Enter");
      await count.getByText("Waits for the node's next report").waitFor();
      await page.getByRole("radio", { name: "A flood detector" }).first().click();
    },
  },
  {
    query: "set=fail",
    tab: "nodes",
    ready: "garage",
    steps: async (page) => {
      // In the list it says why, and shows what the relay still is.
      await row(page, "ab14").getByRole("switch", { name: "Power relay" }).click();
      await row(page, "ab14").getByText("The gateway is busy with something else").waitFor();
      await row(page, "ab14").getByRole("switch", { name: "Power relay", checked: true }).waitFor();
      await open(page, "ab14");
      await page.getByRole("switch", { name: "Power relay" }).click();
      await page.locator('[data-prop="power-relay"] [data-action="dismiss"]').click();
      await page.getByRole("switch", { name: "Power relay", checked: true }).waitFor();
    },
  },
  {
    query: "",
    tab: "nodes",
    ready: "garage",
    steps: async (page) => {
      await open(page, "ab14");
      await part(page, "shell");
      await page.getByRole("button", { name: "system status" }).click();
      await page.getByText("session: 41").waitFor({ timeout: 8_000 });
      await page.getByRole("textbox", { name: "Command" }).fill("x".repeat(60));
      await page.getByText("at most 56 characters").waitFor();
    },
  },
  {
    query: "nodes=2",
    tab: "nodes",
    ready: "kitchen",
    steps: async (page) => {
      await open(page, "ab10");
      await page.locator('[data-action="rename"]').click();
      const input = page.getByRole("textbox", { name: "Name" });
      await input.fill("living room");
      await input.press("Enter");
      await page.getByText("The gateway refused it").waitFor();
      // Given up, it leaves nothing behind.
      await input.press("Escape");
      await page.getByText("The gateway refused it").waitFor({ state: "detached" });
      await page.locator('[data-action="rename"]').click();
      await input.fill("pantry");
      await input.press("Enter");
      await page.getByRole("heading", { name: "pantry" }).waitFor();
      // A new key: the page says that it is on its way until the node has it.
      await part(page, "about");
      await page.getByRole("img", { name: "Signal", exact: true }).waitFor();
      const renew = page.locator('[data-action="renew"]');
      await renew.click();
      await page.getByText("Waiting for a new key").waitFor();
      if (!(await renew.isDisabled())) throw new Error("a second request while the first one waits");
      await page.getByText("Waiting for a new key").waitFor({ state: "detached" });
      const remove = page.locator('[data-action="remove"]');
      await remove.click();
      await page.getByText("Remove pantry?").waitFor();
      // The keyboard starts on the answer that changes nothing, and Escape is it.
      await page.keyboard.press("Escape");
      await page.getByText("Remove pantry?").waitFor({ state: "detached" });
      await page.waitForFunction(() => document.activeElement?.getAttribute("data-action") === "remove");
      await remove.click();
      await page.locator('[data-action="yes"]').click();
      await row(page, "ab11").waitFor();
      await row(page, "ab10").waitFor({ state: "detached" });
    },
  },
  { query: "nodes=0", tab: "nodes", ready: "No nodes yet" },
  { query: "theme=dark&nodes=1", tab: "nodes", ready: "kitchen" },
  { query: "pairing=open", tab: "nodes", ready: "Waiting for a node" },
  {
    query: "pairing=refused",
    tab: "nodes",
    ready: "kitchen asks to join, but it is in the list already",
    steps: async (page) => {
      await page.locator('[data-action="remove-refused"]').click();
      await page.getByText("0xab10 is out of the list").waitFor();
      await row(page, "ab10").waitFor({ state: "detached" });
    },
  },
  {
    query: "pairing=joined",
    tab: "nodes",
    ready: "Node 0xcd34 joined",
    steps: async (page) => {
      await page.locator(".pairing").getByRole("button", { name: "Close" }).click();
      await page.locator(".pairing").waitFor({ state: "detached" });
    },
  },
  {
    query: "pairing=",
    tab: "nodes",
    ready: "Pair a node",
    steps: async (page) => {
      // Taken back, and asked for again.
      await page.getByRole("button", { name: "Pair a node" }).click();
      await page.getByText("Waiting for a node").waitFor();
      await page.getByRole("button", { name: "Cancel" }).click();
      await page.locator(".pairing").waitFor({ state: "detached" });
      await page.getByRole("button", { name: "Pair a node" }).click();
      await page.getByText("Node 0xcd34 joined").waitFor({ timeout: 8_000 });
      await page.getByRole("button", { name: "Done" }).click();
      await row(page, "cd34").waitFor();
      // Removed and paired again, the same node shows its join again.
      await open(page, "cd34");
      await part(page, "about");
      await page.locator('[data-action="remove"]').click();
      await page.locator('[data-action="yes"]').click();
      await row(page, "ab10").waitFor();
      await row(page, "cd34").waitFor({ state: "detached" });
      await page.getByRole("button", { name: "Pair a node" }).click();
      await page.getByText("Node 0xcd34 joined").waitFor({ timeout: 8_000 });
    },
  },
];

const DEVICES: Case[] = [
  {
    // From a board without firmware to a paired node.
    query: "devices=",
    tab: "devices",
    ready: "Your gateway runs on it.",
    steps: async (page) => {
      await board(page, BUTTON).getByText("Push button, paired as kitchen.").waitFor();
      const blank = board(page, BLANK);
      await blank.getByText("It has no TOWER firmware").waitFor();
      await blank.locator('[data-action="flash"]').click();
      if (await blank.locator('[data-image="radio_gateway"]').count())
        throw new Error("the gateway is offered for a Core Module");
      if (await blank.locator('[data-action="flash-now"]').isEnabled()) throw new Error("nothing is chosen yet");
      await blank.locator('[data-image="radio_climate"]').click();
      await blank.locator('[data-action="flash-now"]').click();
      // The flash goes on while another page is open, and the board is not offered another one.
      await blank.getByRole("progressbar").waitFor();
      await page.locator('[data-tab="nodes"]').click();
      await page.locator('[data-tab="devices"]').click();
      await blank.getByRole("progressbar").waitFor();
      if (await blank.locator('[data-action="flash"]').count()) throw new Error("two flashes of one board");
      await blank.getByText("Climate monitor is installed.").waitFor({ timeout: 8_000 });
      await blank.locator('[data-action="pair-next"]').click({ timeout: 8_000 });
      await blank.getByRole("textbox", { name: "Name" }).fill("attic");
      await blank.locator('[data-action="pair-now"]').click();
      await blank.getByText("attic is paired.").waitFor();
      await blank.locator('[data-action="open-node"]').click();
      await page.getByRole("heading", { name: "attic" }).waitFor();
    },
  },
  {
    // The gateway's own dongle: it is offered the firmware of this app, and the nodes are there again after it.
    query: "firmware=v0.9.0",
    tab: "devices",
    ready: "Its firmware is v0.9.0",
    steps: async (page) => {
      const dongle = board(page, "usbmodem14101");
      await dongle.locator('[data-action="flash"]').click();
      await dongle.getByText("The gateway pauses for that moment.").waitFor();
      await dongle.locator('[data-action="flash-now"]').click();
      await dongle.getByRole("progressbar").waitFor();
      await page.locator('[data-tab="nodes"]').click();
      await page.getByText("The gateway gets new firmware").waitFor();
      await page.getByText("The gateway gets new firmware").waitFor({ state: "detached" });
      await row(page, "ab10").waitFor();
      await page.locator('[data-tab="devices"]').click();
      await dongle.getByText("your nodes are still paired with it").waitFor();
      await dongle.getByText("Your gateway runs on it.", { exact: true }).waitFor();
    },
  },
  {
    // The window was asked to close, and a flash failed: it stays, and no longer says that it closes.
    query: "closing=flashing&flash=fail",
    tab: "devices",
    steps: async (page) => {
      await page.getByText("the app closes right after it").waitFor();
      const blank = board(page, BLANK);
      await blank.locator('[data-action="flash"]').click();
      await blank.locator('[data-image="radio_climate"]').click();
      await blank.locator('[data-action="flash-now"]').click();
      await blank.getByText("Climate monitor was not installed").waitFor();
      await page.getByText("the app closes right after it").waitFor({ state: "detached" });
    },
  },
  {
    // A file of the user's own.
    query: "devices=own",
    tab: "devices",
    steps: async (page) => {
      const blank = board(page, BLANK);
      await blank.locator('[data-action="flash"]').click();
      const file = (size: number) => ({ name: "blinky-mine.bin", mimeType: "application/octet-stream", buffer: Buffer.alloc(size) });
      await blank.locator('input[type="file"]').setInputFiles(file(200 * 1024));
      await blank.getByText("does not fit into the board").waitFor();
      if (await blank.locator('[data-action="flash-now"]').isEnabled()) throw new Error("a file that does not fit can be installed");
      await blank.locator('input[type="file"]').setInputFiles(file(76_104));
      await blank.getByText("blinky-mine.bin").waitFor();
      await blank.locator('[data-action="flash-now"]').click();
      await blank.getByText("blinky-mine.bin is installed.").waitFor({ timeout: 8_000 });
    },
  },
  {
    // A Core Module r1 in its bootloader: it comes back on another port, and its card with it.
    query: "r1=1",
    tab: "devices",
    ready: "It waits for firmware.",
    steps: async (page) => {
      const r1 = page.locator('section[data-port="dfu:20-1"]');
      // It is off USB for a while, and the system lists it last then: its card stays where it was.
      const place = async (port: string) => {
        const ports = await page.locator("section[data-port]").evaluateAll((all) => all.map((s) => s.getAttribute("data-port")));
        return ports.indexOf(port);
      };
      const before = await place("dfu:20-1");
      await r1.getByRole("button", { name: "More" }).click();
      await r1.getByRole("menuitem").first().waitFor();
      if (await r1.locator('[data-action="console"]').count()) throw new Error("a console of a bootloader");
      await page.keyboard.press("Escape");
      await r1.locator('[data-action="flash"]').click();
      if (await r1.locator('[data-image="radio_actuator"]').count())
        throw new Error("firmware that does not fit an r1 is offered for one");
      await r1.locator('[data-image="radio_motion"]').click();
      await r1.locator('[data-action="flash-now"]').click();
      await r1.getByText("Writing").waitFor();
      if ((await place("dfu:20-1")) !== before) throw new Error("the card moved while it was flashed");
      const after = board(page, "usbmodem11201");
      await after.getByText("Motion and vibration detector is installed.").waitFor({ timeout: 8_000 });
      await after.locator('[data-action="pair-next"]').waitFor();
      if ((await place("/dev/cu.usbmodem11201")) !== before) throw new Error("the card moved once it was flashed");
    },
  },
  {
    query: "board=orphan",
    tab: "devices",
    ready: "which does not know it any more",
    steps: async (page) => {
      await board(page, BUTTON).locator('[data-action="pair"]').click();
      await board(page, BUTTON).getByRole("textbox", { name: "Name" }).waitFor();
    },
  },
  { query: "board=lost_key", tab: "devices", ready: "The gateway knows it as kitchen, but it has lost its key" },
  {
    query: "board=elsewhere&gateway=off",
    tab: "devices",
    ready: "paired with the gateway 0xc0ffee",
    steps: async (page) => {
      if (await page.locator('[data-action="use-as-gateway"]').count())
        throw new Error("a dongle is offered as the gateway in remote mode");
    },
  },
  { query: "devices=0", tab: "devices", ready: "Plug in a board" },
  {
    query: "flash=fail",
    tab: "devices",
    ready: "paired as kitchen",
    steps: async (page) => {
      const node = board(page, BUTTON);
      await menu(page, BUTTON, "flash");
      // What it runs now is chosen already.
      await node.locator('[data-action="flash-now"]').click();
      await node.getByText("Push button was not installed").waitFor({ timeout: 8_000 });
      await node.getByText("The board's bootloader did not answer").waitFor();
      await node.locator('[data-action="retry"]').click();
      await node.getByText("What should it be?").waitFor();
    },
  },
  { query: "lang=cs&devices=", tab: "devices", ready: "Desky TOWER" },
];

/** Drag in a chart, from one part of its width to another. */
async function drag(page: Page, chart: Locator, from: number, to: number, during?: () => Promise<unknown>): Promise<void> {
  const box = await chart.boundingBox();
  if (!box) throw new Error("no chart to drag");
  const y = box.y + box.height / 2;
  await page.mouse.move(box.x + from * box.width, y);
  await page.mouse.down();
  await page.mouse.move(box.x + to * box.width, y, { steps: 8 });
  await during?.();
  await page.mouse.up();
  const after = await chart.boundingBox();
  if (after?.y !== box.y) throw new Error("the chart went away from under the pointer");
}

/** Every line goes from one side of its chart to the other. */
async function noHoles(page: Page): Promise<void> {
  await page.waitForFunction(() =>
    [...document.querySelectorAll<SVGSVGElement>(".chart svg svg")].every((plot) => {
      const [all, line] = [plot.getBoundingClientRect(), plot.querySelector("path.line")?.getBoundingClientRect()];
      return line !== undefined && line.left < all.left + 3 && line.right > all.right - 3;
    }),
  );
}

const HISTORY: Case[] = [
  {
    // All charts are moved, zoomed and marked together, and one of them fills the window.
    query: "nodes=5",
    tab: "history",
    ready: "Temperature",
    steps: async (page) => {
      const chart = (of: string) => page.locator(`[data-quantity^="${of}"] .chart`).first();
      const time = page.locator(".when [role=status]");
      const changed = async (act: () => Promise<unknown>) => {
        const before = await time.innerText();
        await act();
        await page.waitForFunction((was) => document.querySelector(".when [role=status]")?.textContent?.trim() !== was, before);
      };
      await chart("humidity").locator("path.line").waitFor();
      await changed(() => drag(page, chart("temperature"), 0.3, 0.8));
      await page.getByText(/ to /).first().waitFor();
      await noHoles(page);
      await page.keyboard.down("Control");
      await changed(() => page.mouse.wheel(0, -120));
      await page.keyboard.up("Control");
      await noHoles(page);
      // Plain scrolling is the page's.
      const still = await time.innerText();
      await page.mouse.wheel(0, 40);
      await page.waitForFunction(() => [...document.querySelectorAll("main, main *")].some((el) => el.scrollTop > 0));
      if ((await time.innerText()) !== still) throw new Error("scrolling the page moved the charts");
      await page.mouse.wheel(0, -400);
      await page.waitForFunction(() => [...document.querySelectorAll("main, main *")].every((el) => el.scrollTop === 0));
      await page.keyboard.down("Shift");
      await changed(() => drag(page, chart("temperature"), 0.4, 0.6, () => chart("humidity").locator(".choosing").waitFor()));
      await page.keyboard.up("Shift");
      if (await page.locator(".choosing").count()) throw new Error("the choice stays");
      // The same with keys, and back to now.
      await chart("temperature").focus();
      for (const key of ["-", "Shift+ArrowLeft", "+", "0"]) await changed(() => page.keyboard.press(key));
      await page.getByText("until now").waitFor();
      await page.locator('[data-quantity^="temperature"] [data-action="enlarge"]').click();
      const large = page.getByRole("dialog", { name: "Temperature" });
      const box = await large.locator(".chart").boundingBox();
      if (!box || box.height < 300) throw new Error(`the large chart is ${box?.height} high`);
      await large.locator('[data-level="max"]').click();
      if ((await large.locator("line.level.max").count()) !== 5) throw new Error("not a line for each node");
      await drag(page, large.locator(".chart"), 0.3, 0.6);
      await large.locator('[data-action="now"]').click();
      await page.keyboard.press("Escape");
      await large.waitFor({ state: "detached" });
      // The choice holds for every chart.
      await chart("humidity").locator("line.level.max").waitFor({ state: "attached" });
      await part(page, "events");
      await page.locator(".activity rect").first().waitFor();
      await drag(page, page.locator(".activity"), 0.3, 0.8);
      await page.locator('[data-action="now"]').click();
    },
  },
  {
    query: "",
    tab: "history",
    ready: "Temperature",
    steps: async (page) => {
      const temperature = page.locator('[data-quantity^="temperature"]');
      await temperature.locator("svg path.line").first().waitFor();
      const lines = async () => temperature.locator("tbody tr").count();
      if ((await lines()) !== 6) throw new Error(`${await lines()} lines for six nodes`);
      await page.locator('.chip[data-addr="0x0000ab12"]').click();
      await page.locator('.chip[data-addr="0x0000ab14"]').click();
      await page.waitForFunction(() => document.querySelectorAll('[data-quantity^="temperature"] tbody tr').length === 2);
      await page.locator('[data-quantity="radio/signal"] svg path.line').first().waitFor();
      // The arrow keys read the chart.
      await temperature.getByRole("img").first().focus();
      await page.keyboard.press("ArrowLeft");
      await temperature.locator(".tip").waitFor();
      await page.locator('[data-action="earlier"]').click();
      await page.locator('[data-action="now"]').click();
      await page.getByText("until now").waitFor();
      await part(page, "events");
      await page.getByText(/^\d+ events?$/).waitFor();
      await page.locator('[data-action="older"]').click();
      await page.getByRole("button", { name: "Export" }).click();
      await page.locator('[data-action="export-all"]').click();
      await page.getByText("18,240 lines saved:").waitFor();
    },
  },
  { query: "history=empty&lang=cs", tab: "history", ready: "Historie je prázdná" },
];

const SETTINGS: Case[] = [
  {
    // A broker on the network needs a login and encryption: said before it is stored.
    query: "",
    tab: "settings",
    ready: "Who can connect to the broker",
    steps: async (page) => {
      await page.getByRole("radio", { name: "The network" }).click();
      await page.getByText("A broker on the network needs a login.").waitFor();
      const name = page.getByRole("textbox", { name: "Login" });
      await name.click();
      await page.keyboard.type("tower");
      if ((await name.inputValue()) !== "tower") throw new Error("the field lost the keyboard while typing");
      await page.locator('input[type="password"]').fill("secret");
      await page.getByText("Choose a certificate").waitFor();
      if (await page.locator('[data-action="save"]').isEnabled()) throw new Error("a refused change can be stored");
      await page.getByRole("switch", { name: "Allow it without encryption" }).click();
      await page.locator('[data-action="save"]').click();
      await page.locator('[data-action="save"]').waitFor({ state: "detached" });
      // The password is stored and not shown.
      if (await page.locator('input[type="password"]').inputValue()) throw new Error("a stored password is shown");
      // Who connects from elsewhere is told where.
      await page.locator('[data-tab="connect"]').click();
      await page.getByText("mqtt://192.168.1.20:1883").waitFor();
      await page.getByText("As its broker enter 192.168.1.20, the port 1883, the name tower").waitFor();
      await page.locator('[data-tab="settings"]').click();
      await page.getByRole("radio", { name: "Elsewhere" }).click();
      await page.getByText("Fill in the address").waitFor();
      // Looked up elsewhere, it is still here.
      await page.locator('[data-tab="devices"]').click();
      await page.locator('[data-tab="settings"]').click();
      await page.getByText("Fill in the address").waitFor();
      await page.locator('[data-action="undo"]').click();
      await page.getByText("Who can connect to the broker").waitFor();
      await page.locator('[data-action="forget-all"]').click();
      await page.locator('[data-action="yes"]').click();
      await page.locator('[data-action="forget-all"]').waitFor({ state: "detached" });
    },
  },
  {
    query: "",
    tab: "settings",
    ready: "Language",
    steps: async (page) => {
      await page.locator("main").getByRole("combobox", { name: "Language" }).selectOption("cs");
      await page.getByRole("heading", { name: "Nastavení" }).waitFor();
      await page.locator("main").getByRole("radio", { name: "Tmavý" }).click();
      await page.waitForFunction(() => document.documentElement.dataset.theme === "dark");
      await page.locator('[data-action="licences"]').click();
      await page.getByText("Inter, the font: OFL-1.1").waitFor();
    },
  },
  {
    // Flows with changes that were not deployed: the switch asks too.
    query: "nodes=3&undeployed",
    tab: "flows",
    ready: "Automate with Node-RED",
    steps: async (page) => {
      await page.locator('[data-action="turn-on"]').click();
      await page.frameLocator('iframe[title="Editor"]').getByRole("textbox", { name: "A flow" }).fill("lamp");
      await page.locator('[data-tab="settings"]').click();
      const flows = page.getByRole("switch", { name: "Flows" });
      await flows.click();
      // The Flows page is still there, hidden, and asks the same.
      const shown = (selector: string) => page.locator(selector).filter({ visible: true });
      await shown("text=changes in Flows that you have not deployed").waitFor();
      await shown('[data-action="no"]').click();
      await page.getByRole("switch", { name: "Flows", checked: true }).click();
      await shown('[data-action="yes"]').click();
      await page.getByRole("switch", { name: "Flows", checked: false }).waitFor();
    },
  },
  {
    // A newer version is said below the one there is, until the user does not want to hear of it.
    query: "newer",
    tab: "settings",
    ready: "Open at login",
    steps: async (page) => {
      await page.getByRole("switch", { name: "Open at login" }).click();
      await page.locator('[role="switch"][aria-label="Open at login"][aria-checked="true"]').waitFor();
      await page.locator(".about .newer", { hasText: "99.0.0" }).waitFor();
      await page.getByRole("switch", { name: "Look for a newer version" }).click();
      await page.getByRole("link", { name: "99.0.0" }).first().waitFor({ state: "detached" });
    },
  },
];

const CONNECT: Case[] = [
  {
    query: "",
    tab: "connect",
    ready: "mqtt://127.0.0.1:1883",
    steps: async (page) => {
      await page.getByRole("combobox", { name: "Node" }).selectOption("0x0000ab14");
      await page.getByText("tower/nodes/0x0000ab14/set/power-relay", { exact: true }).waitFor();
      await page.getByText("the port 1883. Leave the login empty.").waitFor();
      await page.getByRole("switch", { name: "Let assistants on this computer connect" }).click();
      await page.getByText("claude mcp add").waitFor();
      if (await page.getByText("a1a1a1").count()) throw new Error("the token is on the page");
      await page.locator('[data-action="new-token"]').click();
      await page.locator('[data-action="yes"]').click();
      await page.getByText("There is a new token").waitFor();
    },
  },
  {
    query: "api=busy&nodes=0",
    tab: "connect",
    ready: "It finds them by itself",
    steps: async (page) => {
      await page.getByRole("switch", { name: "Let assistants on this computer connect" }).click();
      await page.getByText("Another port helps").waitFor();
    },
  },
];

const MESSAGES: Case[] = [
  {
    query: "nodes=2&messages=",
    tab: "messages",
    ready: "Messages",
    steps: async (page) => {
      await page.getByText("gateway/status", { exact: true }).waitFor();
      // The mock streams a message every 2 s; the first is the button's.
      await page.getByText("nodes/0x0000ab10/event/button").first().waitFor({ timeout: 6_000 });
      // The noise comes twice a second, and shows when it is asked for.
      const noise = page.getByText("radio/rssi", { exact: true });
      if (await noise.count()) throw new Error("The radio's noise is in the list");
      await page.getByRole("switch", { name: "Radio noise" }).click();
      await noise.first().waitFor();
      await page.getByRole("switch", { name: "Radio noise" }).click();
      await noise.first().waitFor({ state: "detached" });
      const filter = page.getByRole("searchbox", { name: "Filter" });
      await filter.fill("nodes/+/event/#");
      await page.getByText("gateway/status", { exact: true }).waitFor({ state: "detached" });
      await page.locator('[data-action="export"]').click();
      await page.getByText("TOWER messages.jsonl").waitFor();
      await page.locator(".saved").getByRole("button", { name: "Close" }).click();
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
    query: "messages=empty",
    tab: "messages",
    ready: "Messages",
    steps: async (page) => {
      await page.getByText("No messages yet").waitFor();
    },
  },
  {
    query: "lang=cs&messages=quiet&theme=dark",
    tab: "messages",
    ready: "Zprávy",
    steps: async (page) => {
      await page.getByText("gateway/status", { exact: true }).waitFor();
      await page.locator('[data-action="publish"]').click();
      await page.getByRole("button", { name: "Publikovat", exact: true }).waitFor();
      await page.getByRole("radio", { name: "Do brány" }).click();
      await page.getByText("Filtru neodpovídá žádná zpráva.").waitFor();
    },
  },

];

const CONSOLE: Case[] = [
  {
    // A board's console from its card: the log, the filter, the shell with Tab and the history, a restart.
    query: "console=",
    tab: "devices",
    ready: "paired as kitchen",
    steps: async (page) => {
      await menu(page, BUTTON, "console");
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
    tab: "console",
    ready: "Console",
    steps: async (page) => {
      await page.locator('[data-open="/dev/cu.usbserial-14140"]').click();
      await page.locator('[data-link="cable"]').waitFor();
      await page.locator('[data-tab="devices"]').click();
      await menu(page, BUTTON, "flash");
      await board(page, BUTTON).locator('[data-action="flash-now"]').click();
      await page.locator('[data-tab="console"]').click();
      await page.getByText("Push button is being installed on it").waitFor();
      await page.locator('[data-link="cable"]').waitFor({ timeout: 8_000 });
    },
  },
  {
    query: "console=busy",
    tab: "console",
    ready: "Console",
    steps: async (page) => {
      await page.locator('[data-open="/dev/cu.usbmodem14101"]').click();
      await page.getByText("Another program has its port open").waitFor();
    },
  },
  {
    query: "console=mismatch",
    tab: "console",
    ready: "Console",
    steps: async (page) => {
      await page.locator('[data-open="/dev/cu.usbmodem14101"]').click();
      await page.locator("p.error", { hasText: "radio_gateway v0.1.0 was built from another version" }).waitFor();
      const line = page.getByPlaceholder("Install the firmware first");
      await line.fill("help");
      if (await page.locator('[data-action="send"]').isEnabled()) throw new Error("a command for a board that reads none");
    },
  },
  {
    query: "lang=cs&console=",
    tab: "console",
    ready: "Konzole",
    small: true,
    steps: async (page) => {
      await page.getByText("Žádná konzole není otevřená").waitFor();
      await page.locator('[data-open="/dev/cu.usbmodem14101"]').click();
      await page.getByText("Připojeno, brána na ní běží dál").waitFor();
    },
  },

];

const FLOWS: Case[] = [
  {
    // Node-RED: turned on, a change that is not deployed stays while another page is shown, and is asked about.
    query: "nodes=3",
    tab: "flows",
    ready: "Automate with Node-RED",
    steps: async (page) => {
      await page.route("**/dashboard", (r) => r.fulfill({ contentType: "text/html", body: "<h1>My nodes</h1>" }));
      await page.getByText("Automate with Node-RED").waitFor();
      await page.locator('[data-action="turn-on"]').click();
      await page.locator('[data-flows="running"]').waitFor();
      const editor = page.frameLocator('iframe[title="Editor"]');
      await editor.getByRole("textbox", { name: "A flow" }).fill("lamp");
      await page.locator('[data-tab="nodes"]').click();
      await row(page, "ab10").waitFor();
      await page.locator('[data-tab="flows"]').click();
      await page.getByRole("radio", { name: "Dashboard" }).click();
      await page.frameLocator('iframe[title="Dashboard"]').getByText("My nodes").waitFor();
      await page.locator('[data-action="log"]').click();
      await page.locator('[data-pane="flows-log"]').getByText("Started flows").waitFor();
      await page.locator('[data-action="restart"]').click();
      await page.locator('[data-flows="starting"]').waitFor();
      await page.locator('[data-flows="running"]').waitFor();
      await page.getByRole("radio", { name: "Editor" }).click();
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
    tab: "flows",
    ready: "Flows",
    steps: async (page) => {
      await page.getByText("they are shown but do not run").waitFor();
      await page.getByRole("button", { name: "Show the log" }).click();
      await page.locator('[data-level="error"]').waitFor();
    },
  },
  {
    query: "flows=failed&theme=dark",
    tab: "flows",
    ready: "Flows",
    steps: async (page) => {
      await page.getByText("ended three times in a row").waitFor();
      await page.locator('[data-pane="flows-log"]').waitFor();
      await page.locator('[data-action="again"]').click();
      await page.locator('[data-flows="running"]').waitFor();
    },
  },
  {
    query: "flows=unpacking&lang=cs",
    tab: "flows",
    ready: "Flows",
    small: true,
    steps: async (page) => {
      await page.getByText("Flows se připravuje").waitFor();
    },
  },
  {
    query: "flows=running&download=saved",
    tab: "flows",
    ready: "Flows",
    small: true,
    steps: async (page) => {
      await page.getByText("Saved: /Users/eva/Downloads/flows.json").waitFor();
      await page.locator("[data-download] button").click();
      await page.locator("[data-download]").waitFor({ state: "detached" });
    },
  },
  {
    query: "flows=running&download=failed&lang=cs",
    tab: "flows",
    ready: "Flows",
    steps: async (page) => {
      await page.getByText("Soubor se nepodařilo uložit: /Users/eva/Downloads/flows.json").waitFor();
    },
  },
  {
    // The question on top takes its place from the page, which still fits the window.
    query: "flows=running&closing=flows_unsaved",
    tab: "flows",
    ready: "changes in Flows that you have not deployed",
    steps: async (page) => {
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

];

/** Every page, in the smallest window, in every language: nothing is cut off. */
const PAGES = ["dashboard", "nodes", "rules", "flows", "history", "messages", "devices", "console", "connect", "settings", "manual"];
const SMALL: Case[] = ["en", "cs", "sk", "de", "pl"].flatMap((lang) =>
  PAGES.map((tab): Case => ({
    query: `lang=${lang}&page=${tab}`,
    tab,
    small: true,
    steps: (page) => page.waitForTimeout(700),
  })),
);

/** The page of a node, each part of it, in the smallest window. */
const PARTS: Case[] = ["ab10", "ab11", "ab12", "ab14"].map((addr) => ({
  query: `lang=cs&node=${addr}`,
  tab: "nodes",
  ready: "Uzly",
  small: true,
  steps: async (page) => {
    await open(page, addr);
    for (const key of ["overview", "settings", "shell", "about"]) {
      await part(page, key);
      await page.waitForTimeout(200);
    }
  },
}));

const rule = (page: Page, id: string) => page.locator(`[data-rule="r-0000000${id}"]`);
const ruleMenu = async (page: Page, id: string, action: string) => {
  await rule(page, id).getByRole("button", { name: "More" }).click();
  await rule(page, id).locator(`[role="menuitem"][data-action="${action}"]`).click();
};

const RULES: Case[] = [
  {
    tab: "rules",
    query: "rules",
    ready: "Light in the evening",
    steps: async (page) => {
      await page.getByText("A node of this rule is not here any more").waitFor();
      await page.getByText("Left out, only if: 6:00 PM to 11:00 PM").or(page.getByText("Left out, only if: 18:00 to 23:00")).waitFor();
      const off = rule(page, "1").getByRole("switch", { name: "Light in the evening: on or off" });
      await off.click();
      await page.locator('[data-rule="r-00000001"] [aria-checked="false"]').waitFor();
      // What a rule says is told, and the notice leads here.
      await ruleMenu(page, "3", "run");
      const notice = page.locator(".notices").getByRole("button", { name: /^Time to air the room/ });
      await notice.click();
      await notice.waitFor({ state: "detached" });
      await ruleMenu(page, "2", "delete");
      await rule(page, "2").getByRole("button", { name: "Delete" }).click();
      await rule(page, "2").waitFor({ state: "detached" });
    },
  },
  {
    // From an idea to a rule.
    tab: "rules",
    query: "rules=none",
    ready: "Let your nodes work together",
    steps: async (page) => {
      await page.locator('[data-idea="light"]').click();
      await page.getByRole("heading", { name: "New rule" }).waitFor();
      await page.getByRole("button", { name: "Save" }).click();
      await page.locator("li[data-rule]").getByText("Light while somebody moves").waitFor();
      await page.getByText("Nothing yet. What the rules do appears here at once.").waitFor();
    },
  },
  {
    // A rule of one's own, with every kind of part; another page does not lose it.
    tab: "rules",
    query: "rules=none&own",
    steps: async (page) => {
      await page.locator('[data-action="new"]').click();
      const who = page.getByLabel("Who or what");
      await who.first().selectOption({ label: "living room" });
      await page.getByLabel("What", { exact: true }).first().selectOption({ label: "Humidity" });
      await page.getByLabel("How", { exact: true }).first().selectOption({ label: "falls below" });
      await page.getByLabel("Value").first().fill("30");
      await page.locator('[data-action="add-time"]').click();
      await page.getByRole("button", { name: "Sunday" }).click();
      await page.locator('[data-action="add-value"]').click();
      const steps = page.locator('[data-part="step"]');
      await page.getByText("What should happen?").waitFor();
      await page.getByText("The rule does nothing yet").waitFor();
      await page.locator('[data-action="add-wait"]').click();
      await page.locator('[data-action="add-notify"]').click();
      await page.locator('[data-action="add-notify"]').click();
      await steps.nth(2).locator('[data-action="leave-out"]').click();
      await steps.nth(1).locator('[data-action="earlier"]').click();
      await steps.first().getByLabel("What to say").fill("The air is dry");
      await page.getByText("More precisely").click();
      const stays = page.getByLabel("Only if it stays so for: How long");
      await stays.fill("10");
      await stays.fill("0");
      await stays.fill("10");
      // What a field cannot take it does not go on showing, so nothing unseen keeps the rule from being saved.
      const pause = page.getByLabel("Not more often than once in: How long");
      await pause.fill("-5");
      await pause.blur();
      if ((await pause.inputValue()) !== "0") throw new Error("the field still has -5");
      await page.locator('[data-tab="nodes"]').click();
      await open(page, "ab14");
      await page.locator('[data-action="new-rule"]').click();
      await page.getByText("Another rule is being written").waitFor();
      await page.locator('[data-action="no"]').click();
      await page.locator('[data-tab="rules"]').click();
      await page.getByRole("button", { name: "Save" }).click();
      const kept = page.locator("li[data-rule]");
      await kept.getByText("Humidity below 30 % for 10 min").waitFor();
      await kept.getByText("The air is dry").waitFor();
      await kept.getByText("Wait 1 min").waitFor();
    },
  },
  {
    // A button pressed twice, and everything that can be set.
    tab: "rules",
    query: "rules=none&parts",
    steps: async (page) => {
      await page.locator('[data-action="new"]').click();
      await page.getByLabel("Who or what").first().selectOption({ label: "kitchen" });
      await page.getByLabel("What", { exact: true }).first().selectOption({ label: "Button" });
      await page.getByLabel("Which", { exact: true }).selectOption({ label: "Button pressed" });
      await page.getByLabel("How many times").selectOption({ label: "2×" });
      await page.getByLabel("within: How long").waitFor();
      await page.locator('[data-action="add-set"]').click();
      const step = page.locator('[data-part="step"]');
      await step.getByLabel("Who or what").selectOption({ label: "garage" });
      await step.getByRole("radio", { name: "Toggle" }).click();
      const what = step.getByLabel("What", { exact: true });
      for (const label of ["Effect", "Colour", "Speed"]) await what.selectOption({ label });
      await step.getByLabel("How", { exact: true }).selectOption({ label: "by" });
      await page.getByRole("button", { name: "Save" }).click();
      await page.getByText("Button pressed 2× within 2 s").waitFor();
      await page.getByText("Speed up by 1 %").waitFor();
      await page.locator("li[data-rule]").getByRole("button").nth(0).click();
      await page.getByRole("heading", { name: "Edit the rule" }).waitFor();
      await page.locator('[data-action="delete"]').click();
      await page.locator('[data-action="yes"]').click();
      await page.getByText("Let your nodes work together").waitFor();
    },
  },
  {
    tab: "rules",
    query: "rules=none&nodes=0",
    ready: "Once a node is paired",
    steps: async (page) => {
      await page.locator('[data-action="new"]').click();
      await page.getByText("None of your nodes has something to set").waitFor();
      await page.locator('[data-action="cancel"]').click();
      await page.getByText("Once a node is paired").waitFor();
    },
  },
  {
    tab: "settings",
    query: "notices",
    ready: "Notifications",
    steps: async (page) => {
      await page.getByRole("switch", { name: "A node went silent" }).click();
      await page.locator('[data-action="try-notice"]').click();
      await page.getByText("This is how a notification looks.").waitFor();
      await page.locator(".notices").getByRole("button", { name: "Close" }).click();
    },
  },
];

const MANUAL: Case[] = [
  {
    // The pages from the keyboard, and help about the one that is open.
    query: "keys",
    steps: async (page) => {
      await page.keyboard.press("ControlOrMeta+Digit7");
      await page.getByRole("heading", { name: "Devices", level: 1 }).waitFor();
      await page.keyboard.press("F1");
      await page.getByRole("heading", { name: "When a board is not listed" }).waitFor();
      await page.keyboard.press("ControlOrMeta+,");
      await page.getByText("Who can connect to the broker").waitFor();
    },
  },
  {
    // From a page to its chapter, through the book, and back to a page.
    tab: "devices",
    query: "manual",
    steps: async (page) => {
      await page.locator('[data-action="help"]').click();
      await page.getByRole("heading", { name: "When a board is not listed" }).waitFor();
      await page.locator('[data-action="next"]').click();
      await page.getByText("Tab completes a command").or(page.getByText("completes a command")).first().waitFor();
      await page.getByLabel("Search").fill("zadig");
      await page.locator('[data-chapter="devices"] mark').waitFor();
      if (await page.locator('[data-chapter="rules"]').count()) throw new Error("a chapter without the word is listed");
      // Each word by itself, with any ending, and the chapters with the most of them.
      await page.getByLabel("Search").fill("battery silent");
      await page.locator('[data-chapter="trouble"] mark').first().waitFor();
      if (await page.locator('[data-chapter="start"]').count()) throw new Error("a chapter with fewer of the words is listed");
      await page.getByLabel("Search").fill("qqq");
      await page.getByText("Nothing found").waitFor();
      await page.getByLabel("Search").fill("");
      await page.locator('[data-chapter="rules"]').click();
      await page.locator("article").getByRole("button", { name: "Flows" }).first().click();
      await page.getByRole("heading", { name: "Flows", level: 2 }).waitFor();
      await page.locator('[data-action="open-page"]').click();
      await page.getByText("Automate with Node-RED").waitFor();
    },
  },
  {
    tab: "manual",
    query: "lang=cs&manual",
    ready: "Začněte tady",
    steps: async (page) => {
      for (const chapter of await page.locator("[data-chapter]").all()) await chapter.click();
      await page.getByRole("heading", { name: "Slovníček" }).waitFor();
    },
  },
  {
    // A silent node says what helps; a relay, when it was on.
    tab: "nodes",
    query: "nodes=6&silent",
    steps: async (page) => {
      await open(page, "ab14");
      await page.getByText("On and off").waitFor();
      await page.locator('[data-tab="nodes"]').click();
      await open(page, "ab15");
      await page.getByText("It missed four of its regular reports").waitFor();
      await page.locator('[data-action="silent-help"]').click();
      await page.getByRole("heading", { name: "When something does not work" }).waitFor();
    },
  },
  {
    // From a node to a rule about it.
    tab: "nodes",
    query: "node-rules",
    ready: "garage",
    steps: async (page) => {
      await open(page, "ab14");
      await page.locator('[data-action="new-rule"]').click();
      await page.getByRole("heading", { name: "New rule" }).waitFor();
      await page.locator('[data-action="cancel"]').click();
      await page.locator('[data-tab="nodes"]').click();
      await open(page, "ab13");
      await page.locator('[data-rule="r-00000001"]').click();
      await page.getByRole("heading", { name: "Edit the rule" }).waitFor();
    },
  },
];

export const CASES: Case[] = [
  ...MANUAL,
  ...RULES,
  ...DASHBOARD,
  ...GATEWAY,
  ...NODES,
  ...DEVICES,
  ...HISTORY,
  ...MESSAGES,
  ...CONSOLE,
  ...FLOWS,
  ...CONNECT,
  ...SETTINGS,
  ...SMALL,
  ...PARTS,
];
