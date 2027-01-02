// The back end's commands and events (docs/gui/design.md, *The IPC contract*), typed; the Rust
// side is `src-tauri/src/commands.rs` and `observer.rs`.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  Activity,
  ApiState,
  Band,
  BrokerState,
  Card,
  Completions,
  Console,
  Download,
  EventRecord,
  Exported,
  EventSample,
  EventsQuery,
  GatewayState,
  GatewayStats,
  GatewayStatus,
  LinkState,
  Described,
  Device,
  FirmwareImage,
  FirmwareSet,
  FlashProgress,
  FlowsLine,
  FlowsState,
  HistoryInfo,
  MqttMessage,
  Network,
  Node,
  PairingEnd,
  PairingState,
  PropTable,
  Rule,
  RuleLine,
  Series,
  SetOutcome,
  SetRejected,
  Settings,
  ShellRecord,
  Snapshot,
  StateSample,
  Values,
} from "./types";

export const api = {
  snapshot: () => invoke<Snapshot>("get_snapshot"),
  /** Open the pairing window; resolves when it does (a join, the end, a cancel). */
  startPairing: (windowS: number) => invoke<PairingEnd>("start_pairing", { window_s: windowS }),
  cancelPairing: () => invoke<void>("cancel_pairing"),
  renameNode: (addr: string, name: string) => invoke<void>("rename_node", { addr, name }),
  removeNode: (addr: string) => invoke<void>("remove_node", { addr }),
  /** Resolves when the gateway has the request; the node's `renewing` turns false at the end. */
  renewNodeKey: (addr: string) => invoke<void>("renew_node_key", { addr }),
  /** Take a command for a node out of the queue (`ref`: its `Queued.ref`), or all of them. */
  dropQueued: (addr: string, ref: number | null) => invoke<void>("drop_queued", { addr, ref }),
  /** Resolves when the node has confirmed it, or soon if it sleeps (`lib/pending.svelte.ts` follows it). */
  setProperty: (addr: number, prop: string, value: unknown) =>
    invoke<SetOutcome>("set_property", { addr, prop, value }),
  /** Send a line to a node's shell; `node-shell` says when its answer is in `nodeShellLog`. */
  nodeShell: (addr: number, line: string) => invoke<{ id: string }>("node_shell", { addr, line }),
  nodeShellLog: (addr: number, limit = 50) => invoke<ShellRecord[]>("get_node_shell", { addr, limit }),
  /** The values between two times (Unix seconds), in about `points` points a series. */
  history: (series: Series[], from_ts: number, to_ts: number, points: number) =>
    invoke<Values[]>("get_history", { query: { series, from_ts, to_ts, points } }),
  /** How many events there were in each of about `points` stretches of a time. */
  activity: (series: Series[], from_ts: number, to_ts: number, points: number) =>
    invoke<Activity[]>("get_activity", { query: { series, from_ts, to_ts, points } }),
  events: (query: EventsQuery) => invoke<EventRecord[]>("get_events", { query }),
  /** This computer's address on its network; `null` without one. */
  networkAddress: () => invoke<string | null>("network_address"),
  historyInfo: () => invoke<HistoryInfo>("get_history_info"),
  /** Delete the history of a node, or all of it. */
  forgetHistory: (addr: number | null) => invoke<void>("forget_history", { addr }),
  /** Write the history to a file in the Downloads folder. */
  exportHistory: (from_ts: number, to_ts: number, series: Series[] | null) =>
    invoke<Exported>("export_history", { from_ts, to_ts, series }),
  /** Write messages to a file there, each a line of JSON. */
  exportMessages: (lines: string[]) => invoke<Exported>("export_messages", { lines }),
  /** What the app contains by others, with the licences. */
  notices: () => invoke<string>("get_notices"),
  openFolder: (folder: "downloads" | "data") => invoke<void>("open_folder", { folder }),
  rebootGateway: () => invoke<void>("reboot_gateway"),
  gatewayNetwork: () => invoke<Network>("get_gateway_network"),
  /** Resolves once the gateway restarted on the other band. */
  setGatewayBand: (band: Band) => invoke<Network>("set_gateway_band", { band }),
  gatewayLog: (limit = 200) => invoke<string[]>("get_gateway_log", { limit }),
  saveSettings: (settings: Settings) => invoke<Settings>("save_settings", { settings }),
  /** The token of the MCP endpoint, for copying it into another program. */
  apiToken: () => invoke<string>("get_api_token"),
  /** The MQTT explorer's feed after sequence number `after` (all without it). */
  mqttLog: (after?: number) => invoke<MqttMessage[]>("get_mqtt_log", { after: after ?? null }),
  mqttPublish: (topic: string, payload: string, qos: number, retain: boolean) =>
    invoke<void>("mqtt_publish", { topic, payload, qos, retain }),
  clearMqttLog: () => invoke<void>("clear_mqtt_log"),
  listDevices: () => invoke<Device[]>("list_devices"),
  describeDevice: (port: string) => invoke<Described>("describe_device", { port }),
  /** Run the gateway on this Radio Dongle from now on; rejects with the reason it cannot. */
  chooseDongle: (usbSerial: string) => invoke<void>("choose_dongle", { usb_serial: usbSerial }),
  resetDevice: (port: string) => invoke<void>("reset_device", { port }),
  listFirmware: () => invoke<FirmwareSet>("list_firmware"),
  /** Resolves with the port the board runs on: another one for a Core Module r1 flashed in its bootloader. */
  flashFirmware: (port: string, image: FirmwareImage) =>
    invoke<string>("flash_firmware", { port, image: image.name, data: image.data }),
  pairByCable: (port: string, name: string) => invoke<string>("pair_by_cable", { port, name }),
  console: () => invoke<Console>("get_console", { after: null }),
  /** Open the console on this board, in place of the one that is open. */
  openConsole: (port: string) => invoke<void>("open_console", { port }),
  closeConsole: () => invoke<void>("close_console"),
  /** Resolves once the line was sent; the answer comes as the console's lines. */
  consoleRun: (line: string) => invoke<void>("console_run", { line }),
  /** What may follow between the two (the cursor); `null` when the board does not say. */
  consoleComplete: (before: string, after: string) =>
    invoke<Completions | null>("console_complete", { before, after }),
  consoleRestart: () => invoke<void>("console_restart"),
  clearConsole: () => invoke<void>("clear_console"),
  /** A new rule without an `id`, or the next version of one; resolves with the rule as it is kept. */
  saveRule: (rule: Rule) => invoke<Rule>("save_rule", { rule }),
  saveCards: (cards: Card[]) => invoke<void>("save_cards", { cards }),
  deleteRule: (id: string) => invoke<void>("delete_rule", { id }),
  /** Do what the rule does, whatever its conditions say. */
  runRule: (id: string) => invoke<void>("run_rule", { id }),
  ruleLog: () => invoke<RuleLine[]>("get_rule_log", { after: null }),
  /** Whether the system opens the app at login. */
  openAtLogin: () => invoke<boolean>("get_open_at_login"),
  setOpenAtLogin: (on: boolean) => invoke<void>("set_open_at_login", { on }),
  /** A notification of the system. */
  notify: (title: string, body: string) => invoke<void>("notify", { title, body }),
  flowsLog: () => invoke<FlowsLine[]>("get_flows_log", { after: null }),
  /** The address of Node-RED's editor for the page's frame, with the token that opens it. */
  flowsAddress: () => invoke<string>("flows_address"),
  /** Open it in the browser. */
  openFlows: (page: "editor" | "dashboard") => invoke<void>("open_flows", { page }),
  restartFlows: () => invoke<void>("restart_flows"),
  /** Whether the editor has changes that were not deployed: closing the window asks then. */
  flowsUnsaved: (unsaved: boolean) => invoke<void>("flows_unsaved", { unsaved }),
  /** Close the window, although it has. */
  closeWindow: () => invoke<void>("close_window"),
  /** The app ends and starts again: with the simulated nodes of the demo, or without them. */
  simulate: (on: boolean) => invoke<void>("simulate", { on }),
};

