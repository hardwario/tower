// Development preview: runs the app in a plain browser with a mocked backend (no Tauri, no
// hardware). `npm run dev`, then open http://localhost:1420/preview.html. The UI smoke test
// (scripts/ui-smoke.ts) drives the same page.
//
// Query parameters:
//   ?gateway=running|asking|busy|refused|lost|off   the local gateway (running by default)
//   &dongles=0..2                                        how many free Radio Dongles are on USB (1 by default)
//   &chosen=none                                         no dongle chosen yet (the gateway's by default)
//   &choose=fail                                         a dongle that cannot be the gateway
//   &link=connected|connecting|failed|mismatch          the broker link (connected by default)
//   &nodes=0..5                                          how many nodes (5 by default)
//   &pairing=open|joined|refused                         a pairing window open, a join to confirm, a node to remove first
//   &service=fail                                        the service did not start
//   &simulated=1                                         the simulated mode's banner
//   &messages=empty|quiet                                no MQTT messages, or no new ones
//   &devices=0                                           no boards on USB
//   &flash=fail                                          a flash that fails
//   &console=busy|mismatch                               another program has the boards' ports | firmware from another version
//   &flows=running|safe|failed|unpacking                 Node-RED, turned on (off by default)
//   &download=saved|failed                               its editor exports a file
//   &closing=flashing|flows_unsaved                      the window was asked to close, and stays
//   &board=orphan|lost_key|elsewhere                     the plugged node's pairing (here by default)
//   &lang=en|cs  &theme=system|light|dark

import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { mount } from "svelte";
import "./app.css";
import App from "./App.svelte";
import type {
  Completions,
  ConsoleLine,
  ConsoleState,
  GatewayState,
  LanguagePref,
  Described,
  Device,
  FirmwareImage,
  FlowsLine,
  FlowsState,
  Level,
  LinkState,
  LogSaid,
  MqttMessage,
  Node,
  NodeClass,
  PairingEnd,
  PairingState,
  SeenDongle,
  Settings,
  ShellSaid,
  Snapshot,
  ThemePref,
} from "./lib/types";
import pkg from "../package.json";

const params = new URLSearchParams(location.search);
const now = () => Math.floor(Date.now() / 1000);
const PORT = "/dev/cu.usbmodem14101";
const DONGLE = "bc-usb-dongle-1.0-0001";

/** The Radio Dongles that can become the gateway; the one it runs on is not among them. */
const FREE_DONGLES: SeenDongle[] = [
  { port: "/dev/cu.usbmodem14201", usb_serial: "bc-usb-dongle-1.0-0002" },
  { port: "/dev/cu.usbmodem14301", usb_serial: "bc-usb-dongle-1.0-0003" },
].slice(0, Number(params.get("dongles") ?? 1));

function gateway(): GatewayState {
  switch (params.get("gateway")) {
    case "asking":
      return { state: "asking", dongles: FREE_DONGLES };
    case "busy":
      return { state: "busy", port: PORT, error: "Resource busy" };
    case "refused":
      return {
        state: "refused",
        port: PORT,
        why: "other_firmware",
        reason: `${PORT} is a Radio Dongle running "radio_button", not the gateway firmware`,
      };
    case "lost":
      return { state: "lost", why: "broker", error: "127.0.0.1:1883: address already in use" };
    case "off":
      return { state: "off" };
    default:
      return { state: "running", port: PORT, usb_serial: DONGLE, addr: "0x00a1b2c3" };
  }
}

function link(): LinkState {
  switch (params.get("link")) {
    case "connecting":
      return { state: "connecting", target: "127.0.0.1:1883", error: "Connection refused" };
    case "failed":
      return { state: "failed", target: "127.0.0.1:1883", error: "Not authorized" };
    case "mismatch":
      return { state: "schema_mismatch", theirs: 8, ours: 9 };
    default:
      return { state: "connected", target: "127.0.0.1:1883" };
  }
}

/** The `heartbeat` of every node here, in seconds. */
const HEARTBEAT_S = 900;

