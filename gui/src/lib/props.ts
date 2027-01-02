// What a node's properties are to a person (docs/gui/design.md, *Values and controls*): their names,
// their values as text, their order, their icons. All of it follows from the node's own property table,
// so an app of one's own is shown like a standard one; the texts for the known names are in the
// dictionaries. Pure, unit-tested.

import { ago } from "./format";
import { fill, i18n, plural, type Messages } from "./i18n/index.svelte";
import type { IconName } from "./icons";
import type { EventSample, Node, Prop, PropTable } from "./types";

/** What a person looks for first, when a node has it: what only some nodes have, then the climate. */
const FIRST = [
  "count-a",
  "count-b",
  "contact-a",
  "contact-b",
  "flood-a",
  "flood-b",
  "moisture",
  "vibration",
  "temperature",
  "humidity",
  "co2",
  "tvoc",
  "illuminance",
  "pressure",
  "setpoint",
  "mode",
  "demand",
];

const ICONS: Record<string, IconName> = {
  temperature: "thermometer",
  humidity: "droplet",
  co2: "cloud",
  tvoc: "wind",
  illuminance: "sun",
  pressure: "gauge",
  demand: "flame",
  setpoint: "thermometer",
  "power-relay": "power",
  "signal-relay": "power",
  strip: "bulb",
  "strip-effect": "palette",
  "strip-color": "palette",
  button: "button",
  motion: "steps",
  tilt: "box",
  "count-a": "gauge",
  "count-b": "gauge",
  moisture: "droplet",
  "moisture-raw": "droplet",
  "flood-a": "droplet",
  "flood-b": "droplet",
  radio: "radio",
};

/** The colour of a quantity wherever it is alone: its icon, its line. */
const COLORS: Record<string, string> = {
  temperature: "--c2",
  setpoint: "--c2",
  humidity: "--c1",
  moisture: "--c1",
  co2: "--c3",
  tvoc: "--c6",
  illuminance: "--c4",
  pressure: "--c7",
  demand: "--c5",
  radio: "--text-2",
};

const KIND_ICONS: Record<string, IconName> = {
  button: "button",
  climate: "thermometer",
  motion: "steps",
  sensor: "gauge",
  actuator: "power",
  thermostat: "flame",
  gateway: "radio",
};

export function kindIcon(kind: string | null): IconName {
  return (kind && KIND_ICONS[kind]) || "nodes";
}

/** What a node is, in a word or two. */
export function kindName(m: Messages, kind: string | null): string {
  if (!kind) return m.kinds.unknown;
  return m.kinds[kind as keyof Messages["kinds"]] ?? humanized(kind);
}

/** The quantity of a property: `temperature` of `temperature/climate`. */
export function quantity(name: string): string {
  return name.split("/")[0];
}

export function propIcon(name: string): IconName {
  return ICONS[name] ?? ICONS[quantity(name)] ?? "activity";
}

export function propColor(name: string): string {
  return `var(${COLORS[quantity(name)] ?? "--c1"})`;
}

/** `sample-period` is "Sample period", for a name that no dictionary has. */
function humanized(name: string): string {
  const words = name.replaceAll("-", " ");
  return words.charAt(0).toUpperCase() + words.slice(1);
}

/** What a property is called. A reading of several (`temperature/barometer`) says which one it is. */
export function propName(m: Messages, name: string): string {
  const known = m.props.names[name];
  if (known) return known;
  const [group, member] = name.split("/");
  const label = m.props.names[group] ?? humanized(group);
  return member ? `${label} (${member.replaceAll("-", " ")})` : label;
}

/** What the main reading of a quantity is called: "Temperature", whichever sensor it comes from. */
export function quantityName(m: Messages, name: string): string {
  return propName(m, quantity(name));
}

/** What a setting does, where its name does not say it all. */
export function propHint(m: Messages, name: string): string | undefined {
  return m.props.hints[name];
}

/** What a node has of its table: a sensor or a relay that is not fitted says nothing. */
export function fitted(table: PropTable, states: Node["states"]): PropTable {
  const has = (p: Prop) => p.name in states || (p.access !== "state" && p.access !== "control");
  return { ...table, props: table.props.filter(has) };
}

/** The properties of a node by what a person does with them, each list in the order to show it. */
export interface Grouped {
  /** What it measures. */
  values: Prop[];
  /** The same quantity from other sensors, for comparing. */
  others: Prop[];
  controls: Prop[];
  events: Prop[];
  settings: Prop[];
}

