// The flow a new user finds: it works at once, with no broker to set up, and shows the events of the nodes in
// the editor's Debug panel. It is written once, when the folder has no flows yet; from then on it is the
// user's, and nothing here touches their flows again.

import { existsSync, writeFileSync } from "node:fs";
import path from "node:path";
import type { Config } from "./protocol.ts";
import { USER } from "./settings.ts";

type Node = Record<string, unknown> & { id: string; type: string };

/** The broker every flow of ours uses, and its TLS settings. The values are names of what `main.ts` puts into
 * the environment, so the flows follow the app's settings. The examples hold the same two nodes, so
 * importing one adds no second broker. */
export const BROKER: Node[] = [
  {
    id: "tower-broker",
    type: "mqtt-broker",
    name: "TOWER Playground",
    broker: "${TOWER_MQTT_URL}",
    port: "",
    clientid: "",
    autoConnect: true,
    usetls: true,
    tls: "tower-tls",
    protocolVersion: "4",
    keepalive: "60",
    cleansession: true,
    autoUnsubscribe: true,
  },
  // Counts only when the address is one with TLS (`mqtts://`): then the server's certificate is checked.
  { id: "tower-tls", type: "tls-config", name: "TOWER Playground", verifyservercert: true },
];

/** The login of `BROKER`, as `flows_cred.json` keeps it. */
export const BROKER_LOGIN = {
  "tower-broker": { user: "${TOWER_MQTT_USERNAME}", password: "${TOWER_MQTT_PASSWORD}" },
};

/** In a block's name, `\\n` starts a new line: the editor is often no wider than the app's window leaves it. */
const WORDS = {
  en: {
    tab: "First steps",
    events: "Press a button on a node: its event shows\\n in the Debug panel on the right (the beetle).",
    values: "What the nodes measure. Click the green square\\n of the last block to see it there as well.",
    more: "More flows to start from: the menu on the\\n top right, Import, Examples, tower-playground.",
    event: "every event",
    value: "every temperature",
    show: "show it",
    showValue: "show it",
  },
  cs: {
    tab: "První kroky",
    events: "Stiskněte tlačítko na uzlu: jeho událost\\n se ukáže v panelu Debug vpravo (ikona brouka).",
    values: "Co uzly měří. Klikněte na zelený čtvereček\\n posledního bloku a uvidíte to tam také.",
    more: "Další flow pro začátek: menu vpravo nahoře,\\n Import, Examples, tower-playground.",
    event: "všechny události",
    value: "všechny teploty",
    show: "ukázat",
    showValue: "ukázat",
  },
};

/** The starter flow in `language`, for the topics under `prefix` (empty, or with its slash). */
export function starter(language: Config["language"], prefix: string): Node[] {
  const words = WORDS[language];
  const z = "tower-first-steps";
  const comment = (id: string, y: number, name: string): Node => ({
    id, type: "comment", z, name, info: "", x: 200, y, wires: [],
  });
  const listen = (id: string, y: number, name: string, topic: string, to: string): Node => ({
    id, type: "mqtt in", z, name, topic: `${prefix}${topic}`, qos: "1", datatype: "auto-detect",
    broker: "tower-broker", nl: false, rap: true, rh: 0, inputs: 0, x: 130, y, wires: [[to]],
  });
  const debug = (id: string, y: number, name: string, active: boolean): Node => ({
    id, type: "debug", z, name, active, tosidebar: true, console: false, tostatus: true, complete: "payload",
    targetType: "msg", statusVal: "payload.value", statusType: "msg", x: 310, y, wires: [],
  });
  return [
    { id: z, type: "tab", label: words.tab, disabled: false, info: "", env: [] },
    ...BROKER,
    comment("tower-about-events", 60, words.events),
    listen("tower-events", 140, words.event, "nodes/+/event/+", "tower-show-event"),
    debug("tower-show-event", 140, words.show, true),
    comment("tower-about-values", 240, words.values),
    listen("tower-values", 320, words.value, "nodes/+/state/temperature/+", "tower-show-value"),
    debug("tower-show-value", 320, words.showValue, false),
    comment("tower-about-more", 420, words.more),
  ];
}

/** How the editor looks the first time: its panels leave half of the app's window to the flow. Shown are the
 * blocks on the left and Debug on the right; the other panels open with the buttons below. */
const LAYOUT = {
  view: { "view-show-tips": false },
  sidebar: {
    state: {
      v: 4, // of Node-RED's format: with another one it starts with its own layout
      tabs: [],
      primary: {
        width: 230,
        top: { tabs: ["info", "help", "config", "context"], active: "info", hidden: true },
        bottom: { tabs: ["debug"], active: "debug", hidden: false },
      },
      secondary: {
        width: 180,
        top: { tabs: ["explorer"], active: "explorer", hidden: true },
        bottom: { tabs: ["palette"], active: "palette", hidden: false },
      },
    },
  },
};

/** Write the starter flow into the user's folder, if there are no flows. */
export function plantStarter({ dir, language, mqtt }: Config): void {
  const flows = path.join(dir, "flows.json");
  if (existsSync(flows)) return;
  const logins = path.join(dir, "flows_cred.json");
  writeFileSync(logins, JSON.stringify(BROKER_LOGIN, null, 4), { mode: 0o600 });
  const users = path.join(dir, ".config.users.json");
  if (!existsSync(users)) writeFileSync(users, JSON.stringify({ [USER]: { editor: LAYOUT } }, null, 4), { mode: 0o600 });
  writeFileSync(flows, JSON.stringify(starter(language, mqtt.prefix), null, 4), { mode: 0o600 });
}
