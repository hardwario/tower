// Rules as the app shows and makes them (docs/gui/design.md, *Rules*): what one says in words, what a new one
// begins with, and a few ideas made of the nodes that are here. What a rule does is decided in the service
// (`crates/rules`). Pure, unit-tested.

import { shortAddr } from "./format";
import { fill, i18n, type Messages } from "./i18n/index.svelte";
import type { IconName } from "./icons";
import { eventText, fitted, grouped, nodeName, propIcon, propName, quantity, shownText } from "./props";
import type {
  Action,
  Comparison,
  Condition,
  Node,
  Prop,
  PropRef,
  PropTable,
  Rule,
  RuleValue,
  TimeOfDay,
  Trigger,
} from "./types";

/** The nodes and what they can do; `live` is one. */
export interface Network {
  nodes: Node[];
  tables: Record<string, PropTable>;
}

export const EVERY_DAY = 0x7f;
const WEEKDAYS = 0x1f;
const WEEKEND = 0x60;
/** How long the light of a fresh rule stays on after the last motion. */
const LIGHT_MS = 5 * 60_000;

/** Where a new comparison begins, by quantity, and how far back the value goes before it can come again. */
const LIMITS: Record<string, { value: number; slack: number }> = {
  temperature: { value: 26, slack: 0.5 },
  humidity: { value: 65, slack: 2 },
  co2: { value: 1200, slack: 100 },
  tvoc: { value: 600, slack: 50 },
  illuminance: { value: 50, slack: 10 },
  pressure: { value: 1000, slack: 1 },
  moisture: { value: 20, slack: 2 },
  vibration: { value: 0.5, slack: 0.1 },
  setpoint: { value: 21, slack: 0 },
};

export function nodeAt(net: Network, addr: string): Node | undefined {
  return net.nodes.find((n) => n.addr === addr);
}

/** What a node has to offer to a rule. */
export function tableAt(net: Network, addr: string): PropTable | undefined {
  const node = nodeAt(net, addr);
  const table = node?.table && net.tables[node.table];
  return table ? fitted(table, node.states) : undefined;
}

/** What a rule is about; a sensor that was unplugged since is still known. */
export function propAt(net: Network, { addr, prop }: PropRef): Prop | undefined {
  const table = nodeAt(net, addr)?.table;
  return table ? net.tables[table]?.props.find((p) => p.name === prop) : undefined;
}

/** What a node can start a rule with: what happens at it, and the values that say something. */
export function watched(table: PropTable | undefined): { events: Prop[]; values: Prop[] } {
  if (!table) return { events: [], values: [] };
  const { events, values, others, controls } = grouped(table);
  // Its own kind of event first: the motion of a motion detector.
  const main = (p: Prop) => (p.name === table.kind ? 0 : 1);
  return { events: [...events].sort((a, b) => main(a) - main(b)), values: [...values, ...controls, ...others] };
}

/** What a rule can set at a node. */
export function settable(table: PropTable | undefined): Prop[] {
  return table ? grouped(table).controls : [];
}

/** Whether a node has a part in a rule. */
export function mentions(rule: Rule, addr: string): boolean {
  return [rule.when, ...rule.only_if, ...rule.then].some((part) => "addr" in part && part.addr === addr);
}

// In words.

/** A part of a rule as a person reads it. */
export interface Said {
  icon: IconName;
  /** The node it is about. */
  node?: string;
  /** That node is not here any more. */
  gone?: boolean;
  text: string;
}

export function asText({ node, text }: Said): string {
  return node === undefined ? text : `${node}: ${text}`;
}

/** 300 000 ms is "5 min": a whole number of the largest unit that gives one. */
export function lasting(ms: number): string {
  const { n, unit } = inUnit(ms);
  return `${n.toLocaleString(i18n.locale)} ${unit}`;
}

export const UNITS = { s: 1000, min: 60_000, h: 3_600_000 } as const;
export type Unit = keyof typeof UNITS;

export function inUnit(ms: number): { n: number; unit: Unit } {
  const unit = (["h", "min"] as const).find((u) => ms > 0 && ms % UNITS[u] === 0) ?? "s";
  return { n: ms / UNITS[unit], unit };
}

