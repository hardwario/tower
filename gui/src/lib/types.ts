// The back end's types as the IPC carries them: `tower_hub::state` and `tower_hub::settings`
// (serde, snake_case) and the MQTT API's payloads (`tower_mqtt::payload`, docs/cli/mqtt-api.md).
// Keep them in step with the Rust side; the front end reads nothing else.

export type DateFormat = "auto";
export type TimeFormat = "auto";
export type DecimalSeparator = "auto" | "point" | "comma";

/** A Radio Dongle on USB, one to choose as the gateway's. */
export interface SeenDongle {
  port: string;
  usb_serial: string;
}

/** The local gateway (`tower_hub::state::GatewayState`). */
export type GatewayState =
  | { state: "off" }
  | { state: "asking"; dongles: SeenDongle[] }
  | { state: "starting"; port: string; usb_serial: string }
  | { state: "running"; port: string; usb_serial: string; addr: string }
  | { state: "refused"; port: string | null; reason: string }
  | { state: "busy"; port: string | null; error: string }
  | { state: "lost"; error: string };

/** The service's MQTT link. */
export type LinkState =
  | { state: "disconnected" }
  | { state: "connecting"; target: string; error: string | null }
  | { state: "connected"; target: string }
  | { state: "failed"; target: string; error: string }
  | { state: "schema_mismatch"; theirs: number; ours: number };

/** The embedded broker. */
export type BrokerState =
  | { state: "off" }
  | { state: "listening"; addr: string; tls: boolean; login: boolean }
  | { state: "error"; message: string };

/** `gateway/status`. */
export interface GatewayStatus {
  /** `degraded`: the bridge runs without its dongle. */
  state: "online" | "degraded" | "offline";
  schema: number;
  addr: string;
  firmware: string;
  firmware_version: string;
  /** `null` until the bridge has seen the dongle start. */
  session_id: number | null;
  wire: string;
  serial_port: string;
}

/** `gateway/stats`. */
export interface GatewayStats {
  uptime: number;
  nodes: number;
  uplinks: number;
  queued: number;
  rssi?: number | null;
  channel?: number | null;
}

/** `gateway/pairing`. */
export interface PairingState {
  state: "idle" | "open";
  /** Seconds until the window closes. */
  remaining?: number;
  /** The node that joined. */
  joined?: string;
  /** A node that asked to join and is registered already: it has to be removed first. */
  refused?: string;
}

/** A property's retained value (`nodes/{addr}/state/{prop}` or `setting/{prop}`); `ts` in Unix seconds. */
export interface PropValue {
  value: unknown;
  ts: number;
}

/** A command on its way to a node (`nodes/{addr}/queue`): `ref` is its place in the gateway's queue, `null` while it waits in the bridge. */
export type Queued = { ref: number | null; state: "waiting" | "queued" | "delivered" } & (
  | { kind: "set"; prop: string; value: unknown }
  | { kind: "shell"; id: string; line: string }
  | { kind: "time" }
  | { kind: "describe" }
);

/** How a node uses the radio: a sleeping one takes a command after its next uplink, a listening one at once. */
export type NodeClass = "sleeping" | "listening";

/** Whether a node reports as it should, judged by the bridge: `late` after two heartbeats without a word, `lost` after four. */
export type Health = "good" | "late" | "lost" | "unknown";

/** One node: the registry row (`nodes/{addr}`) and what the service adds. */
export interface Node {
  addr: string;
  addr_num: number;
  /** `null`: nobody has named it yet. */
  name: string | null;
  /** `null` until the bridge has heard the node's `NodeInfo`. */
  kind: string | null;
  /** The fingerprint of its property table (`tables/{fingerprint}`), `null` until it is known. */
  table: string | null;
  class: NodeClass;
  /** Unix seconds; `null`: not since the gateway started. */
  last_seen: number | null;
  health: Health;
  rssi: number | null;
  uplinks: number;
  queued: number;
  /** Its key is being replaced. */
  renewing: boolean;
  queue: Queued[];
  /** The latest values of its states, controls and settings. */
  states: Record<string, PropValue>;
  /** The newest of `last_seen` and the `ts` of its states and events (Unix seconds). */
  heard_ts: number | null;
}

