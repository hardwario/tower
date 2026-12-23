// The back end's commands and events (docs/gui/design.md, *The IPC contract*), typed; the Rust
// side is `src-tauri/src/commands.rs` and `observer.rs`.

import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type {
  BrokerState,
  EventSample,
  GatewayState,
  GatewayStats,
  GatewayStatus,
  LinkState,
  Described,
  Device,
  FirmwareSet,
  FlashProgress,
  MqttMessage,
  Node,
  PairingResult,
  PairingState,
  Saved,
  Settings,
  Snapshot,
  StateSample,
} from "./types";

export const api = {
  snapshot: () => invoke<Snapshot>("get_snapshot"),
  /** Open the pairing window; resolves when it does (a join, the end, a cancel). */
  startPairing: (windowS: number) => invoke<PairingResult>("start_pairing", { window_s: windowS }),
  cancelPairing: () => invoke<void>("cancel_pairing"),
  renameNode: (addr: string, name: string) => invoke<void>("rename_node", { addr, name }),
  removeNode: (addr: string) => invoke<void>("remove_node", { addr }),
  rebootGateway: () => invoke<void>("reboot_gateway"),
  gatewayLog: (limit = 200) => invoke<string[]>("get_gateway_log", { limit }),
  /** Save `settings`, made from `base` (refused with `settings_changed` once the stored ones differ). */
  saveSettings: (settings: Settings, base: Settings) => invoke<Saved>("save_settings", { settings, base }),
  /** Start the app again (the service stops as at a quit first). */
  restartApp: () => invoke<void>("restart_app"),
  /** The MQTT explorer's feed after sequence number `after` (all without it). */
  mqttLog: (after?: number) => invoke<MqttMessage[]>("get_mqtt_log", { after: after ?? null }),
  mqttPublish: (topic: string, payload: string, qos: number, retain: boolean) =>
    invoke<void>("mqtt_publish", { topic, payload, qos, retain }),
  clearMqttLog: () => invoke<void>("clear_mqtt_log"),
  listDevices: () => invoke<Device[]>("list_devices"),
  describeDevice: (port: string) => invoke<Described>("describe_device", { port }),
  resetDevice: (port: string) => invoke<void>("reset_device", { port }),
  listFirmware: () => invoke<FirmwareSet>("list_firmware"),
  flashFirmware: (port: string, image: string) => invoke<void>("flash_firmware", { port, image }),
  pairByCable: (port: string, name: string) => invoke<string>("pair_by_cable", { port, name }),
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
  /** Whether saved settings wait for the app's next start changed. */
  "restart-pending": boolean;
  /** New messages of the MQTT explorer's feed, in batches. */
  "mqtt-messages": MqttMessage[];
  "flash-progress": FlashProgress;
}

export function on<K extends keyof Events>(event: K, handler: (payload: Events[K]) => void): Promise<UnlistenFn> {
  return listen<Events[K]>(event, (e) => handler(e.payload));
}

/** The machine-readable code of a command's error (`link_down`, `failed`, ...). */
export function errorCode(e: unknown): string | undefined {
  if (e && typeof e === "object" && "code" in e) return String((e as { code: unknown }).code);
  return undefined;
}

/** The message of a command's error. */
export function errorMessage(e: unknown): string {
  if (e && typeof e === "object" && "message" in e) return String((e as { message: unknown }).message);
  return String(e);
}