/** What was typed into a number's field: none is 0, and no less than `min`. The field then says what was taken. */
export function typed(field: Pick<HTMLInputElement, "value" | "valueAsNumber">, min = -Infinity): number {
  const n = Math.max(min, field.valueAsNumber || 0);
  field.value = String(n);
  return n;
}

function timeText({ hour, minute }: TimeOfDay): string {
  return new Date(2024, 0, 1, hour, minute).toLocaleTimeString(i18n.locale, { hour: "numeric", minute: "2-digit" });
}

/** The days of the week from Monday: "Mo" and "Monday". */
export function weekdays(): { short: string; long: string }[] {
  // The first of January 2024 was a Monday.
  const name = (day: number, weekday: "short" | "long") =>
    new Date(2024, 0, 1 + day).toLocaleDateString(i18n.locale, { weekday });
  return [0, 1, 2, 3, 4, 5, 6].map((day) => ({ short: name(day, "short"), long: name(day, "long") }));
}

export function daysText(m: Messages, days: number): string {
  if (days === EVERY_DAY) return m.rules.days.every;
  if (days === WEEKDAYS) return m.rules.days.weekdays;
  if (days === WEEKEND) return m.rules.days.weekend;
  return weekdays()
    .filter((_, day) => days & (1 << day))
    .map((d) => d.short)
    .join(", ");
}

/** A value of a property that the node may not have any more. */
function valueText(m: Messages, prop: Prop | undefined, value: RuleValue): string {
  if (prop) return shownText(m, prop, value, true);
  return typeof value === "boolean" ? (value ? m.props.bools.any.yes : m.props.bools.any.no) : String(value);
}

function about(m: Messages, net: Network, addr: string): Pick<Said, "node" | "gone"> {
  const node = nodeAt(net, addr);
  return node ? { node: nodeName(m, node) } : { node: shortAddr(addr), gone: true };
}

function compared(m: Messages, net: Network, is: Comparison): Said {
  const value = valueText(m, propAt(net, is), is.value);
  return {
    icon: propIcon(is.prop),
    ...about(m, net, is.addr),
    text: fill(m.rules.ops[is.op], { prop: propName(m, is.prop), value }),
  };
}

export function whenSaid(m: Messages, net: Network, when: Trigger): Said {
  switch (when.kind) {
    case "time":
      return { icon: "timer", text: `${timeText(when.at)}, ${daysText(m, when.days)}` };
    case "silent":
      return { icon: "radio", ...about(m, net, when.addr), text: m.rules.silent };
    case "changes":
      return {
        icon: propIcon(when.prop),
        ...about(m, net, when.addr),
        text: fill(m.rules.changes, { prop: propName(m, when.prop) }),
      };
    case "becomes": {
      const said = compared(m, net, when);
      if (!when.for_ms) return said;
      return { ...said, text: fill(m.rules.stays, { what: said.text, time: lasting(when.for_ms) }) };
    }
    case "event": {
      const what = when.value === null ? propName(m, when.prop) : eventText(m, when.prop, when.value);
      const often = { what, n: when.times, time: lasting(when.within_ms) };
      return {
        icon: propIcon(when.prop),
        ...about(m, net, when.addr),
        text: when.times > 1 ? fill(m.rules.often, often) : what,
      };
    }
  }
}

export function ifSaid(m: Messages, net: Network, condition: Condition): Said {
  if (condition.kind === "value") return compared(m, net, condition);
  const between = fill(m.rules.between, { from: timeText(condition.from), to: timeText(condition.to) });
  return {
    icon: "timer",
    text: condition.days === EVERY_DAY ? between : `${between}, ${daysText(m, condition.days)}`,
  };
}

export function thenSaid(m: Messages, net: Network, action: Action): Said {
  switch (action.kind) {
    case "wait":
      return { icon: "timer", text: fill(m.rules.waits, { time: lasting(action.ms) }) };
    case "notify":
      return { icon: "bell", text: action.text || m.rules.tell };
    case "set": {
      const prop = propAt(net, action);
      const name = propName(m, action.prop);
      const said = { icon: propIcon(action.prop), ...about(m, net, action.addr) };
      if (action.to === "toggle") return { ...said, text: fill(m.rules.toggles, { prop: name }) };
      if ("value" in action.to) {
        return { ...said, text: fill(m.rules.ops.is, { prop: name, value: valueText(m, prop, action.to.value) }) };
      }
      const { add } = action.to;
      const value = valueText(m, prop, Math.abs(add));
      return { ...said, text: fill(add < 0 ? m.rules.less : m.rules.more, { prop: name, value }) };
    }
  }
}

