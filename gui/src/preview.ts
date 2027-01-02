// Development preview: runs the app in a plain browser with a mocked backend (no Tauri, no
// hardware). `npm run dev`, then open http://localhost:1420/preview.html. The UI smoke test
// (scripts/ui-smoke.ts) drives the same page.
//
// Query parameters:
//   ?gateway=running|asking|flashing|busy|refused|lost|off   the local gateway (running by default)
//   ?gateway=remote                                      one on another computer, which runs
//   &dongles=0..2                                        how many free Radio Dongles are on USB (1 by default)
//   &chosen=none                                         no dongle chosen yet (the gateway's by default)
//   &started                                             the gateway just started: most nodes were not heard yet
//   &firmware=v0.9.0                                     what the gateway's dongle runs (this version by default)
//   &choose=fail                                         a dongle that cannot be the gateway
//   &link=connected|connecting|failed|mismatch          the broker link (connected by default)
//   &nodes=0..7                                          how many nodes (6 by default; the 7th has a Sensor Module)
//   &known                                               with nodes=0: there were some before
//   &band=us915                                          the gateway's radio band (Europe's by default)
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
//   &r1=1                                                a Core Module r1 in its bootloader, too
//   &history=empty                                       nothing in the history yet
//   &rules=none                                          no rules yet (a few by default)
//   &set=fail                                            a value that the gateway refuses
//   &board=orphan|lost_key|elsewhere                     the plugged node's pairing (here by default)
//   &lang=en|cs|sk|de|pl  &theme=system|light|dark

import { emit } from "@tauri-apps/api/event";
import { mockIPC } from "@tauri-apps/api/mocks";
import { mount } from "svelte";
import "./app.css";
import App from "./App.svelte";
import { firmwareOf } from "./lib/devices";
import { activityOf, ALL_NODES, HEARTBEAT_S, TABLES, eventsOf, historyInfo, newNode, shellAnswer, valuesOf } from "./preview-data";
import type {
  ApiState,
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
  Network,
  EventsQuery,
  Node,
  PairingEnd,
  PairingState,
  Rule,
  RuleLine,
  Secret,
  SeenDongle,
  Series,
  Settings,
  ShellRecord,
  ShellSaid,
  Snapshot,
  ThemePref,
} from "./lib/types";
import pkg from "../package.json";

const params = new URLSearchParams(location.search);
const now = () => Math.floor(Date.now() / 1000);
const PORT = "/dev/cu.usbmodem14101";
const DONGLE = "bc-usb-dongle-1.0-0001";
/** As a board writes its version. */
const FIRMWARE = firmwareOf(pkg.version);

/** The Radio Dongles that can become the gateway; the one it runs on is not among them. */
const FREE_DONGLES: SeenDongle[] = [
  { port: "/dev/cu.usbmodem14201", usb_serial: "bc-usb-dongle-1.0-0002" },
  { port: "/dev/cu.usbmodem14301", usb_serial: "bc-usb-dongle-1.0-0003" },
].slice(0, Number(params.get("dongles") ?? 1));

