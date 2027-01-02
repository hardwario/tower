// What other programs need to know to use a node over MQTT (docs/cli/mqtt-api.md): its topics, which follow
// from the node's property table. Pure, unit-tested.

import type { Node, Prop, PropTable } from "./types";

/** A node, as far as its topics go. */
export interface Described {
  addr: string;
  name: string;
  /** With what it really has (`fitted` in lib/props.ts). */
  table: PropTable;
  states: Node["states"];
}

export interface Topic {
  prop: Prop;
  /** Where the node's value or event is published. */
  says: string;
  /** Where a new value goes, and one to send: what it has now. An event and a measured value have none. */
  takes: { topic: string; example: string } | null;
}

/** What is of use to other programs: not the settings. Events come whether there was one yet or not. */
export function topicsOf(prefix: string, node: Described): Topic[] {
  const base = `${prefix}nodes/${node.addr}`;
  return node.table.props
    .filter((p) => ["state", "control", "event"].includes(p.access))
    .map((prop) => ({
      prop,
      says: `${base}/${prop.access === "event" ? "event" : "state"}/${prop.name}`,
      takes:
        prop.access === "control"
          ? { topic: `${base}/set/${prop.name}`, example: String(node.states[prop.name]?.value) }
          : null,
    }));
}