/** What a rule is called: its name, or what it does in short. */
export function ruleName(m: Messages, net: Network, rule: Pick<Rule, "name" | "when" | "then">): string {
  if (rule.name) return rule.name;
  const does = rule.then.find((a) => a.kind !== "wait");
  const when = asText(whenSaid(m, net, rule.when));
  return does ? `${when} → ${asText(thenSaid(m, net, does))}` : when;
}

/** What to tell the user when a rule says so without words of its own: what happened, with the value it had. */
export function happened(m: Messages, net: Network, when: Trigger, value: RuleValue | undefined): string {
  const said = whenSaid(m, net, when);
  const prop = when.kind === "becomes" || when.kind === "changes" ? propAt(net, when) : undefined;
  if (!prop || value === undefined) return asText(said);
  const text = fill(m.rules.ops.is, { prop: propName(m, prop.name), value: shownText(m, prop, value) });
  return asText({ ...said, text });
}

// Made anew.

/** `prop` of a node compared with what a person would most likely compare it with. */
export function comparisonOf(addr: string, prop: Prop): Comparison {
  const ref = { addr, prop: prop.name };
  if (prop.type === "bool") return { ...ref, op: "is", value: true };
  if (prop.type === "enum") return { ...ref, op: "is", value: prop.names?.[0] ?? "" };
  if (prop.type === "color") return { ...ref, op: "is", value: "#ffffff" };
  return { ...ref, op: "above", value: LIMITS[quantity(prop.name)]?.value ?? prop.min ?? 0 };
}

/** What starts a rule about `prop` of a node. */
export function triggerOf(addr: string, prop: Prop): Trigger {
  if (prop.access === "event") {
    const value = prop.names?.includes("click") ? "click" : (prop.names?.[0] ?? null);
    return { kind: "event", addr, prop: prop.name, value, times: 1, within_ms: 0 };
  }
  const slack = prop.type === "number" ? (LIMITS[quantity(prop.name)]?.slack ?? 0) : 0;
  return { kind: "becomes", ...comparisonOf(addr, prop), slack, for_ms: 0 };
}

/** What a rule does with `prop` of a node. */
export function actionOf(addr: string, prop: Prop): Action {
  const { value } = comparisonOf(addr, prop);
  return { kind: "set", addr, prop: prop.name, to: { value } };
}

const clock = (hour: number): TimeOfDay => ({ hour, minute: 0 });

export function timeTrigger(hour = 18): Trigger {
  return { kind: "time", at: clock(hour), days: EVERY_DAY };
}

export function timeCondition(): Condition {
  return { kind: "time", from: clock(18), to: clock(22), days: EVERY_DAY };
}

/** The first node that can start a rule, and what with. */
function firstTrigger(net: Network): Trigger {
  for (const node of net.nodes) {
    const { events, values } = watched(tableAt(net, node.addr));
    const prop = node.kind === events[0]?.name ? events[0] : (values[0] ?? events[0]);
    if (prop) return triggerOf(node.addr, prop);
  }
  return timeTrigger();
}

/** A value to begin a condition with: what a node is there to measure, rather than how warm its board is. */
export function firstCondition(net: Network): Condition | undefined {
  const all = net.nodes.flatMap(({ addr }) => watched(tableAt(net, addr)).values.slice(0, 1).map((prop) => ({ addr, prop })));
  const first = all.find(({ prop }) => !prop.name.endsWith("/system")) ?? all[0];
  return first && { kind: "value", ...comparisonOf(first.addr, first.prop) };
}

/** Something to set, at the first node that has it. */
export function firstAction(net: Network): Action | undefined {
  for (const node of net.nodes) {
    const prop = settable(tableAt(net, node.addr))[0];
    if (prop) return actionOf(node.addr, prop);
  }
  return undefined;
}

