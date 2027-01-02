// The nodes of the development preview (preview.ts): what they are, and a month of what they measured and of
// what happened at them, computed rather than stored. The property tables are those of the standard apps
// (preview-tables.json, kept by a test of the Rust side).

import tables from "./preview-tables.json";
import type { Activity, EventRecord, EventsQuery, HistoryInfo, Node, PropTable, Series, ShellRecord, Values } from "./lib/types";

export const TABLES = tables as unknown as Record<string, PropTable>;

/** The `heartbeat` of every node here, in seconds. */
export const HEARTBEAT_S = 900;
const DAY = 86_400;
const now = () => Math.floor(Date.now() / 1000);

const fingerprintOf = (kind: string) => Object.keys(TABLES).find((f) => TABLES[f].kind === kind) ?? null;

/** A number from 0 to 1 that depends on `n` alone. */
function noise(n: number): number {
  const x = Math.sin(n * 12.9898) * 43758.5453;
  return x - Math.floor(x);
}

/** From -1 at four in the morning to 1 at four in the afternoon. */
function daily(ts: number): number {
  const d = new Date(ts * 1000);
  return -Math.cos(((d.getHours() + d.getMinutes() / 60 - 4) / 24) * 2 * Math.PI);
}

/** What a property of a node was at a time. */
function measured(addr: number, prop: string, ts: number): number | null {
  const seed = (addr % 17) + prop.length;
  const slow = Math.sin(ts / 40_000 + seed) + 0.5 * Math.sin(ts / 9000 + 2 * seed);
  const jitter = noise(Math.floor(ts / 300) + seed) - 0.5;
  const day = daily(ts);
  const at = (base: number, swing: number, wander: number, rough: number) => base + swing * day + wander * slow + rough * jitter;
  switch (prop) {
    case "temperature/climate":
      return at(21.6, 1.1, 0.5, 0.1);
    case "temperature/system":
      return at(addr === 0xab14 ? 8.4 : 22.3, 0.9, 0.5, 0.1);
    case "temperature/hygrometer":
      return at(21.9, 1.1, 0.5, 0.15);
    case "temperature/barometer":
      return at(22.2, 1.1, 0.5, 0.1);
    case "humidity":
      return at(44, -3, 4, 0.6);
    case "illuminance":
      return Math.max(0, at(160, 260, 40, 60));
    case "pressure":
      return at(1012, 0.6, 7, 0.1);
    case "co2":
      return Math.max(420, at(720, 190, 120, 30));
    case "tvoc":
      return Math.max(0, at(150, 90, 60, 20));
    case "count-a":
      return 1284 - Math.floor((now() - ts) / 1700);
    case "moisture":
      return at(34, -1.5, 3, 0.4);
    case "moisture-raw":
      return 6500 + 65 * (measured(addr, "moisture", ts) ?? 0);
    case "temperature/soil":
      return at(15.6, 0.8, 0.5, 0.1);
    case "temperature/probe-1":
      return at(17.2, 2.4, 0.8, 0.1);
    case "vibration":
      return Math.sin(ts / 2600 + seed) > 0.8 ? 1.2 + jitter / 2 : 0.03;
    case "setpoint":
      return new Date(ts * 1000).getHours() >= 6 && new Date(ts * 1000).getHours() < 22 ? 21.5 : 18;
    case "demand":
    case "power-relay":
      return Math.sin(ts / 3100 + seed) > 0.25 ? 1 : 0;
    case "radio/signal":
      return at(-58 - (addr % 7) * 7, 0, 2.5, 7);
    case "radio/noise":
      return at(-104, 3, 2, 9);
    default:
      return null;
  }
}

/** The properties that are fitted: the climate node has no CO2 sensor's thermometer, for one. */
const CONTROLS: Record<string, unknown> = {
  "power-relay": true,
  strip: true,
  "strip-effect": "rainbow",
  "strip-brightness": 60,
  "strip-color": "#ff7a00",
  "strip-speed": 100,
  setpoint: 21.5,
  mode: "auto",
};

export function newNode(num: number, kind: string, name: string | null, silentS: number): Node {
  const heard = now() - silentS;
  const fingerprint = fingerprintOf(kind);
  const table = fingerprint ? TABLES[fingerprint] : null;
  const states: Node["states"] = {};
  for (const p of table?.props ?? []) {
    const value = measured(num, p.name, heard);
    if (p.access === "setting") states[p.name] = { value: p.default, ts: heard };
    else if (p.access === "state" && value !== null) {
      states[p.name] = { value: p.type === "bool" ? value > 0 : Number(value.toFixed(p.decimals ?? 0)), ts: heard };
    } else if (p.access === "control" && p.name in CONTROLS) states[p.name] = { value: CONTROLS[p.name], ts: heard };
  }
  return {
    addr: `0x${num.toString(16).padStart(8, "0")}`,
    addr_num: num,
    name,
    kind,
    table: fingerprint,
    class: table?.class ?? "sleeping",
    last_seen: heard,
    health: silentS <= 2 * HEARTBEAT_S ? "good" : silentS <= 4 * HEARTBEAT_S ? "late" : "lost",
    rssi: -58 - (num % 7) * 7,
    uplinks: 4200 + (num % 13) * 177,
    queued: 0,
    renewing: false,
    queue: [],
    states,
    heard_ts: heard,
  };
}

const waiting = (node: Node): Node => ({
  ...node,
  queued: 1,
  queue: [{ ref: 1, state: "queued", kind: "set", prop: "setpoint", value: 22 }],
});

/** A Sensor Module with a water meter on one terminal, and a Soil Sensor and a thermometer on the other. */
const metering = (node: Node): Node => ({
  ...node,
  states: {
    ...node.states,
    "input-a": { value: "pulse", ts: node.heard_ts ?? 0 },
    "count-a": { value: 1284, ts: node.heard_ts ?? 0 },
  },
});