/** Whether a number is there to be read and drawn. */
export const isReading = (p: Pick<Prop, "name" | "access">) => p.access === "state" || isMeter(p);

/** A meter's count is a reading, which is set once, to what the meter shows: that is with the settings. */
const isMeter = (p: Pick<Prop, "name" | "access">) => p.access === "control" && /^count-/.test(p.name);

/** What a reading was made of, for who wants to calibrate its sensor. */
const RAW = /-raw$/;

export function grouped(table: PropTable): Grouped {
  const of = (...access: Prop["access"][]) => table.props.filter((p) => access.includes(p.access) && !isMeter(p));
  const meters = table.props.filter(isMeter);
  const states = [...meters, ...of("state")];
  // One reading of each quantity: the app's own sensor before the Core Module's.
  const main = new Map<string, Prop>();
  for (const p of states.filter((s) => !RAW.test(s.name))) {
    const q = quantity(p.name);
    const now = main.get(q);
    if (!now || now.name.endsWith("/system")) main.set(q, p);
  }
  const values = [...main.values()].sort((a, b) => rank(a) - rank(b));
  return {
    values,
    others: states.filter((p) => !values.includes(p)),
    controls: of("control"),
    events: of("event"),
    settings: [...meters, ...of("setting", "local_setting")],
  };
}

/** Where a property stands among those a person looks for. */
export function rank(p: Pick<Prop, "name">): number {
  const i = FIRST.indexOf(quantity(p.name));
  return i < 0 ? FIRST.length : i;
}

const SETTING_GROUPS = [
  // What only this application has, and what this version does not know, comes first.
  { key: "app", has: () => false },
  { key: "measuring", has: (name: string) => /^heartbeat$|-period$|-delta$/.test(name) },
  { key: "movement", has: (name: string) => /^(tilt|motion|vibration)-/.test(name) },
  { key: "button", has: (name: string) => /^report-|^(hold-time|click-timeout)$/.test(name) },
  { key: "device", has: (name: string) => /^(led|band)$/.test(name) },
] as const;

export interface SettingGroup {
  key: (typeof SETTING_GROUPS)[number]["key"];
  props: Prop[];
}

/** The settings by what they are about, without the groups that have none. */
export function settingGroups(settings: Prop[]): SettingGroup[] {
  const keyOf = (p: Prop) => SETTING_GROUPS.find((g) => g.has(p.name))?.key ?? "app";
  return SETTING_GROUPS.map(({ key }) => ({ key, props: settings.filter((p) => keyOf(p) === key) })).filter(
    (g) => g.props.length,
  );
}

/**
 * How long a node may say nothing before its line breaks (seconds), in a chart of `points` points over
 * `span`: two of its full reports and a half.
 */
export function breaksAfter(node: Pick<Node, "states">, span: number, points: number): number {
  const heartbeat = node.states.heartbeat?.value;
  return 2.5 * Math.max(typeof heartbeat === "number" ? heartbeat : 900, span / points);
}

/** Units of large numbers, which need no ".0" behind a small one. */
const WHOLE = new Set(["lx", "ppm", "ppb", "hPa"]);

/** A value of a property as a person reads it: the text, and its unit apart. */
export interface Shown {
  text: string;
  unit: string;
}

/** How many decimals of a number are shown where it is not asked for exactly. */
export function decimalsOf(prop: Prop, value: number): number {
  return Math.min(prop.decimals ?? 0, Math.abs(value) >= 100 ? 0 : 1);
}

/**
 * A value as text. `exact`: every decimal it has (a field, a tooltip); otherwise a measured number is as
 * long as it is useful, 21.4 °C and 412 lx.
 */
export function shown(m: Messages, prop: Prop, value: unknown, exact = false): Shown {
  const unit = prop.unit ?? "";
  if (value === null || value === undefined) return { text: "-", unit: "" };
  if (prop.type === "bool") return { text: boolWords(m, prop.name)[value ? "yes" : "no"], unit: "" };
  if (typeof value === "number") {
    const decimals = exact ? (prop.decimals ?? 0) : decimalsOf(prop, value);
    return { text: number(value, decimals, exact || WHOLE.has(unit) ? 0 : decimals), unit };
  }
  if (prop.type === "enum") return { text: enumName(m, prop.name, String(value)), unit: "" };
  return { text: String(value), unit: "" };
}

/** What a property that is either one or the other is called then: "On" and "Off". */
export function boolWords(m: Messages, name: string): { yes: string; no: string } {
  return m.props.bools[name] ?? m.props.bools.any;
}