/** `about` a node: it does something when it can be told to, otherwise it starts the rule. What should happen is
 * not guessed from the rest: nobody asked for it. */
export function newRule(net: Network, about?: string): Rule {
  const mine = net.nodes.filter((n) => n.addr === about);
  const others = net.nodes.filter((n) => n.addr !== about);
  const does = firstAction({ tables: net.tables, nodes: mine });
  return {
    id: "",
    name: "",
    enabled: true,
    when: firstTrigger({ tables: net.tables, nodes: does ? others : [...mine, ...others] }),
    only_if: [],
    then: does ? [does] : [],
    pause_ms: 0,
  };
}

export type Idea = keyof Messages["rules"]["ideas"];

/** Rules that make sense with these nodes, ready to keep. */
export function ideas(m: Messages, net: Network): { key: Idea; icon: IconName; rule: Rule }[] {
  const having = (fits: (p: Prop, table: PropTable) => boolean) => {
    for (const { addr } of net.nodes) {
      const table = tableAt(net, addr);
      const prop = table?.props.find((p) => fits(p, table));
      if (prop) return { addr, prop };
    }
    return undefined;
  };
  const control = (...names: string[]) =>
    names.map((name) => having((p) => p.access === "control" && p.name === name)).find((found) => found);
  const made = (key: Idea, icon: IconName, rule: Partial<Rule> & Pick<Rule, "when" | "then">) => ({
    key,
    icon,
    rule: { id: "", name: m.rules.ideas[key].title, enabled: true, only_if: [], pause_ms: 0, ...rule },
  });

  const button = having((p, table) => p.name === "button" && table.kind === "button");
  const motion = having((p) => p.name === "motion" && p.access === "event");
  const co2 = having((p) => p.name === "co2" && p.access === "state");
  const warm = having((p) => p.name === "temperature/climate" && p.access === "state");
  const light = control("strip", "power-relay");
  const socket = control("power-relay", "strip");
  const setpoint = control("setpoint");
  const all = [
    button &&
      socket &&
      made("switch", "button", {
        when: triggerOf(button.addr, button.prop),
        then: [{ kind: "set", addr: socket.addr, prop: socket.prop.name, to: "toggle" }],
      }),
    motion &&
      light &&
      made("light", "bulb", {
        when: triggerOf(motion.addr, motion.prop),
        then: [
          { kind: "set", addr: light.addr, prop: light.prop.name, to: { value: true } },
          { kind: "wait", ms: LIGHT_MS },
          { kind: "set", addr: light.addr, prop: light.prop.name, to: { value: false } },
        ],
      }),
    co2 &&
      made("air", "cloud", {
        when: triggerOf(co2.addr, co2.prop),
        then: [{ kind: "notify", text: m.rules.ideas.air.says ?? "" }],
      }),
    setpoint &&
      made("night", "moon", {
        when: timeTrigger(22),
        then: [{ kind: "set", addr: setpoint.addr, prop: setpoint.prop.name, to: { value: 18 } }],
      }),
    motion &&
      !light &&
      made("visit", "steps", {
        when: triggerOf(motion.addr, motion.prop),
        then: [{ kind: "notify", text: "" }],
        pause_ms: 10 * 60_000,
      }),
    warm &&
      made("warm", "thermometer", {
        when: triggerOf(warm.addr, warm.prop),
        then: [{ kind: "notify", text: "" }],
      }),
  ];
  return all.filter((idea) => !!idea).slice(0, 4);
}

/** Why a rule cannot be kept as it is, for its form. */
export function problemOf(rule: Rule): "days" | "nothing" | "number" | null {
  const days = [rule.when, ...rule.only_if].filter((part) => part.kind === "time").map((part) => part.days);
  if (days.includes(0)) return "days";
  if (rule.then.every((a) => a.kind === "wait")) return "nothing";
  const numbers = [
    rule.pause_ms,
    ...(rule.when.kind === "becomes" ? [rule.when.value, rule.when.slack, rule.when.for_ms] : []),
    ...rule.only_if.map((c) => (c.kind === "value" ? c.value : 0)),
    ...rule.then.map((a) => (a.kind === "wait" ? a.ms : 0)),
  ];
  return numbers.some((n) => typeof n === "number" && !Number.isFinite(n)) ? "number" : null;
}