function node(num: number, kind: string, name: string, cls: NodeClass, silentS: number): Node {
  const heard = now() - silentS;
  return {
    addr: `0x${num.toString(16).padStart(8, "0")}`,
    addr_num: num,
    name,
    kind,
    table: null,
    class: cls,
    last_seen: heard,
    health: silentS <= 2 * HEARTBEAT_S ? "good" : silentS <= 4 * HEARTBEAT_S ? "late" : "lost",
    rssi: -58 - (num % 7) * 6,
    uplinks: 40 + (num % 13),
    queued: num === 0xab12 ? 1 : 0,
    renewing: false,
    queue: num === 0xab12 ? [{ ref: 1, state: "queued", kind: "set", prop: "setpoint", value: 21.5 }] : [],
    states: { heartbeat: { value: HEARTBEAT_S, ts: heard } },
    heard_ts: heard,
  };
}

const ALL_NODES: Node[] = [
  node(0xab10, "button", "kitchen", "sleeping", 3),
  node(0xab11, "climate", "living room", "sleeping", 140),
  node(0xab12, "thermostat", "bedroom", "listening", 25),
  node(0xab13, "motion", "hallway", "sleeping", 2400),
  node(0xab14, "actuator", "garage", "listening", 9000),
];
let nodes: Node[] = ALL_NODES.slice(0, Number(params.get("nodes") ?? ALL_NODES.length));

let pairing: PairingState =
  params.get("pairing") === "open" || params.get("pairing") === "joined"
    ? { state: "open", remaining: 87 }
    : params.get("pairing") === "refused"
      ? { state: "open", remaining: 87, refused: "0x0000ab10" }
      : { state: "idle" };
// A join is news only of a window the app saw open.
const closing = params.get("closing");
if (closing !== null) setTimeout(() => void emit("closing", closing), 400);
if (params.get("pairing") === "joined") setTimeout(() => setPairing({ state: "idle", joined: "0x0000cd34" }), 400);

const settings: Settings = {
  version: 1,
  theme: (params.get("theme") as ThemePref | null) ?? "system",
  language: (params.get("lang") as LanguagePref | null) ?? "en",
  gateway: {
    mode: params.get("gateway") === "off" ? "remote" : "local",
    dongle: params.get("chosen") === "none" ? null : DONGLE,
    reset_on_attach: true,
  },
  broker: {
    bind: "127.0.0.1:1883",
    username: "",
    password: false,
    tls_identity: "",
    tls_identity_password: false,
    allow_plaintext: false,
  },
  remote: { host: "", port: 1883, tls: false, ca: "", client_identity: "", client_identity_password: false, username: "", password: false },
  prefix: "tower",
  api: { enabled: false, port: 8686, allow_control: false, token: true },
  flows: { enabled: params.has("flows") },
  retention_days: 30,
  mqtt_log_size: 1000,
  notifications: { node_lost: true, gateway_lost: true, pairing: true },
  check_for_updates: true,
  autostart: false,
};

/** Node-RED: what the page's frame shows is preview-flows.html. */
function flows(): FlowsState {
  switch (params.get("flows")) {
    case null:
      return { state: "off" };
    case "unpacking":
      return { state: "unpacking" };
    case "failed":
      return { state: "failed", why: "ended", error: "Error: Cannot find module 'left-pad'" };
    default:
      return { state: "running", port: 1880, safe: params.get("flows") === "safe" };
  }
}
let f = flows();
let flowsSeq = 0;
const flowsLine = (level: FlowsLine["level"], text: string): FlowsLine => ({
  seq: ++flowsSeq,
  ts_ms: Date.now(),
  level,
  text,
});
const flowsLog: FlowsLine[] = params.has("flows")
  ? [
      flowsLine("info", "Starting flows"),
      flowsLine("warn", "[function:to every relay] no relay is known yet"),
      flowsLine("error", "[mqtt-broker:TOWER Playground] Connection failed to broker: mqtt://127.0.0.1:1883"),
    ]
  : [];