function gateway(): GatewayState {
  switch (params.get("gateway")) {
    case "asking":
      return { state: "asking", dongles: FREE_DONGLES };
    case "flashing":
      return { state: "flashing", port: PORT, usb_serial: DONGLE };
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
    case "remote":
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

let nodes: Node[] = ALL_NODES.slice(0, Number(params.get("nodes") ?? 6)).map((n, i) =>
  params.has("started") && i % 3 !== 0 ? { ...n, health: "unknown" } : n,
);

/** The whole history was deleted. */
let forgotten = params.get("history") === "empty" || (params.get("nodes") === "0" && !params.has("known"));

let pairing: PairingState =
  params.get("pairing") === "open" || params.get("pairing") === "joined"
    ? { state: "open", remaining: 87 }
    : params.get("pairing") === "refused"
      ? { state: "open", remaining: 87, refused: "0x0000ab10" }
      : { state: "idle" };
// A join is news only of a window the app saw open.
const closing = params.get("closing");
const network: Network = { addr: "0x00a1b2c3", band: params.get("band") === "us915" ? "us915" : "eu868", channel: 0 };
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
  prefix: "tower/",
  api: { enabled: false, port: 8181, allow_control: false, token: true },
  flows: { enabled: params.has("flows") },
  retention_days: 30,
  mqtt_log_size: 1000,
  notifications: { node_lost: true, gateway_lost: true, pairing: true },
  check_for_updates: true,
};

let token = "a1".repeat(24);
let atLogin = false;

function apiState(): ApiState {
  if (!settings.api.enabled) return { state: "off" };
  if (params.get("api") === "busy") return { state: "error", message: `port ${settings.api.port}: address already in use` };
  return { state: "listening", addr: `127.0.0.1:${settings.api.port}` };
}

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

const [KITCHEN, LIVING, BEDROOM, HALLWAY, GARAGE] = ALL_NODES.map((n) => n.addr);
const EVERY_DAY = 127;
const ruleOf = (id: string, rule: Partial<Rule> & Pick<Rule, "when" | "then">): Rule => ({
  id,
  name: "",
  enabled: true,
  only_if: [],
  pause_ms: 0,
  ...rule,
});
const evening = { from: { hour: 18, minute: 0 }, to: { hour: 23, minute: 0 } };
let rules: Rule[] =
  params.get("rules") === "none"
    ? []
    : [
        ruleOf("r-00000001", {
          name: "Light in the evening",
          when: { kind: "event", addr: HALLWAY, prop: "motion", value: null, times: 1, within_ms: 0 },
          only_if: [{ kind: "time", ...evening, days: EVERY_DAY }],
          then: [
            { kind: "set", addr: GARAGE, prop: "strip", to: { value: true } },
            { kind: "wait", ms: 300_000 },
            { kind: "set", addr: GARAGE, prop: "strip", to: { value: false } },
          ],
        }),
        ruleOf("r-00000002", {
          when: { kind: "event", addr: KITCHEN, prop: "button", value: "hold", times: 1, within_ms: 0 },
          then: [{ kind: "set", addr: GARAGE, prop: "power-relay", to: "toggle" }],
        }),
        ruleOf("r-00000003", {
          name: "Time to air the room",
          when: { kind: "becomes", addr: LIVING, prop: "co2", op: "above", value: 1200, slack: 100, for_ms: 300_000 },
          then: [{ kind: "notify", text: "Open a window: the air in here is stale." }],
          pause_ms: 3_600_000,
        }),
        ruleOf("r-00000004", {
          name: "Cooler at night",
          enabled: false,
          when: { kind: "time", at: { hour: 22, minute: 0 }, days: 0x1f },
          then: [{ kind: "set", addr: BEDROOM, prop: "setpoint", to: { add: -2 } }],
        }),
        ruleOf("r-00000005", {
          name: "The old fan",
          when: { kind: "becomes", addr: LIVING, prop: "humidity", op: "above", value: 65, slack: 2, for_ms: 0 },
          then: [{ kind: "set", addr: "0x0000beef", prop: "power-relay", to: { value: true } }],
        }),
      ];
type RuleSaid = RuleLine extends infer L ? (L extends RuleLine ? Omit<L, "seq" | "ts_ms"> : never) : never;
const ruleLine = (agoS: number, said: RuleSaid): RuleLine => ({ ...said, seq: ruleLog.length + 1, ts_ms: Date.now() - agoS * 1000 });
const ruleLog: RuleLine[] = [];
if (rules.length) {
  const [light, , air, , fan] = rules;
  const LOGGED: [number, RuleSaid][] = [
    [7300, { rule: light, what: "started", ended: "only_if", condition: 0 }],
    [2400, { rule: light, what: "started", ended: "done" }],
    [2400, { rule: light, what: "set", addr: GARAGE, prop: "strip", value: true }],
    [2100, { rule: light, what: "set", addr: GARAGE, prop: "strip", value: false }],
    [1200, { rule: air, what: "started", ended: "done" }],
    [1200, { rule: air, what: "notify", text: "Open a window: the air in here is stale." }],
    [900, { rule: air, what: "started", ended: "too_soon" }],
    [60, { rule: fan, what: "started", ended: "done" }],
    [60, { rule: fan, what: "not_set", addr: "0x0000beef", prop: "power-relay", error: { code: "unknown_node", message: "no such node" } }],
  ];
  for (const [agoS, said] of LOGGED) ruleLog.push(ruleLine(agoS, said));
}

async function keepRules(next: Rule[]): Promise<void> {
  rules = next;
  await emit("rules", rules);
}

async function runRule(id: string): Promise<null> {
  const rule = rules.find((r) => r.id === id);
  if (!rule) throw { code: "no_rule", message: `no rule ${id}` };
  const said: RuleSaid[] = [{ rule, what: "started", ended: "done" }];
  for (const a of rule.then) {
    if (a.kind === "notify") said.push({ rule, what: "notify", text: a.text });
    if (a.kind === "set" && typeof a.to === "object" && "value" in a.to) {
      said.push({ rule, what: "set", addr: a.addr, prop: a.prop, value: a.to.value });
    }
  }
  for (const s of said) {
    ruleLog.push(ruleLine(0, s));
    await emit("rule-log", ruleLog.slice(-1));
  }
  return null;
}

/** What a node is asked to be, which it is after a moment (a sleeping one after its next report). */
function setProperty(addr: number, prop: string, value: unknown): { value: unknown; confirmed: boolean } {
  const n = nodes.find((n) => n.addr_num === addr);
  if (!n) throw { code: "unknown_node", message: "no such node" };
  if (params.get("set") === "fail") throw { code: "refused", refusal: "busy", message: "the gateway is busy" };
  const queue = (queue: Node["queue"]) => {
    nodes = nodes.map((x) => (x.addr_num === addr ? { ...x, queue, queued: queue.length } : x));
    void emit("nodes", nodes);
  };
  if (n.class === "sleeping") {
    queue([...n.queue.filter((q) => q.kind !== "set" || q.prop !== prop), { ref: 3, state: "queued", kind: "set", prop, value }]);
  }
  setTimeout(
    () => {
      if (n.class === "sleeping") queue([]);
      const ts = now();
      nodes = nodes.map((x) =>
        x.addr_num === addr ? { ...x, heard_ts: ts, states: { ...x.states, [prop]: { value, ts } } } : x,
      );
      void emit("node-state", { addr, prop, value, ts });
    },
    n.class === "sleeping" ? 6000 : 300,
  );
  return { value, confirmed: false };
}

const shellRecords: Record<number, ShellRecord[]> = {};
let shellSeq = 0;

function nodeShell(addr: number, line: string): { state: "pending"; id: string } {
  const id = `preview-${++shellSeq}`;
  setTimeout(() => {
    (shellRecords[addr] ??= []).push({ id, line, ...shellAnswer(line) });
    void emit("node-shell", { addr, id, done: true });
  }, 1500);
  return { state: "pending", id };
}

let g = gateway();
/** What the gateway's dongle says that it runs (`&firmware=`). */
let gatewayRuns = params.get("firmware") ?? FIRMWARE;
const l = link();
const isOnline = () => (g.state === "running" || params.get("gateway") === "remote") && l.state === "connected";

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
    api: apiState(),
    status: online
      ? {
          state: "online",
          schema: 9,
          addr: "0x00a1b2c3",
          firmware: "radio_gateway",
          firmware_version: gatewayRuns,
          session_id: 7,
          wire: "f00d",
          serial_port: g.state === "running" ? g.port : PORT,
        }
      : null,
    stats: online ? { uptime: 93784, nodes: nodes.length, uplinks: 1234, queued: 1, rssi: -101, channel: 3 } : null,
    pairing: online ? pairing : null,
    nodes,
    tables: TABLES,
    flows: f,
    rules,
    cards: [],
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

/** A node that is paired anew is in the list once. */
function paired(node: Node) {
  nodes = [...nodes.filter((n) => n.addr !== node.addr), node];
  void emit("nodes", nodes);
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
    // The first one that is not paired yet: one that was removed joins again.
    let i = 0;
    while (nodes.some((n) => n.addr_num === 0xcd34 + i)) i += 1;
    const node = newNode(0xcd34 + i, "climate", `climate:${i}`, 0);
    paired(node);
    endPairing({ joined: node.addr });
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
    if (s.stats) {
      setInterval(() => {
        const rssi = -103 + Math.round(Math.random() * 2);
        pushMqtt(mqttMessage("tower/radio/rssi", JSON.stringify({ rssi, channel: 3, ts: now() }), { qos: 0 }));
      }, 500);
    }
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
/** A Core Module r1 in its bootloader (`&r1=1`), which has a serial port once it has firmware. */
let r1Port = params.has("r1") ? "dfu:20-1" : null;
/** It leaves USB for a while as it is flashed, and is the last one to come back. */
let r1Away = false;
let r1First = true;
const r1 = (): Device[] =>
  r1Port && !r1Away
    ? [{ port: r1Port, board: "core_module_r1", usb_serial: null, gateway: false, bootloader: r1Port.startsWith("dfu:") }]
    : [];
const devices = (): Device[] =>
  params.get("devices") === "0"
    ? []
    : [
        ...[...(g.state === "asking" ? [] : [{ port: PORT, usb_serial: DONGLE }]), ...FREE_DONGLES].map((d) => ({
          ...d,
          board: "radio_dongle" as const,
          bootloader: false,
          gateway: (g.state === "running" || g.state === "flashing") && g.usb_serial === d.usb_serial,
        })),
        ...(r1First ? r1() : []),
        { port: NODE_PORT, board: "core_module", usb_serial: "hio-core-module-0002", gateway: false, bootloader: false },
        { port: BLANK_PORT, board: "core_module", usb_serial: "hio-core-module-0003", gateway: false, bootloader: false },
        ...(r1First ? [] : r1()),
      ];
const GATEWAY: Described = {
  state: "tower",
  role: "gateway",
  firmware: "radio_gateway",
  version: FIRMWARE,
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
    version: FIRMWARE,
    // The kitchen node, paired here; `&board=` breaks one of the two records.
    addr: params.get("board") === "orphan" ? "0x5a64fba2" : "0x0000ab10",
    provisioned: params.get("board") !== "lost_key",
    paired_to:
      params.get("board") === "lost_key" ? null : params.get("board") === "elsewhere" ? "0x00c0ffee" : "0x00a1b2c3",
  },
  [BLANK_PORT]: { state: "silent" },
  "dfu:20-1": { state: "bootloader" },
};
const IMAGES: FirmwareImage[] = [
  ["radio_button", 166_776],
  ["radio_climate", 168_460],
  ["radio_actuator", 193_232],
  ["radio_gateway", 145_984],
  ["radio_motion", 171_200],
  ["radio_sensor", 175_864],
  ["radio_thermostat", 191_440],
  ["blinky", 76_104],
].flatMap(([name, size]): FirmwareImage[] => {
  const image = { name: String(name), firmware: String(name), size: Number(size), modified_ms: Date.now() - 3_600_000 };
  if (name === "radio_gateway") return [{ ...image, board: "radio_dongle" }];
  const r1: FirmwareImage = { ...image, name: `${name}-r1`, board: "core_module_r1" };
  return [{ ...image, board: "core_module" }, ...(name === "radio_actuator" ? [] : [r1])];
});

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The gateway changes over to a free dongle, which has one node of its own. */
async function chooseDongle(usbSerial: string): Promise<null> {
  await sleep(300);
  const dongle = devices().find((d) => d.usb_serial === usbSerial);
  if (!dongle) throw { code: "unplugged", message: `no Radio Dongle ${usbSerial} is plugged in` };
  if (params.get("choose") === "fail") throw { code: "not_a_gateway", message: "the Radio Dongle runs other firmware" };
  settings.gateway.dongle = usbSerial;
  g = { state: "running", port: dongle.port, usb_serial: usbSerial, addr: "0x00a1b2c3" };
  nodes = [newNode(0xbe01, "climate", "greenhouse", 3)];
  const { status, stats } = snapshot();
  await emit("settings-changed", settings);
  await emit("gateway-state", g);
  await emit("gateway-status", { status, stats });
  await emit("nodes", nodes);
  return null;
}

/** A flash in about two seconds, with the steps the flasher reports; the board's console steps aside. */
async function flash(port: string, image: string): Promise<string> {
  const before = consoleState;
  const gateways = g.state === "running" && g.port === port ? g : null;
  const turn = async (state: GatewayState) => {
    g = state;
    const { status, stats } = snapshot();
    await emit("gateway-state", g);
    await emit("gateway-status", { status, stats });
  };
  if (gateways) await turn({ state: "flashing", port, usb_serial: gateways.usb_serial });
  if (before?.port === port) {
    consoleState = { ...before, link: { state: "aside", action: "flash", image } };
    await sayConsole([]);
  }
  try {
    const now = await flashNow(port, image);
    if (gateways) gatewayRuns = FIRMWARE;
    return now;
  } finally {
    if (gateways) await turn(gateways);
    if (consoleState?.port === port) {
      consoleState = { ...consoleState, link: { state: "cable" } };
      await sayConsole([]);
    }
  }
}

async function flashNow(port: string, name: string): Promise<string> {
  const { size, firmware: image } = IMAGES.find((i) => i.name === name) ?? { size: 100_000, firmware: name };
  const step = (s: object) => emit("flash-progress", { port, ...s });
  if (port === r1Port) [r1Away, r1First] = [true, false];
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
  if (port === r1Port) {
    port = r1Port = "/dev/cu.usbmodem11201";
    r1Away = false;
  }
  if (image === "blinky") {
    // It has no radio, so nothing in it answers what it is.
    described[port] = { state: "silent" };
    return port;
  }
  described[port] = image === "radio_gateway"
    ? GATEWAY
    : { state: "tower", role: "node", firmware: image, version: FIRMWARE, addr: "0x0000ee01", provisioned: false, paired_to: null };
  return port;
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
      case "get_gateway_network":
        return network;
      case "set_gateway_band":
        await sleep(900);
        return Object.assign(network, { band: a.band });
      case "get_notices":
        return "# Third-party notices\n\n- Inter, the font: OFL-1.1\n".repeat(40);
      case "save_cards":
      case "reboot_gateway":
      case "drop_queued":
      case "open_folder":
        return null;
      case "set_property":
        return setProperty(Number(a.addr), String(a.prop), a.value);
      case "node_shell":
        return nodeShell(Number(a.addr), String(a.line));
      case "get_node_shell":
        return shellRecords[Number(a.addr)] ?? [];
      case "get_history": {
        const q = a.query as { series: Series[]; from_ts: number; to_ts: number; points: number };
        await sleep(120);
        return forgotten ? q.series.map((w) => ({ ...w, before: null, points: [] })) : q.series.map((w) => valuesOf(w, q));
      }
      case "get_activity": {
        const q = a.query as { series: Series[]; from_ts: number; to_ts: number; points: number };
        return q.series.map((w) => activityOf(w, forgotten ? { ...q, to_ts: q.from_ts } : q));
      }
      case "get_events":
        return forgotten ? [] : eventsOf(a.query as EventsQuery);
      case "network_address":
        return "192.168.1.20";
      case "get_history_info":
        return forgotten ? { oldest_ts: null, bytes: 4096, values: [], events: [] } : historyInfo();
      case "forget_history":
        forgotten ||= a.addr === null;
        return null;
      case "export_history":
        await sleep(300);
        return { path: "/Users/preview/Downloads/TOWER history.csv", lines: 18_240 };
      case "export_messages":
        return { path: "/Users/preview/Downloads/TOWER messages.jsonl", lines: (a.lines as string[]).length };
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
        paired(newNode(Number(d.addr), d.firmware.replace("radio_", ""), String(a.name) || "node:0", 0));
        return d.addr;
      }
      case "save_rule": {
        const rule = a.rule as Rule;
        if (rule.id && !rules.some((r) => r.id === rule.id)) throw { code: "no_rule", message: `no rule ${rule.id}` };
        const kept = rule.id ? rule : { ...rule, id: `r-${String(Date.now()).slice(-8)}` };
        await keepRules(rule.id ? rules.map((r) => (r.id === rule.id ? kept : r)) : [...rules, kept]);
        return kept;
      }
      case "delete_rule":
        await keepRules(rules.filter((r) => r.id !== a.id));
        return null;
      case "run_rule":
        return runRule(String(a.id));
      case "get_rule_log":
        return ruleLog;
      case "get_open_at_login":
        return atLogin;
      case "set_open_at_login":
        atLogin = a.on as boolean;
        return null;
      case "notify":
        return null;
      case "get_flows_log":
        return flowsLog;
      case "flows_address":
        if (f.state !== "running") throw { code: "flows_not_running", message: "Node-RED does not run" };
        if (params.has("download"))
          void emit("download", { path: "/Users/eva/Downloads/flows.json", saved: params.get("download") === "saved" });
        return `${location.origin}/preview-flows.html?access_token=preview`;
      case "simulate":
        location.search = a.on ? "simulated=1" : "nodes=0&devices=0";
        return null;
      case "open_flows":
      case "flows_unsaved":
      case "close_window":
        return null;
      case "restart_flows":
        void startFlows();
        return null;
      case "get_api_token":
        return token;
      case "save_settings": {
        const before = settings.flows.enabled;
        const next = a.settings as Settings;
        // The window never gets a secret back.
        const kept = (secret: Secret) => (typeof secret === "string" ? secret !== "" : secret);
        for (const part of [next.broker, next.remote]) part.password = kept(part.password);
        next.broker.tls_identity_password = kept(next.broker.tls_identity_password);
        next.remote.client_identity_password = kept(next.remote.client_identity_password);
        if (next.api.token === "") token = "b7".repeat(24);
        next.api.token = true;
        Object.assign(settings, next);
        void emit("api-state", apiState());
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
