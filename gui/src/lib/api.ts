// The back end's commands and events (docs/gui/design.md, *The IPC contract*), typed; the Rust
// side is `src-tauri/src/commands.rs` and `observer.rs`.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  BrokerState,
  Completions,
  Console,
  Download,
  EventSample,
  GatewayState,
  GatewayStats,
  GatewayStatus,
  LinkState,
  Described,
  Device,
  FirmwareSet,
  FlashProgress,
  FlowsLine,
  FlowsState,
  MqttMessage,
  Node,
  PairingEnd,
  PairingState,
  Settings,
  Snapshot,
  StateSample,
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
  rebootGateway: () => invoke<void>("reboot_gateway"),
  gatewayLog: (limit = 200) => invoke<string[]>("get_gateway_log", { limit }),
  saveSettings: (settings: Settings) => invoke<Settings>("save_settings", { settings }),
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
  flashFirmware: (port: string, image: string) => invoke<void>("flash_firmware", { port, image }),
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
};

export interface Events {
  "gateway-state": GatewayState;
  "link-state": LinkState;
  "broker-state": BrokerState;
  "gateway-status": { status: GatewayStatus | null; stats: GatewayStats | null };
  nodes: Node[];
  "node-state": StateSample;
  "node-event": EventSample;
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
  /** A file that a page in a frame had saved (the editor's Export). */
  download: Download;
}

export function on<K extends keyof Events>(event: K, handler: (payload: Events[K]) => void): Promise<UnlistenFn> {
  return listen<Events[K]>(event, (e) => handler(e.payload));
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