async function setFlows(next: FlowsState, said: string): Promise<void> {
  f = next;
  await emit("flows-state", f);
  flowsLog.push(flowsLine("info", said));
  await emit("flows-log", flowsLog.slice(-1));
}

async function startFlows(): Promise<void> {
  await setFlows({ state: "starting" }, "Welcome to Node-RED");
  await sleep(300);
  await setFlows({ state: "running", port: 1880, safe: false }, "Started flows");
}

let g = gateway();
const l = link();
const isOnline = () => g.state === "running" && l.state === "connected";

function snapshot(): Snapshot {
  const online = isOnline();
  return {
    app: {
      version: pkg.version,
      data_dir: "/Users/preview/Library/Application Support/com.hardwario.tower",
      simulated: params.get("simulated") === "1",
      system_language: "en",
    },
    settings,
    first_run: false,
    gateway: g,
    link: l,
    broker:
      g.state === "lost"
        ? { state: "error", message: g.error }
        : { state: "listening", addr: "127.0.0.1:1883", tls: false, login: false },
    status: online
      ? {
          state: "online",
          schema: 9,
          addr: "0x00a1b2c3",
          firmware: "radio_gateway",
          firmware_version: pkg.version,
          session_id: 7,
          wire: "f00d",
          serial_port: g.state === "running" ? g.port : PORT,
        }
      : null,
    stats: online ? { uptime: 93784, nodes: nodes.length, uplinks: 1234, queued: 1, rssi: -101, channel: 3 } : null,
    pairing: online ? pairing : null,
    nodes,
    flows: f,
  };
}

/** The pairing window the mock runs: a countdown, then a join after 4 s. */
let pairingTimer: ReturnType<typeof setInterval> | undefined;
let pairingDone: ((r: PairingEnd) => void) | undefined;

function setPairing(p: PairingState) {
  pairing = p;
  void emit("pairing", p);
}

function endPairing(r: PairingEnd) {
  clearInterval(pairingTimer);
  setPairing(r.joined ? { state: "idle", joined: r.joined } : { state: "idle" });
  pairingDone?.(r);
  pairingDone = undefined;
}

function startPairing(windowS: number): Promise<PairingEnd> {
  let left = windowS;
  setPairing({ state: "open", remaining: left });
  pairingTimer = setInterval(() => {
    left -= 1;
    if (windowS - left < 4) {
      setPairing({ state: "open", remaining: left });
      return;
    }
    nodes = [...nodes, node(0xcd34, "climate", "climate:0", "sleeping", 0)];
    void emit("nodes", nodes);
    endPairing({ joined: "0x0000cd34" });
  }, 1000);
  return new Promise((resolve) => (pairingDone = resolve));
}

const LOG = [
  "12:00:01 serial: opened /dev/cu.usbmodem14101",
  "12:00:01 gateway: radio_gateway, session 7",
  "12:00:02 node 0x0000ab10: NodeInfo radio_button",
];

/** The MQTT ring the mock keeps: the retained tree at start, then a state or an event every 2 s. */
const mqttMode = params.get("messages");
let mqttSeq = 0;
let mqtt: MqttMessage[] = [];

function directionOf(topic: string): MqttMessage["direction"] {
  if (!topic.startsWith("tower/")) return "other";
  const rest = topic.slice("tower/".length);
  return /^(gateway\/cmd|nodes\/[^/]+\/(set\/[^/]+|shell\/req))$/.test(rest) ? "to_gateway" : "from_gateway";
}

function mqttMessage(
  topic: string,
  payload: string,
  opts: { retained?: boolean; ours?: boolean; qos?: number } = {},
): MqttMessage {
  const size = new TextEncoder().encode(payload).length;
  return {
    seq: ++mqttSeq,
    ts_ms: Date.now(),
    topic,
    payload,
    size,
    truncated: false,
    retained: opts.retained ?? false,
    qos: opts.qos ?? 1,
    direction: directionOf(topic),
    ours: opts.ours ?? false,
  };
}