export const ALL_NODES: Node[] = [
  newNode(0xab10, "button", "kitchen", 3),
  newNode(0xab11, "climate", "living room", 140),
  waiting(newNode(0xab12, "thermostat", "bedroom", 25)),
  newNode(0xab13, "motion", "hallway", 2400),
  newNode(0xab14, "actuator", "garage", 40),
  newNode(0xab15, "climate", null, 9000),
  metering(newNode(0xab16, "sensor", "garden", 30)),
];

/** The history of a property, in `points` stretches. */
export function valuesOf(
  { addr, prop }: Series,
  { from_ts, to_ts, points }: { from_ts: number; to_ts: number; points: number },
): Values {
  const silent = ALL_NODES.find((n) => n.addr_num === addr)?.heard_ts ?? now();
  const step = Math.max((to_ts - from_ts) / points, 300);
  const all: Values["points"] = [];
  let last = measured(addr, prop, from_ts - 1);
  const switched = prop === "demand" || prop === "power-relay";
  const before = last;
  for (let ts = Math.ceil(from_ts / step) * step; ts < to_ts && ts <= silent; ts += step) {
    const value = measured(addr, prop, ts);
    if (value === null || (switched && value === last)) continue;
    last = value;
    const spread = switched || step <= 300 ? 0 : Math.abs(value) * 0.008 * (1 + noise(ts));
    all.push([ts, value, value - spread, value + spread]);
  }
  return { addr, prop, before, points: all };
}

const MONTH = 30;
/** What happened at the nodes in the last month, the newest first. */
const EVENTS: EventRecord[] = Array.from({ length: 24 * MONTH }, (_, hour) => hour)
  .flatMap((hour) => {
    const at = now() - hour * 3600 - Math.floor(noise(hour) * 1800);
    const out: Omit<EventRecord, "id" | "counter">[] = [];
    const awake = daily(at) > -0.6;
    for (let i = 0; awake && i < noise(hour + 2) * 7; i++) {
      out.push({ addr: 0xab13, prop: "motion", value: 1 + Math.floor(noise(hour + i) * 4), count: 1, ts: at - i * 290 });
    }
    if (awake && noise(hour + 3) > 0.5) {
      out.push({ addr: 0xab10, prop: "button", value: noise(hour + 5) > 0.8 ? "hold" : "click", count: 1 + Math.floor(noise(hour + 9) * 2), ts: at - 240 });
    }
    if (noise(hour + 11) > 0.97) out.push({ addr: 0xab11, prop: "tilt", value: 1 + Math.floor(noise(hour) * 6), count: 1, ts: at - 400 });
    return out;
  })
  .filter((e) => e.ts <= (ALL_NODES.find((n) => n.addr_num === e.addr)?.heard_ts ?? 0))
  .sort((a, b) => b.ts - a.ts)
  .map((e, i, all) => ({ ...e, id: all.length - i, counter: all.length - i }));

export function activityOf(
  { addr, prop }: Series,
  { from_ts, to_ts, points }: { from_ts: number; to_ts: number; points: number },
): Activity {
  const stretch = Math.max(1, Math.ceil((to_ts - from_ts) / points));
  const counts = new Map<number, number>();
  for (const e of EVENTS) {
    if (e.addr !== addr || e.prop !== prop || e.ts < from_ts || e.ts >= to_ts) continue;
    const begin = from_ts + Math.floor((e.ts - from_ts) / stretch) * stretch;
    counts.set(begin, (counts.get(begin) ?? 0) + 1);
  }
  return { addr, prop, stretch, counts: [...counts].sort((a, b) => a[0] - b[0]) };
}

export function eventsOf(q: EventsQuery): EventRecord[] {
  return EVENTS.filter(
    (e) =>
      (q.addrs == null || q.addrs.includes(e.addr)) &&
      (q.prop == null || e.prop === q.prop) &&
      (q.from_ts == null || e.ts >= q.from_ts) &&
      (q.to_ts == null || e.ts < q.to_ts) &&
      (q.before == null || e.id < q.before),
  ).slice(0, q.limit);
}

export function historyInfo(): HistoryInfo {
  const values = ALL_NODES.flatMap((n) =>
    (n.table ? TABLES[n.table].props : [])
      .filter((p) => p.access !== "setting" && p.access !== "event" && p.type !== "enum" && n.states[p.name])
      .map((p) => ({ addr: n.addr_num, prop: p.name }))
      .concat({ addr: n.addr_num, prop: "radio/signal" }),
  );
  return {
    oldest_ts: now() - MONTH * DAY,
    bytes: 6_400_000,
    values,
    events: [
      { addr: 0xab10, prop: "button" },
      { addr: 0xab11, prop: "tilt" },
      { addr: 0xab13, prop: "motion" },
    ],
  };
}

/** A node's shell, as far as the preview knows it. */
export function shellAnswer(line: string): Pick<ShellRecord, "answer" | "error"> {
  const texts: Record<string, string> = {
    help: "system reboot\nsystem status\nsystem settings print\nsystem settings set <name>=<value>",
    "system status": "firmware: radio_climate v1.2.0\nsession: 41\nuptime: 3d 04:12:55\nmcu: STM32L083CZ, 32 MHz",
    "system settings print": "heartbeat=900\nsample-period=60\ntemperature-delta=0.50\nled=on",
  };
  const text = texts[line];
  return text === undefined
    ? { answer: { text: "", error: { code: "not_found", message: "no such command" }, truncated: false }, error: null }
    : { answer: { text, truncated: false }, error: null };
}
