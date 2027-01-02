// The flow a new user finds: it works at once, with no broker to set up, and shows the events of the nodes in
// the editor's Debug panel and a temperature on the dashboard. It is written once, when the folder has no flows yet; from then on it is the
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

/** The dashboard of the flows: its one base, its look and a first page. They are there from the start so that a
 * flow from a web page (the lessons) can name them without holding them: the editor stops and asks when a pasted
 * flow holds a block it has already, and a second base would be a second dashboard. The examples hold the same
 * three, and what comes from *Examples* is not asked about. */
const dashboard = (page: string): Node[] => [
  {
    id: "tower-dashboard",
    type: "ui-base",
    name: "Dashboard",
    path: "/dashboard",
    appIcon: "",
    includeClientData: true,
    acceptsClientConfig: ["ui-notification", "ui-control"],
    showPathInSidebar: false,
    headerContent: "page",
    navigationStyle: "default",
    titleBarStyle: "default",
    showReconnectNotification: true,
    notificationDisplayTime: 1,
    showDisconnectNotification: true,
    allowInstall: false,
    allowDebugView: true,
  },
  {
    id: "tower-theme",
    type: "ui-theme",
    name: "TOWER",
    colors: { surface: "#fcfcfd", primary: "#0d74ce", bgPage: "#f9f9fb", groupBg: "#ffffff", groupOutline: "#d9d9e0" },
    sizes: { density: "default", pagePadding: "12px", groupGap: "12px", groupBorderRadius: "4px", widgetGap: "12px" },
  },
  {
    id: "tower-page",
    type: "ui-page",
    name: page,
    ui: "tower-dashboard",
    path: "/nodes",
    icon: "home",
    layout: "grid",
    theme: "tower-theme",
    breakpoints: [
      { name: "Default", px: "0", cols: "3" },
      { name: "Tablet", px: "576", cols: "6" },
      { name: "Small Desktop", px: "768", cols: "9" },
      { name: "Desktop", px: "1024", cols: "12" },
    ],
    order: 1,
    className: "",
    visible: "true",
    disabled: "false",
  },
];

/** In a block's name, `\\n` starts a new line: the editor is often no wider than the app's window leaves it. */
const WORDS = {
  en: {
    tab: "First steps",
    page: "My nodes",
    events: "Press a button on a node: its event shows\\n in the Debug panel on the right (the beetle).",
    values: "What the nodes measure: the last temperature is on\\n the Dashboard. Click the green square of \"show it\"\\n to see them all in the Debug panel as well.",
    more: "More flows to start from: the menu on the\\n top right, Import, Examples, tower-playground.",
    event: "every event",
    value: "every temperature",
    show: "show it",
    showValue: "show it",
    last: "on the Dashboard",
    lastLabel: "Last temperature (°C)",
  },
  cs: {
    tab: "První kroky",
    page: "Moje uzly",
    events: "Stiskněte tlačítko na uzlu: jeho událost\\n se ukáže v panelu Debug vpravo (ikona brouka).",
    values: "Co uzly měří: poslední teplota je na Dashboardu.\\n Klikněte na zelený čtvereček bloku „ukázat“\\n a uvidíte je všechny i v panelu Debug.",
    more: "Další flow pro začátek: menu vpravo nahoře,\\n Import, Examples, tower-playground.",
    event: "všechny události",
    value: "všechny teploty",
    show: "ukázat",
    showValue: "ukázat",
    last: "na Dashboard",
    lastLabel: "Poslední teplota (°C)",
  },
  sk: {
    tab: "Prvé kroky",
    page: "Moje uzly",
    events: "Stlačte tlačidlo na uzle: jeho udalosť\\n sa ukáže v paneli Debug vpravo (ikona chrobáka).",
    values: "Čo uzly merajú: posledná teplota je na Dashboarde.\\n Kliknite na zelený štvorček bloku „zobraziť“\\n a uvidíte ich všetky aj v paneli Debug.",
    more: "Ďalšie flow na začiatok: ponuka vpravo hore,\\n Import, Examples, tower-playground.",
    event: "všetky udalosti",
    value: "všetky teploty",
    show: "zobraziť",
    showValue: "zobraziť",
    last: "na Dashboard",
    lastLabel: "Posledná teplota (°C)",
  },
  de: {
    tab: "Erste Schritte",
    page: "Meine Knoten",
    events: "Drücken Sie eine Taste an einem Knoten: Das Ereignis\\n erscheint rechts im Debug-Panel (der Käfer).",
    values: "Was die Knoten messen: Die letzte Temperatur ist auf\\n dem Dashboard. Klicken Sie auf das grüne Quadrat von\\n „anzeigen“, um alle auch im Debug-Panel zu sehen.",
    more: "Weitere Flows für den Anfang: im Menü rechts\\n oben, Import, Beispiele, tower-playground.",
    event: "alle Ereignisse",
    value: "alle Temperaturen",
    show: "anzeigen",
    showValue: "anzeigen",
    last: "auf dem Dashboard",
    lastLabel: "Letzte Temperatur (°C)",
  },
  pl: {
    tab: "Pierwsze kroki",
    page: "Moje węzły",
    events: "Naciśnij przycisk na węźle: jego zdarzenie\\n pojawi się w panelu Debug po prawej (ikona żuka).",
    values: "Co mierzą węzły: ostatnia temperatura jest na\\n Dashboardzie. Kliknij zielony kwadrat bloku „pokaż”,\\n aby zobaczyć wszystkie także w panelu Debug.",
    more: "Więcej przepływów na początek: menu w prawym\\n górnym rogu, Import, Examples, tower-playground.",
    event: "każde zdarzenie",
    value: "każda temperatura",
    show: "pokaż",
    showValue: "pokaż",
    last: "na Dashboardzie",
    lastLabel: "Ostatnia temperatura (°C)",
  },
};