function pushMqtt(m: MqttMessage) {
  mqtt = [...mqtt, m].slice(-settings.mqtt_log_size);
  void emit("mqtt-messages", [m]);
}

if (mqttMode !== "empty") {
  const s = snapshot();
  if (s.status) mqtt.push(mqttMessage("tower/gateway/status", JSON.stringify(s.status), { retained: true }));
  if (s.stats) mqtt.push(mqttMessage("tower/gateway/stats", JSON.stringify(s.stats), { retained: true }));
  for (const n of nodes) {
    const { states: _states, heard_ts: _heard, addr_num: _num, queue, ...info } = n;
    mqtt.push(mqttMessage(`tower/nodes/${n.addr}`, JSON.stringify(info), { retained: true }));
    if (queue.length) {
      mqtt.push(mqttMessage(`tower/nodes/${n.addr}/queue`, JSON.stringify(queue), { retained: true }));
    }
    mqtt.push(
      mqttMessage(`tower/nodes/${n.addr}/setting/heartbeat`, JSON.stringify({ value: HEARTBEAT_S, ts: now() }), {
        retained: true,
      }),
    );
  }
  mqtt.push({ ...mqttMessage("sensors/attic/raw", ""), payload: null, size: 6 });
  if (mqttMode !== "quiet") {
    let i = 0;
    setInterval(() => {
      const n = nodes[i++ % Math.max(nodes.length, 1)];
      if (!n) return;
      if (n.kind === "button") {
        pushMqtt(
          mqttMessage(
            `tower/nodes/${n.addr}/event/button`,
            JSON.stringify({ value: "click", count: 1, counter: 1200 + i, ts: now() }),
          ),
        );
      } else {
        const value = Math.round((20 + Math.sin(i / 3) * 2) * 10) / 10;
        pushMqtt(
          mqttMessage(`tower/nodes/${n.addr}/state/temperature/system`, JSON.stringify({ value, ts: now() }), {
            retained: true,
          }),
        );
      }
    }, 2000);
  }
}

/** The boards on USB: the dongle the gateway holds, a paired button node, a board without TOWER firmware. */
const NODE_PORT = "/dev/cu.usbserial-14140";
const BLANK_PORT = "/dev/cu.usbserial-14130";
const devices = (): Device[] =>
  params.get("devices") === "0"
    ? []
    : [
        ...[...(g.state === "asking" ? [] : [{ port: PORT, usb_serial: DONGLE }]), ...FREE_DONGLES].map((d) => ({
          ...d,
          board: "radio_dongle" as const,
          gateway: g.state === "running" && g.usb_serial === d.usb_serial,
        })),
        { port: NODE_PORT, board: "core_module", usb_serial: "hio-core-module-0002", gateway: false },
        { port: BLANK_PORT, board: "core_module", usb_serial: "hio-core-module-0003", gateway: false },
      ];