export interface Events {
  "gateway-state": GatewayState;
  "link-state": LinkState;
  "broker-state": BrokerState;
  "api-state": ApiState;
  "gateway-status": { status: GatewayStatus | null; stats: GatewayStats | null };
  nodes: Node[];
  "node-state": StateSample;
  "node-event": EventSample;
  /** What the history keeps of the radio (`lib/radio.ts`). */
  radio: StateSample;
  /** What nodes with this table report and take: one that no standard app has. */
  "node-table": { fingerprint: string; table: PropTable };
  "set-rejected": SetRejected;
  /** A piece of the answer to a line of a node's shell, the last one when `done`. */
  "node-shell": { addr: number; id: string; done: boolean };
  pairing: PairingState;
  "gateway-log": string;
  "settings-changed": Settings;
  /** New messages of the MQTT explorer's feed, in batches. */
  "mqtt-messages": MqttMessage[];
  "flash-progress": FlashProgress;
  /** The user closed the window, and it did not close: a board is being flashed (it closes after that), or
   * the editor of the Flows page has changes that would be lost. */
  closing: "flashing" | "flows_unsaved";
  /** The console's state and its new lines, in batches. */
  console: Console;
  "flows-state": FlowsState;
  /** New lines of Node-RED's log, in batches. */
  "flows-log": FlowsLine[];
  /** All the rules, when one of them changed. */
  rules: Rule[];
  /** New lines of the rules' log, in batches. */
  "rule-log": RuleLine[];
  /** A file that a page in a frame had saved (the editor's Export). */
  download: Download;
}

export function on<K extends keyof Events>(event: K, handler: (payload: Events[K]) => void): Promise<UnlistenFn> {
  return listen<Events[K]>(event, (e) => handler(e.payload));
}

/**
 * The same until `stop`, for an effect: what is asked for once it is `ready` and what comes leave nothing out
 * between them.
 */
export function follow<K extends keyof Events>(
  event: K,
  handler: (payload: Events[K]) => void,
): { ready: Promise<unknown>; stop: () => void } {
  const ready = on(event, handler);
  return { ready, stop: () => void ready.then((unlisten) => unlisten()) };
}

/** The machine-readable code of a command's error (`link_down`, `failed`, ...). */
export function errorCode(e: unknown): string | undefined {
  if (e && typeof e === "object" && "code" in e) return String((e as { code: unknown }).code);
  return undefined;
}

/** The gateway's own code when it refused (`code` is `refused` then). */
export function refusalCode(e: unknown): string | undefined {
  if (e && typeof e === "object" && "refusal" in e) return String((e as { refusal: unknown }).refusal);
  return undefined;
}

/** The message of a command's error. */
export function errorMessage(e: unknown): string {
  if (e && typeof e === "object" && "message" in e) return String((e as { message: unknown }).message);
  return String(e);
}