export interface StateSample {
  addr: number;
  prop: string;
  value: unknown;
  ts: number;
}

export interface EventSample {
  addr: number;
  prop: string;
  value: unknown;
  count: number;
  counter: number;
  ts: number;
}

export type ThemePref = "system" | "light" | "dark";
export type LanguagePref = "system" | "en" | "cs";

/** `settings.json` (`tower_hub::settings::Settings`); the front end edits it whole. */
export interface Settings {
  version: number;
  theme: ThemePref;
  language: LanguagePref;
  gateway: { mode: "local" | "remote"; dongle: string | null; reset_on_attach: boolean };
  broker: {
    bind: string;
    username: string;
    password: string;
    tls_identity: string;
    tls_identity_password: string;
    allow_plaintext: boolean;
  };
  remote: {
    host: string;
    port: number;
    tls: boolean;
    ca: string;
    client_identity: string;
    username: string;
    password: string;
  };
  prefix: string;
  api: { enabled: boolean; port: number; allow_control: boolean; token: string };
  retention_days: number;
  mqtt_log_size: number;
  notifications: { node_lost: boolean; gateway_lost: boolean; pairing: boolean };
  check_for_updates: boolean;
  autostart: boolean;
}

export interface AppInfo {
  version: string;
  data_dir: string;
  simulated: boolean;
  system_language: "en" | "cs";
}

export interface Snapshot {
  app: AppInfo;
  settings: Settings;
  first_run: boolean;
  gateway: GatewayState;
  link: LinkState;
  broker: BrokerState;
  status: GatewayStatus | null;
  stats: GatewayStats | null;
  pairing: PairingState | null;
  nodes: Node[];
}

/** What `pairing_open` ends with: the node that joined, or `null`. */
export interface PairingEnd {
  joined: string | null;
}

/** Which way an MQTT message goes, seen from the gateway (`tower_hub::Direction`). */
export type Direction = "to_gateway" | "from_gateway" | "other";

/** One message of the MQTT explorer's feed (`tower_hub::MqttMessage`). */
export interface MqttMessage {
  /** Counts up for the service's life; a gap means messages were missed. */
  seq: number;
  /** Unix milliseconds. */
  ts_ms: number;
  topic: string;
  /** Text with secret values blanked; `null` for a binary payload. */
  payload: string | null;
  size: number;
  truncated: boolean;
  retained: boolean;
  qos: number;
  direction: Direction;
  /** Published by this app. */
  ours: boolean;
}

/** A TOWER board on USB (`tower_hub::devices::Device`). */
export type BoardKind = "core_module" | "core_module_r1" | "radio_dongle";

export interface Device {
  port: string;
  board: BoardKind;
  usb_serial: string | null;
  /** The local gateway holds this port. */
  gateway: boolean;
}

/** What a free port runs, by its answer to `Describe`. */
export type Described =
  | {
      state: "tower";
      role: "node" | "gateway";
      firmware: string;
      version: string;
      addr: string;
      provisioned: boolean;
      paired_to: string | null;
    }
  | { state: "mismatch"; what: string }
  | { state: "silent" }
  | { state: "refused"; reason: string };

/** One image of the matched firmware set. */
export interface FirmwareImage {
  name: string;
  size: number;
  modified_ms: number | null;
  board: BoardKind;
}

export interface FirmwareSet {
  dir: string;
  images: FirmwareImage[];
}

/** A step of a flash (`flash-progress`). */
export type FlashStep =
  | { phase: "connecting"; attempt: number; of: number }
  | { phase: "identified"; chip: number }
  | { phase: "erase" | "write" | "verify"; done: number; total: number }
  | { phase: "starting" };

export type FlashProgress = FlashStep & { port: string };