const GATEWAY: Described = {
  state: "tower",
  role: "gateway",
  firmware: "radio_gateway",
  version: pkg.version,
  addr: "0x00a1b2c3",
  provisioned: true,
  paired_to: null,
};
const described: Record<string, Described> = {
  [PORT]: GATEWAY,
  ...Object.fromEntries(FREE_DONGLES.map((d) => [d.port, GATEWAY])),
  [NODE_PORT]: {
    state: "tower",
    role: "node",
    firmware: "radio_button",
    version: pkg.version,
    // The kitchen node, paired here; `&board=` breaks one of the two records.
    addr: params.get("board") === "orphan" ? "0x5a64fba2" : "0x0000ab10",
    provisioned: params.get("board") !== "lost_key",
    paired_to:
      params.get("board") === "lost_key" ? null : params.get("board") === "elsewhere" ? "0x00c0ffee" : "0x00a1b2c3",
  },
  [BLANK_PORT]: { state: "silent" },
};
const IMAGES: FirmwareImage[] = [
  ["radio_button", 166_776],
  ["radio_climate", 168_460],
  ["radio_actuator", 193_232],
  ["radio_gateway", 145_984],
  ["radio_motion", 171_200],
  ["radio_thermostat", 191_440],
  ["blinky", 76_104],
].map(([name, size]) => ({
  name: String(name),
  size: Number(size),
  modified_ms: Date.now() - 3_600_000,
  board: name === "radio_gateway" ? "radio_dongle" : "core_module",
}));

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The gateway changes over to a free dongle, which has one node of its own. */
async function chooseDongle(usbSerial: string): Promise<null> {
  await sleep(300);
  const dongle = devices().find((d) => d.usb_serial === usbSerial);
  if (!dongle) throw { code: "unplugged", message: `no Radio Dongle ${usbSerial} is plugged in` };
  if (params.get("choose") === "fail") throw { code: "not_a_gateway", message: "the Radio Dongle runs other firmware" };
  settings.gateway.dongle = usbSerial;
  g = { state: "running", port: dongle.port, usb_serial: usbSerial, addr: "0x00a1b2c3" };
  nodes = [node(0xbe01, "climate", "greenhouse", "sleeping", 3)];
  const { status, stats } = snapshot();
  await emit("settings-changed", settings);
  await emit("gateway-state", g);
  await emit("gateway-status", { status, stats });
  await emit("nodes", nodes);
  return null;
}

/** A flash in about two seconds, with the steps the flasher reports; the board's console steps aside. */
async function flash(port: string, image: string): Promise<null> {
  const before = consoleState;
  if (before?.port === port) {
    consoleState = { ...before, link: { state: "aside", action: "flash", image } };
    await sayConsole([]);
  }
  try {
    return await flashNow(port, image);
  } finally {
    if (consoleState?.port === port) {
      consoleState = { ...consoleState, link: { state: "cable" } };
      await sayConsole([]);
    }
  }
}

async function flashNow(port: string, image: string): Promise<null> {
  const size = IMAGES.find((i) => i.name === image)?.size ?? 100_000;
  const step = (s: object) => emit("flash-progress", { port, ...s });
  await step({ phase: "connecting", attempt: 1, of: 5 });
  await sleep(200);
  await step({ phase: "identified", chip: 0x447 });
  for (let i = 1; i <= 4; i++) {
    await sleep(80);
    await step({ phase: "erase", done: i * 10, total: 40 });
  }
  if (params.get("flash") === "fail") throw { code: "no_bootloader", message: "the bootloader did not answer" };
  for (let i = 1; i <= 8; i++) {
    await sleep(100);
    await step({ phase: "write", done: Math.round((size * i) / 8), total: size });
  }
  for (let i = 1; i <= 4; i++) {
    await sleep(80);
    await step({ phase: "verify", done: Math.round((size * i) / 4), total: size });
  }
  await step({ phase: "starting" });
  if (image === "blinky") {
    // It has no radio, so nothing in it answers what it is.
    described[port] = { state: "silent" };
    return null;
  }
  described[port] = image === "radio_gateway"
    ? GATEWAY
    : { state: "tower", role: "node", firmware: image, version: pkg.version, addr: "0x0000ee01", provisioned: false, paired_to: null };
  return null;
}

/** The console: a board that logs every 2 s, with a small shell. */
const SHELL_COMMANDS: Record<string, string[]> = {
  help: ["help       this list", "info       the board and its firmware", "led on|off the LED"],
  info: ["firmware   radio_button", "address    0x0000ab10", "uptime     01:02:05"],
  "led on": [],
  "led off": [],
};
let consoleState: ConsoleState | null = null;
let consoleLines: ConsoleLine[] = [];
let consoleSeq = 0;
let chatter: ReturnType<typeof setInterval> | undefined;

async function sayConsole(said: (LogSaid | ShellSaid)[]): Promise<null> {
  const lines = said.map((s): ConsoleLine => ({ seq: ++consoleSeq, ts_ms: Date.now(), ...s }));
  consoleLines = [...consoleLines, ...lines];
  await emit("console", { console: consoleState, lines });
  return null;
}

