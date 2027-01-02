// What the history has of the radio (crates/hub/src/radio.rs), shown as the values of a node are.
import type { Node, Prop } from "./types";

const dBm = { id: 0, access: "state", type: "number", unit: "dBm", decimals: 0 } as const;

/** How strong the gateway hears a node. */
export const SIGNAL: Prop = { ...dBm, name: "radio/signal" };
/** What else it hears on its channel, kept under its own address. */
export const NOISE: Prop = { ...dBm, name: "radio/noise" };

/** The gateway as what its noise is a value of: one a minute. */
export function noiseOf(addr: string): Pick<Node, "addr_num" | "states"> {
  return { addr_num: Number(addr), states: { heartbeat: { value: 60, ts: 0 } } };
}