/** The starter flow in `language`, for the topics under `prefix` (empty, or with its slash). */
export function starter(language: Config["language"], prefix: string): Node[] {
  const words = WORDS[language];
  const z = "tower-first-steps";
  const comment = (id: string, y: number, name: string): Node => ({
    id, type: "comment", z, name, info: "", x: 200, y, wires: [],
  });
  const listen = (id: string, y: number, name: string, topic: string, to: string[]): Node => ({
    id, type: "mqtt in", z, name, topic: `${prefix}${topic}`, qos: "1", datatype: "auto-detect",
    broker: "tower-broker", nl: false, rap: true, rh: 0, inputs: 0, x: 130, y, wires: [to],
  });
  const debug = (id: string, y: number, name: string, active: boolean): Node => ({
    id, type: "debug", z, name, active, tosidebar: true, console: false, tostatus: true, complete: "payload",
    targetType: "msg", statusVal: "payload.value", statusType: "msg", x: 310, y, wires: [],
  });
  return [
    { id: z, type: "tab", label: words.tab, disabled: false, info: "", env: [] },
    ...BROKER,
    ...dashboard(words.page),
    comment("tower-about-events", 60, words.events),
    listen("tower-events", 140, words.event, "nodes/+/event/+", ["tower-show-event"]),
    debug("tower-show-event", 140, words.show, true),
    comment("tower-about-values", 240, words.values),
    listen("tower-values", 340, words.value, "nodes/+/state/temperature/+", ["tower-show-value", "tower-last-value"]),
    debug("tower-show-value", 340, words.showValue, false),
    {
      id: "tower-first-group", type: "ui-group", name: words.tab, page: "tower-page", width: "6", height: "1",
      order: 1, showTitle: true, className: "", visible: "true", disabled: "false", groupType: "default",
    },
    {
      id: "tower-last-value", type: "ui-text", z, group: "tower-first-group", order: 1, width: "6", height: "1",
      name: words.last, label: words.lastLabel, value: "payload.value", valueType: "msg",
      format: "{{msg.payload}}", layout: "row-spread",
      style: false, font: "", fontSize: 16, color: "#717171", wrapText: false, className: "", x: 340, y: 400,
      wires: [],
    },
    comment("tower-about-more", 500, words.more),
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
