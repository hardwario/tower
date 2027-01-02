// Takes the manual's pictures (docs/gui/manual/img/) of the app in the browser preview: each page in every
// language and in both themes. By hand, after a page has changed its looks; the preview's clock stands still,
// so a page that did not change gives the same picture.
//
//   just pictures [name...]

import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import type { Page } from "playwright-core";
import type { Lang } from "../src/lib/i18n/index.svelte.ts";
import { answerForGithub, openPreview, ROOT } from "./preview-browser.ts";

const OUT = join(ROOT, "../docs/gui/manual/img");

interface Picture {
  name: string;
  query?: string;
  tab: string;
  /** The size of the window, whose menu is not in the picture. */
  height: number;
  width?: number;
  /** Only this of the page. */
  of?: string;
  /** What to do before it is taken. */
  steps?: (page: Page) => Promise<unknown>;
}

/** Boards of the preview: one without firmware, and a push button. */
const BARE = "/dev/cu.usbserial-14130";
const BUTTON = "/dev/cu.usbserial-14140";

const PICTURES: Picture[] = [
  { name: "devices", tab: "devices", height: 636 },
  {
    name: "firmware",
    tab: "devices",
    height: 1300,
    of: `[data-port="${BARE}"]`,
    steps: async (page) => {
      await page.locator(`[data-port="${BARE}"] [data-action="flash"]`).click();
      await page.locator("input[type=radio]").first().check({ force: true });
    },
  },
  { name: "dashboard", tab: "dashboard", height: 720, width: 1160 },
  { name: "nodes", tab: "nodes", height: 560 },
  { name: "pairing", query: "pairing=open", tab: "nodes", height: 490 },
  { name: "node", tab: "nodes", height: 640, steps: (page) => page.locator('li[data-addr$="ab11"] .open').click() },
  { name: "rules", tab: "rules", height: 540 },
  { name: "history", tab: "history", height: 560 },
  { name: "messages", tab: "messages", height: 440 },
  {
    name: "console",
    tab: "console",
    height: 620,
    steps: async (page) => {
      await page.locator(`[data-open="${BUTTON}"]`).click();
      await page.locator('[data-link="cable"]').waitFor();
      await page.locator("input[name=command]").fill("info");
      await page.keyboard.press("Enter");
    },
  },
];

/** What somebody would call the preview's nodes and rules in their own language. */
const NAMES: Record<Exclude<Lang, "en">, Record<string, string>> = {
  cs: {
    kitchen: "kuchyň",
    "living room": "obývák",
    bedroom: "ložnice",
    hallway: "chodba",
    garage: "garáž",
    "Light in the evening": "Světlo na večer",
    "Time to air the room": "Čas vyvětrat",
    "Open a window: the air in here is stale.": "Otevřete okno, vzduch je tu vydýchaný.",
    "Cooler at night": "V noci chladněji",
    "The old fan": "Starý ventilátor",
  },
  sk: {
    kitchen: "kuchyňa",
    "living room": "obývačka",
    bedroom: "spálňa",
    hallway: "chodba",
    garage: "garáž",
    "Light in the evening": "Svetlo na večer",
    "Time to air the room": "Čas vyvetrať",
    "Open a window: the air in here is stale.": "Otvorte okno, vzduch je tu vydýchaný.",
    "Cooler at night": "V noci chladnejšie",
    "The old fan": "Starý ventilátor",
  },
  de: {
    kitchen: "Küche",
    "living room": "Wohnzimmer",
    bedroom: "Schlafzimmer",
    hallway: "Flur",
    garage: "Garage",
    "Light in the evening": "Licht am Abend",
    "Time to air the room": "Zeit zum Lüften",
    "Open a window: the air in here is stale.": "Öffnen Sie ein Fenster, die Luft hier ist verbraucht.",
    "Cooler at night": "Nachts kühler",
    "The old fan": "Der alte Ventilator",
  },
  pl: {
    kitchen: "kuchnia",
    "living room": "salon",
    bedroom: "sypialnia",
    hallway: "korytarz",
    garage: "garaż",
    "Light in the evening": "Światło na wieczór",
    "Time to air the room": "Czas przewietrzyć",
    "Open a window: the air in here is stale.": "Otwórz okno, powietrze jest tu nieświeże.",
    "Cooler at night": "Nocą chłodniej",
    "The old fan": "Stary wentylator",
  },
};

const asked = process.argv.slice(2);
const unknown = asked.filter((name) => !PICTURES.some((p) => p.name === name));
if (unknown.length) throw new Error(`no picture is called ${unknown.join(", ")}`);

// Drawn by the processor, a page gives the same pixels every time.
const preview = await openPreview(1432, ["--disable-gpu", "--disable-partial-raster", "--disable-skia-runtime-opts"]);
mkdirSync(OUT, { recursive: true });

async function take({ name, query = "", tab, height, width = 940, of = "main", steps }: Picture, lang: Lang, theme: "light" | "dark") {
  const page = await preview.browser.newPage({
    viewport: { width, height },
    deviceScaleFactor: 2,
    locale: lang,
    timezoneId: "Europe/Prague",
    reducedMotion: "reduce",
  });
  await page.clock.setFixedTime("2027-01-07T20:40:00+01:00");
  await answerForGithub(page);
  if (lang !== "en") {
    await page.route(/\/src\/preview(-data)?\.ts/, async (route) => {
      const response = await route.fetch();
      let body = await response.text();
      for (const [en, own] of Object.entries(NAMES[lang])) body = body.replaceAll(`"${en}"`, `"${own}"`);
      await route.fulfill({ response, body });
    });
  }
  await page.goto(preview.at(`lang=${lang}&theme=${theme}&nodes=5&${query}`));
  await page.locator(`[data-tab="${tab}"]`).click();
  await page.locator("main h1").first().waitFor();
  await steps?.(page);
  await page.addStyleTag({ content: "*, *::before, *::after { animation: none !important; }" });
  await page.evaluate(() => document.fonts.ready);
  await page.waitForTimeout(1500);
  const box = await page.locator(of).boundingBox();
  if (!box) throw new Error(`${name}: ${of} is not there`);
  // Playwright writes no WebP, Chrome does.
  const chrome = await page.context().newCDPSession(page);
  const { data } = await chrome.send("Page.captureScreenshot", {
    format: "webp",
    quality: 60,
    clip: { ...box, scale: 2 },
  });
  writeFileSync(join(OUT, `${name}.${lang}${theme === "dark" ? ".dark" : ""}.webp`), Buffer.from(data, "base64"));
  await page.close();
}

for (const picture of PICTURES.filter((p) => !asked.length || asked.includes(p.name))) {
  await Promise.all((["en", "cs", "sk", "de", "pl"] as const).flatMap((lang) => [take(picture, lang, "light"), take(picture, lang, "dark")]));
  console.log(`took  ${picture.name}`);
}
await preview.close();
