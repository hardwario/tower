// The one-line state of the network the sidebar shows (docs/gui/design.md, *The sidebar*): what
// the gateway, the broker link and the retained gateway status add up to. Pure, so the unit tests
// cover every combination.

import type { Messages } from "./i18n/en";
import type { GatewayState, GatewayStatus, LinkState, Queued } from "./types";

export type Tone = "good" | "warn" | "idle" | "bad";

export interface Overall {
  tone: Tone;
  key: keyof Messages["status"];
}

/** The port of a dongle that other firmware would make the gateway, where that is what is wrong. */
export function installHelps(gateway: GatewayState): string | null {
  const helps = gateway.state === "refused" && ["other_firmware", "mismatch", "silent"].includes(gateway.why);
  return helps ? gateway.port : null;
}

/** How many commands that somebody sent wait for a node: the gateway's own questions in its queue are not news. */
export function waiting(queue: Queued[]): number {
  return queue.filter((q) => (q.kind === "set" || q.kind === "shell") && q.state !== "delivered").length;
}

export function overall(
  gateway: GatewayState,
  link: LinkState,
  status: GatewayStatus | null,
  simulated: boolean,
): Overall {
  switch (gateway.state) {
    case "asking":
      return { tone: "warn", key: "asking" };
    case "starting":
    case "flashing":
      return { tone: "idle", key: gateway.state };
    case "refused":
    case "busy":
    case "lost":
      return { tone: "bad", key: "attention" };
    case "running":
    case "off":
      break;
  }
  if (link.state === "schema_mismatch" || link.state === "failed") return { tone: "bad", key: "attention" };
  if (link.state !== "connected") return { tone: "idle", key: "connecting" };
  if (status?.state === "degraded") return { tone: "warn", key: "degraded" };
  if (status?.state !== "online") return { tone: "idle", key: gateway.state === "off" ? "off" : "starting" };
  return { tone: "good", key: simulated ? "simulated" : "online" };
}