const record = (level: Level, module: string, message: string): LogSaid => ({
  kind: "record",
  uptime_us: consoleSeq * 1_500_000,
  level,
  module,
  message,
});

async function openConsole(port: string): Promise<null> {
  const device = devices().find((d) => d.port === port);
  if (!device) throw { code: "unplugged", message: `nothing on ${port}` };
  clearInterval(chatter);
  consoleLines = [];
  consoleState = {
    port,
    board: device.board,
    link: { state: "opening" },
    firmware: null,
    mismatch: null,
    starting: null,
    busy: false,
    lost: 0,
  };
  await sayConsole([]);
  if (params.get("console") === "busy") {
    consoleState = { ...consoleState, link: { state: "busy", error: "Resource busy" } };
    return sayConsole([]);
  }
  const d = described[port];
  const name = d?.state === "tower" ? d.firmware : null;
  consoleState = { ...consoleState, link: { state: device.gateway ? "gateway" : "cable" } };
  if (!name) return sayConsole([]);
  if (params.get("console") === "mismatch") {
    consoleState = { ...consoleState, mismatch: { tag: 52453, device: "radio_gateway v0.1.0" } };
    return sayConsole([{ kind: "mismatch", device: "radio_gateway v0.1.0", tag: 52453 }]);
  }
  consoleState = { ...consoleState, firmware: { name, session: 7 } };
  await sayConsole([
    { kind: "connected", firmware: name, session: 7 },
    record("Info", "radio", "on channel 3, 868.3 MHz"),
    record("Warn", "supply", "2.91 V, below 3.0 V"),
    { kind: "print", text: "ready" },
  ]);
  let i = 0;
  chatter = setInterval(() => {
    i++;
    void sayConsole([
      i % 3 ? record("Debug", "radio", `uplink ${1200 + i}, acknowledged, -61 dBm`) : { kind: "event", name: "button", fields: [["value", "click"], ["count", "1"]] },
    ]);
  }, 2000);
  return null;
}

async function runLine(line: string): Promise<null> {
  if (!consoleState) throw { code: "no_console", message: "no console is open" };
  await sayConsole([{ kind: "sent", line }]);
  await sleep(60);
  const answer = SHELL_COMMANDS[line];
  return sayConsole([
    ...(answer ?? []).map((text): ShellSaid => ({ kind: "text", text, joined: false })),
    { kind: "done", result: answer ? "Ok" : "NotFound" },
  ]);
}

function completeLine(asked: string): Completions {
  const words = asked.startsWith("led ") ? ["on", "off"] : ["help", "info", "led"];
  const kept = asked.slice(0, asked.lastIndexOf(" ") + 1);
  const begun = asked.slice(kept.length);
  const items = words
    .filter((w) => w.startsWith(begun))
    .map((text): Completions["items"][number] => ({ text, then: text === "led" ? " " : "", kind: "Command" }));
  return { asked, kept, common: begun, items, more: false };
}

async function restartBoard(): Promise<null> {
  if (!consoleState?.firmware) throw { code: "console_down", message: "the board cannot be reached now" };
  const { name } = consoleState.firmware;
  consoleState = { ...consoleState, starting: "now" };
  await sayConsole([]);
  setTimeout(() => {
    if (!consoleState) return;
    consoleState = { ...consoleState, starting: null, firmware: { name, session: 8 } };
    void sayConsole([{ kind: "started", firmware: name, session: 8 }, record("Info", "boot", "reset by the pin")]);
  }, 400);
  return null;
}

