// The back end's types as the IPC carries them: `tower_hub::state` and `tower_hub::settings`
// (serde, snake_case) and the MQTT API's payloads (`tower_mqtt::payload`, docs/cli/mqtt-api.md).
// Keep them in step with the Rust side; the front end reads nothing else.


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
  /** The app flashes the dongle, and the gateway goes on right after. */
  | { state: "flashing"; port: string; usb_serial: string }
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

/** The server of the MCP endpoint (`tower_hub::state::ApiState`). */
export type ApiState =
  | { state: "off" }
  | { state: "listening"; addr: string }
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

export type Band = "eu868" | "us915";

/** The gateway's radio network (`tower_mqtt::api::answer::Network`). */
export interface Network {
  addr: string;
  band: Band;
  channel: number;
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
export type LanguagePref = "system" | "en" | "cs" | "sk" | "de" | "pl";

/**
 * A password or a token: whether there is one (the window never gets which, `window_settings.rs`), or a new
 * one on its way to the service, an empty one to remove it.
 */
export type Secret = boolean | string;

/** What may be done with a property (`tower_mqtt::payload::Access`). */
export type Access = "state" | "control" | "event" | "setting" | "local_setting";

/** One property of a node's table (`tower_mqtt::payload::TableProp`). */
export interface Prop {
  id: number;
  name: string;
  access: Access;
  type: "bool" | "number" | "enum" | "color";
  /** A number's: its unit, its range, how many decimals it has. */
  unit?: string;
  min?: number;
  max?: number;
  decimals?: number;
  /** An enumeration's. */
  names?: string[];
  /** A setting's value until it is set. */
  default?: unknown;
}

/** What a node reports and takes (`tables/{fingerprint}`). */
export interface PropTable {
  kind: string;
  class: NodeClass;
  time: boolean;
  props: Prop[];
}

/** What became of a set: `confirmed` when the node has reported the value already. */
export interface SetOutcome {
  value: unknown;
  confirmed: boolean;
}

/** A set that will not reach its node (`set-rejected`). */
export interface SetRejected {
  addr: number;
  prop: string;
  value: unknown;
  error: GatewayError;
  ts: number;
}

/** An error of the gateway or of a node, in the MQTT API's words. */
export interface GatewayError {
  code: string;
  message: string;
}

/** A line of a node's shell that has ended (`tower_hub::ShellRecord`): the node's answer, or why there is none. */
export interface ShellRecord {
  id: string;
  line: string | null;
  answer: { text: string; error?: GatewayError; truncated: boolean } | null;
  error: GatewayError | null;
}

/** A property of a node, as the history knows it. */
export interface Series {
  addr: number;
  prop: string;
}

/** The values of a property over some time: `[ts, mean, min, max]` for each stretch of it. */
export interface Values extends Series {
  /** The last value from before, which still held at the beginning. */
  before: number | null;
  points: [number, number, number, number][];
}

/** How often something happened at a node. */
export interface Activity extends Series {
  /** The length of a stretch (seconds). */
  stretch: number;
  /** The stretches with events: when each begins, and how many there are in it. */
  counts: [number, number][];
}

export interface EventRecord extends EventSample {
  id: number;
}

export interface EventsQuery {
  /** Of these nodes alone. */
  addrs?: number[];
  prop?: string;
  from_ts?: number;
  to_ts?: number;
  /** Only events older than the one with this `id`. */
  before?: number;
  limit: number;
}

export interface HistoryInfo {
  oldest_ts: number | null;
  bytes: number;
  values: Series[];
  events: Series[];
}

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

/** A property of a node, as a rule has it (`tower_rules::PropRef`). */
export interface PropRef {
  addr: string;
  prop: string;
}

export type RuleValue = boolean | number | string;

export interface TimeOfDay {
  hour: number;
  minute: number;
}

export interface Comparison extends PropRef {
  op: "is" | "is_not" | "above" | "below";
  value: RuleValue;
}

/** What starts a rule. `days`: one bit for each day of the week, the lowest is Monday. */
export type Trigger =
  | ({ kind: "event"; value: RuleValue | null; times: number; within_ms: number } & PropRef)
  | ({ kind: "becomes"; slack: number; for_ms: number } & Comparison)
  | ({ kind: "changes" } & PropRef)
  | { kind: "silent"; addr: string }
  | { kind: "time"; at: TimeOfDay; days: number };

export type Condition =
  | ({ kind: "value" } & Comparison)
  | { kind: "time"; from: TimeOfDay; to: TimeOfDay; days: number };

export type Action =
  | ({ kind: "set"; to: { value: RuleValue } | "toggle" | { add: number } } & PropRef)
  | { kind: "wait"; ms: number }
  | { kind: "notify"; text: string };

/** A rule (`tower_rules::Rule`). */
export interface Rule {
  /** Empty: a new one. */
  id: string;
  /** Empty: the app says what it does in its place. */
  name: string;
  enabled: boolean;
  when: Trigger;
  only_if: Condition[];
  then: Action[];
  /** What comes sooner after the last run is left out. */
  pause_ms: number;
}

/** A node's card on the Dashboard, in its place among the others (`tower_hub::dashboard::Card`). */
export interface Card {
  addr: number;
  /** It was put where it is; the others come after those, by name. */
  placed?: boolean;
  hidden?: boolean;
  /** The property in its chart; the first one without it. */
  shows?: string;
}

/** A line of the log of what the rules did (`tower_hub::RuleLine`), with the rule as it was then. */
export type RuleLine = { seq: number; ts_ms: number; rule: Rule } & (
  | { what: "started"; ended: "done" | "too_soon" }
  | { what: "started"; ended: "only_if"; condition: number }
  | ({ what: "set"; value: RuleValue } & PropRef)
  | ({ what: "not_set"; error: unknown } & PropRef)
  | { what: "notify"; text: string; value?: RuleValue }
);

/** A file that the editor of the Flows page exported, or could not. */
export interface Download {
  path: string;
  saved: boolean;
}

export interface AppInfo {
  version: string;
  data_dir: string;
  simulated: boolean;
  system_language: Exclude<LanguagePref, "system">;
}

export interface Snapshot {
  app: AppInfo;
  settings: Settings;
  first_run: boolean;
  gateway: GatewayState;
  link: LinkState;
  broker: BrokerState;
  api: ApiState;
  status: GatewayStatus | null;
  stats: GatewayStats | null;
  pairing: PairingState | null;
  nodes: Node[];
  /** What the nodes report and take, by fingerprint (`Node.table`). */
  tables: Record<string, PropTable>;
  flows: FlowsState;
  rules: Rule[];
  cards: Card[];
}

/** What `pairing_open` ends with: the node that joined, or `null`. */
export interface PairingEnd {
  joined: string | null;
}

/** Which way an MQTT message goes, seen from the gateway (`tower_hub::Direction`). */
export type Direction = "to_gateway" | "from_gateway" | "other";

/** A file the app has written to the Downloads. */
export interface Exported {
  path: string;
  lines: number;
}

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
  /** A Core Module r1 in its bootloader: it takes firmware and says nothing. */
  bootloader: boolean;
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
  | { state: "bootloader" }
  | { state: "refused"; reason: string };

/** One image of the matched firmware set. */
export interface FirmwareImage {
  /** The file's name, without `.bin`. */
  name: string;
  /** The program in it: the same for every board it is built for. */
  firmware: string;
  size: number;
  modified_ms: number | null;
  board: BoardKind;
  /** The user's own file: its bytes. */
  data?: Uint8Array;
}

export interface FirmwareSet {
  dir: string;
  images: FirmwareImage[];
}

/** A step of a flash (`flash-progress`). */
export type FlashStep =
  | { phase: "connecting"; attempt: number; of: number }
  /** A running Core Module r1 restarts into its bootloader. */
  | { phase: "rebooting" }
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
