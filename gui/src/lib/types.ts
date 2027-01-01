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
  | {
      state: "refused";
      port: string | null;
      why: "other_firmware" | "other_board" | "mismatch" | "silent" | "same_number" | "no_answer";
      reason: string;
    }
  | { state: "busy"; port: string | null; error: string }
  | { state: "lost"; why: "settings" | "broker" | "other"; error: string };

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

/**
 * A password or a token: whether there is one (the window never gets which, `window_settings.rs`), or a new
 * one on its way to the service, an empty one to remove it.
 */
export type Secret = boolean | string;

/** `settings.json` (`tower_hub::settings::Settings`); the front end edits it whole. */
export interface Settings {
  version: number;
  theme: ThemePref;
  language: LanguagePref;
  gateway: { mode: "local" | "remote"; dongle: string | null; reset_on_attach: boolean };
  broker: {
    bind: string;
    username: string;
    password: Secret;
    tls_identity: string;
    tls_identity_password: Secret;
    allow_plaintext: boolean;
  };
  remote: {
    host: string;
    port: number;
    tls: boolean;
    ca: string;
    client_identity: string;
    client_identity_password: Secret;
    username: string;
    password: Secret;
  };
  prefix: string;
  api: { enabled: boolean; port: number; allow_control: boolean; token: Secret };
  flows: { enabled: boolean };
  retention_days: number;
  mqtt_log_size: number;
  notifications: { node_lost: boolean; gateway_lost: boolean; pairing: boolean };
  check_for_updates: boolean;
  autostart: boolean;
}

/** Node-RED, for the Flows page (`tower_hub::flows::FlowsState`). */
export type FlowsState =
  | { state: "off" }
  /** Its files are being unpacked: the first start of this version. */
  | { state: "unpacking" }
  | { state: "starting" }
  /** `safe`: the flows do not run, as they ended Node-RED twice; deploying them starts them. */
  | { state: "running"; port: number; safe: boolean }
  | { state: "failed"; why: "missing" | "unpack" | "start" | "ended"; error: string };

/** A line of Node-RED's log. */
export interface FlowsLine {
  seq: number;
  ts_ms: number;
  level: "error" | "warn" | "info";
  text: string;
}

/** A file that the editor of the Flows page exported, or could not. */
export interface Download {
  path: string;
  saved: boolean;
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
  flows: FlowsState;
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

/** How the console reaches its board (`tower_hub::console::ConsoleLink`). */
export type ConsoleLink =
  | { state: "opening" }
  /** Over the board's own USB port, or through the running gateway, which shares its dongle's. */
  | { state: "cable" | "gateway" }
  /** Another action of the app has the board; the console comes back after it. */
  | { state: "aside"; action: AsideAction; image: string | null }
  | { state: "unplugged" }
  /** Another program has the port open. */
  | { state: "busy"; error: string }
  | { state: "failed"; error: string };

export type AsideAction = "describe" | "check_gateway" | "start_gateway" | "reset" | "flash" | "pair_by_cable" | "console";

/** The open console (`tower_hub::console::ConsoleState`). */
export interface ConsoleState {
  port: string;
  board: BoardKind;
  link: ConsoleLink;
  /** From the board's `Hello`: one that ran already when the console opened does not say it again. */
  firmware: { name: string; session: number } | null;
  /** The board was built from another checkout: nothing it sends is read. */
  mismatch: { tag: number; device: string | null } | null;
  /** The board was restarted from here and has not said anything since; `late` past the longest start there is. */
  starting: "now" | "late" | null;
  /** A command waits for its answer. */
  busy: boolean;
  /** Frames that did not arrive whole. */
  lost: number;
}

export type Level = "Error" | "Warn" | "Info" | "Debug" | "Trace";

/** What the log shows (`tower_host::console::LogSaid`, and the events among it). */
export type LogSaid =
  | { kind: "record"; uptime_us: number; level: Level; module: string; message: string }
  | { kind: "print"; text: string }
  | { kind: "connected" | "started"; firmware: string; session: number }
  | { kind: "moved"; port: string }
  | { kind: "lost"; records: number }
  | { kind: "mismatch"; device: string | null; tag: number }
  | { kind: "framing" }
  | { kind: "event"; name: string; fields: [string, string][] };

/** What the shell shows (`tower_host::console::ShellSaid`). */
export type ShellSaid =
  | { kind: "sent"; line: string }
  /** `joined`: a piece of the text before it. */
  | { kind: "text"; text: string; joined: boolean }
  | { kind: "done"; result: ShellResult }
  /** `why: null`: a later command was answered first. */
  | { kind: "unanswered"; line: string; begun: boolean; why: "timed_out" | "restarted" | "link_lost" | "too_many" | null }
  | { kind: "hole"; expected: number; got: number }
  | { kind: "endless"; line: string };

export type ShellResult = "Ok" | "NotFound" | "BadArgument" | "Storage" | "Denied" | "Busy" | "Failed";

/** One line of the console: `seq` counts up, a gap means lines were missed. */
export type ConsoleLine = { seq: number; ts_ms: number } & (LogSaid | ShellSaid);

/** The console and its lines: all of them, or what is new (the `console` event). */
export interface Console {
  console: ConsoleState | null;
  lines: ConsoleLine[];
}

/** What may follow in a line (`tower_host::console::Completions`). */
export interface Completions {
  /** The line up to the cursor, as it was asked. */
  asked: string;
  /** The part of it that stays: what is offered goes behind it. */
  kept: string;
  /** What all of them begin with. */
  common: string;
  /** `then`: what follows it in the line once it is complete. */
  items: { text: string; then: string; kind: "Menu" | "Command" | "Arg" | "Value" }[];
  /** The board had more than fit in one answer. */
  more: boolean;
}