mockIPC(
  async (cmd, args) => {
    const a = (args ?? {}) as Record<string, unknown>;
    switch (cmd) {
      case "plugin:app|version":
        return pkg.version;
      case "get_snapshot":
        if (params.get("service") === "fail") {
          throw { code: "not_started", message: "the data folder is in use by TOWER Playground (process 4711)" };
        }
        return snapshot();
      case "start_pairing":
        return startPairing(Number(a.window_s));
      case "cancel_pairing":
        endPairing({ joined: null });
        return null;
      case "rename_node": {
        const name = String(a.name);
        if (nodes.some((n) => n.name === name && n.addr !== a.addr))
          throw { code: "refused", refusal: "bad_argument", message: `the name "${name}" is another node's` };
        nodes = nodes.map((n) => (n.addr === a.addr ? { ...n, name } : n));
        void emit("nodes", nodes);
        return null;
      }
      case "remove_node":
        nodes = nodes.filter((n) => n.addr !== a.addr);
        void emit("nodes", nodes);
        return null;
      case "renew_node_key": {
        const mark = (renewing: boolean) => {
          nodes = nodes.map((n) => (n.addr === a.addr ? { ...n, renewing } : n));
          void emit("nodes", nodes);
        };
        mark(true);
        setTimeout(() => mark(false), 3000);
        return null;
      }
      case "reboot_gateway":
        return null;
      case "get_gateway_log":
        return LOG;
      case "get_mqtt_log": {
        const after = a.after == null ? 0 : Number(a.after);
        return mqtt.filter((m) => m.seq > after);
      }
      case "mqtt_publish": {
        const topic = String(a.topic);
        const retain = Boolean(a.retain);
        if (retain && directionOf(topic) === "to_gateway") {
          throw { code: "retain_forbidden", message: "retained request" };
        }
        if (!isOnline()) throw { code: "link_down", message: "the MQTT link is down" };
        pushMqtt(mqttMessage(topic, String(a.payload), { retained: false, ours: true, qos: Number(a.qos) }));
        return null;
      }
      case "clear_mqtt_log":
        mqtt = [];
        return null;
      case "list_devices":
        return devices();
      case "describe_device":
        await sleep(300);
        return described[String(a.port)] ?? { state: "silent" };
      case "choose_dongle":
        return chooseDongle(String(a.usb_serial));
      case "reset_device":
        return null;
      case "list_firmware":
        return { dir: "/preview/firmware", images: IMAGES };
      case "flash_firmware":
        return flash(String(a.port), String(a.image));
      case "get_console":
        return { console: consoleState, lines: consoleLines };
      case "open_console":
        return openConsole(String(a.port));
      case "close_console":
        clearInterval(chatter);
        consoleState = null;
        return sayConsole([]);
      case "console_run":
        return runLine(String(a.line));
      case "console_complete":
        return completeLine(String(a.before));
      case "console_restart":
        return restartBoard();
      case "clear_console":
        consoleLines = [];
        return null;
      case "pair_by_cable": {
        const port = String(a.port);
        const d = described[port];
        if (d?.state !== "tower" || d.role !== "node") throw { code: "no_answer", message: "no answer" };
        await sleep(400);
        described[port] = { ...d, provisioned: true, paired_to: "0x00a1b2c3" };
        nodes = [...nodes, node(Number(d.addr), d.firmware.replace("radio_", ""), String(a.name) || "node:0", "sleeping", 0)];
        void emit("nodes", nodes);
        return d.addr;
      }
      case "get_flows_log":
        return flowsLog;
      case "flows_address":
        if (f.state !== "running") throw { code: "flows_not_running", message: "Node-RED does not run" };
        if (params.has("download"))
          void emit("download", { path: "/Users/eva/Downloads/flows.json", saved: params.get("download") === "saved" });
        return `${location.origin}/preview-flows.html?access_token=preview`;
      case "open_flows":
      case "flows_unsaved":
      case "close_window":
        return null;
      case "restart_flows":
        void startFlows();
        return null;
      case "save_settings": {
        const before = settings.flows.enabled;
        Object.assign(settings, a.settings);
        if (settings.flows.enabled && !before) void startFlows();
        if (!settings.flows.enabled && before) void setFlows({ state: "off" }, "Stopped flows");
        return settings;
      }
      default:
        throw new Error(`preview: no mock for the command ${cmd}`);
    }
  },
  { shouldMockEvents: true },
);

const target = document.getElementById("app");
if (!target) throw new Error("#app missing");

export default mount(App, { target });