/** A value as one text, with its unit. */
export function shownText(m: Messages, prop: Prop, value: unknown, exact = false): string {
  const { text, unit } = shown(m, prop, value, exact);
  return unit ? `${text} ${unit}` : text;
}

/** A number in the language of the app. */
export function number(value: number, max = 0, min = 0): string {
  return value.toLocaleString(i18n.locale, { minimumFractionDigits: min, maximumFractionDigits: max });
}

/** A name of an enumeration, in words. */
export function enumName(m: Messages, prop: string, name: string): string {
  return m.props.values[prop]?.[name] ?? m.props.values.any[name] ?? humanized(name);
}

/** 900 s as "15 minutes", where the seconds alone say little; `null` for what is no long time. */
export function asDuration(m: Messages, prop: Prop, value: unknown): string | null {
  if (typeof value !== "number" || prop.unit !== "s" || value < 120) return null;
  const hours = value / 3600;
  const [texts, n] = hours >= 2 ? [m.units.hours, hours] : [m.units.minutes, value / 60];
  return plural(texts, Math.round(n * 10) / 10);
}

/** What happened, as a person says it: "Button held", "Motion, 4 times". */
export function eventText(m: Messages, prop: string, value: unknown): string {
  const known = m.props.events[prop];
  const text = known?.[String(value)] ?? (typeof value === "number" ? known?.n : undefined);
  if (text) return fill(text, { n: String(value) });
  return `${propName(m, prop)}: ${typeof value === "string" ? humanized(value) : String(value)}`;
}

/** The event that a node is there for: the button of a push button, the motion of a motion detector. */
export function mainEvent(table: PropTable): Prop | undefined {
  return table.props.find((p) => p.access === "event" && p.name === table.kind);
}

/** The step of a number's field and slider. */
export function stepOf(prop: Prop): number {
  return 10 ** -(prop.decimals ?? 0);
}

/** How strong a signal is, 1 to 4 bars: at -110 dBm a packet may just be lost. */
export function bars(rssi: number | null): 0 | 1 | 2 | 3 | 4 {
  if (rssi === null) return 0;
  if (rssi >= -70) return 4;
  if (rssi >= -85) return 3;
  return rssi >= -100 ? 2 : 1;
}

/** What a node is called everywhere: its name, or what it is until it has one. */
export function nodeName(m: Messages, node: Pick<Node, "name" | "kind">): string {
  return node.name ?? kindName(m, node.kind);
}

/** How many nodes there are, and how many of them are well: "5 nodes, 3 reporting, 1 not heard yet". */
export function countText(m: Messages, nodes: Pick<Node, "health">[], online: boolean): string | undefined {
  if (!nodes.length) return undefined;
  // Without the gateway nobody hears whether they report.
  if (!online) return plural(m.nodes.count, nodes.length);
  const good = nodes.filter((n) => n.health === "good").length;
  const waiting = nodes.filter((n) => n.health === "unknown").length;
  let text = waiting ? m.nodes.waiting : m.nodes.summary;
  if (good === nodes.length) text = m.nodes.allGood;
  if (waiting === nodes.length) text = m.nodes.allWaiting;
  return fill(text, { count: plural(m.nodes.count, nodes.length), good, waiting });
}

/** A node's state of health as a sentence: when it was heard, and what is wrong. */
export function healthText(m: Messages, node: Pick<Node, "health" | "heard_ts">, nowMs: number): string {
  const heard = node.heard_ts === null ? m.nodes.neverHeard : fill(m.nodes.heard, { when: ago(m, node.heard_ts, nowMs) });
  if (node.health === "late") return `${m.nodes.health.late} · ${heard}`;
  if (node.health === "lost") return `${m.nodes.health.lost} · ${heard}`;
  return heard;
}

/** The nodes in the order of their names, as `locale` has it. */
export function byName(m: Messages, nodes: Node[], locale: string): Node[] {
  return [...nodes].sort((a, b) => nodeName(m, a).localeCompare(nodeName(m, b), locale) || a.addr_num - b.addr_num);
}

/** The newest events of a node first, without one that came twice. */
export function newestFirst<E extends EventSample>(events: E[]): E[] {
  const seen = new Set<string>();
  return [...events]
    .sort((a, b) => b.ts - a.ts || b.counter - a.counter)
    .filter((e) => {
      const key = `${e.addr}/${e.prop}/${e.counter}/${e.ts}`;
      return seen.has(key) ? false : (seen.add(key), true);
    });
}
