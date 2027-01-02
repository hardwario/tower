// The Devices page's pure helpers (docs/gui/design.md, *Devices*): which images fit a board,
// the progress of a flash as one bar, and what a board can do. Unit-tested.

import { shortAddr } from "./format";
import type { BoardKind, Described, Device, FirmwareImage, FlashStep, Settings } from "./types";

/** The order in which the firmware is offered: the products, then the example. */
const ORDER = [
  "radio_gateway",
  "radio_climate",
  "radio_button",
  "radio_motion",
  "radio_sensor",
  "radio_actuator",
  "radio_thermostat",
  "blinky",
];

function rank(firmware: string): number {
  const i = ORDER.indexOf(firmware);
  return i < 0 ? ORDER.length : i;
}

/** The images made for a board (the service refuses the others), in the products' order, unknown names last. */
export function imagesFor(images: FirmwareImage[], board: BoardKind): FirmwareImage[] {
  return images
    .filter((i) => i.board === board)
    .sort((a, b) => rank(a.firmware) - rank(b.firmware) || a.firmware.localeCompare(b.firmware));
}

/** What a node with this firmware is (`Node.kind`), for its icon: `climate` of `radio_climate`. */
export function kindOf(firmware: string): string {
  return firmware.replace(/^radio_/, "");
}

/**
 * A flash's progress, 0 to 1, as one bar: connecting up to 5 %, the erase to 20 %, writing to
 * 85 %, verifying to 98 %, starting 99 %. The flasher writes the first block last (after the
 * rest is verified), so the caller keeps the highest value seen.
 */
export function flashFraction(step: FlashStep): number {
  const part = (done: number, total: number) => (total > 0 ? Math.min(done / total, 1) : 0);
  switch (step.phase) {
    case "connecting":
    case "rebooting":
      return 0.01;
    case "identified":
      return 0.05;
    case "erase":
      return 0.05 + 0.15 * part(step.done, step.total);
    case "write":
      return 0.2 + 0.65 * part(step.done, step.total);
    case "verify":
      return 0.85 + 0.13 * part(step.done, step.total);
    case "starting":
      return 0.99;
  }
}

/** What the chip of every TOWER board holds, in bytes. */
export const FLASH_SIZE = 192 * 1024;

/**
 * A node board's pairing, from both of its records: the board's own (the gateway whose key it
 * holds, from `Describe`) and the gateway's registry. Nothing keeps the two in step: a remove on
 * the gateway never reaches the board, and flashing foreign firmware can wipe the board's.
 * - `here`: both agree (the key itself can't be compared: the board never reveals it);
 * - `orphan`: the board holds this gateway's key, but the gateway no longer lists it;
 * - `lost_key`: the gateway lists it, but the board holds no key or another gateway's;
 * - `elsewhere`: the board holds another gateway's key, this one doesn't list it;
 * - `credentials`: the board holds a key, but no gateway is online to check it against;
 * - `none`: no key on the board, and no gateway lists it.
 */
export type Pairing =
  | { kind: "here"; name: string }
  | { kind: "orphan" }
  | { kind: "lost_key"; name: string }
  | { kind: "elsewhere"; gateway: string }
  | { kind: "credentials"; gateway: string }
  | { kind: "none" };

/** An address as a number (`0x00a1b2c3` and `0xa1b2c3` are the same), NaN if not one. */
function addrNum(addr: string): number {
  return /^0x[0-9a-f]+$/i.test(addr) ? parseInt(addr.slice(2), 16) : NaN;
}

/**
 * Resolves a node board's pairing: `board` is its `Describe` answer, `gateway` the address of
 * the gateway online now (null when there is none), `registry` that gateway's nodes.
 */
export function pairing(
  board: { addr: string; paired_to: string | null },
  gateway: string | null,
  registry: { addr: string; addr_num: number; name: string | null }[],
): Pairing {
  const holds = board.paired_to;
  if (gateway === null) return holds ? { kind: "credentials", gateway: holds } : { kind: "none" };
  const listed = registry.find((n) => n.addr_num === addrNum(board.addr));
  const ours = holds !== null && addrNum(holds) === addrNum(gateway);
  const name = listed && (listed.name ?? shortAddr(listed.addr));
  if (ours) return name ? { kind: "here", name } : { kind: "orphan" };
  if (name) return { kind: "lost_key", name };
  return holds ? { kind: "elsewhere", gateway: holds } : { kind: "none" };
}

/** How long the page waits before it asks again a board whose last answer was not settled. */
export const RECHECK_EVERY_MS = 10_000;

/** What the page last learned from a board, as far as [`describeDue`] needs it. */
export interface LastAnswer {
  /** The USB serial number it was asked under. */
  usb: string | null;
  described: Described | null;
  error: unknown;
  checking: boolean;
  /** When the last answer came (ms, the caller's clock), 0 before the first. */
  at: number;
}

/**
 * Whether the page asks a board what it runs (`Describe`) at this poll: a board it has not asked
 * yet, another board under the same port name, a board it could not ask (its port was busy or did
 * not open yet, which is known at once); and, every `RECHECK_EVERY_MS`, a board whose last answer
 * was not TOWER firmware. A board stays silent while it is held
 * in its bootloader or boots, and a board from another checkout is reflashed, so such an answer
 * says nothing about the next minute; only a TOWER answer holds until the board changes.
 */
export function describeDue(known: LastAnswer | undefined, usb: string | null, now: number): boolean {
  if (!known) return true;
  if (known.usb !== usb) return true;
  if (known.checking) return false;
  if (known.error) return true;
  return known.described?.state !== "tower" && now - known.at >= RECHECK_EVERY_MS;
}

/** What a board offers besides what its card leads with ([`standing`]). */
export function actions(device: Device, described: Described | null) {
  const free = !device.gateway;
  return {
    /** The gateway steps aside for a flash of its own dongle. */
    flash: true,
    pair: free && described?.state === "tower" && described.role === "node",
    reset: free,
    /** There is something to talk to: not a board that waits for a program. */
    console: !device.bootloader,
  };
}

/** Where a board stands (its sentence, `devices.standing`) and what helps it on: the one button of its card. */
export interface Standing {
  key:
    | "gateway"
    | "gateway_outdated"
    | "checking"
    | "waits"
    | "blank"
    | "blank_dongle"
    | "mismatch"
    | "refused"
    | "spare_gateway"
    | "a_gateway"
    | "wrong_firmware"
    | "here"
    | "outdated"
    | "orphan"
    | "lost_key"
    | "elsewhere"
    | "credentials"
    | "not_paired";
  tone: "good" | "warn" | "idle";
  next: "open_gateway" | "firmware" | "update" | "use_as_gateway" | "pair" | "open_node" | null;
}

/** How the firmware that comes with this version of the app names itself (`FW_VERSION` of the SDK). */
export const firmwareOf = (app: string) => `v${app}`;

/** What a board is measured by: the app's firmware ([`firmwareOf`]) and the gateway. */
export interface Measure {
  mode: Settings["gateway"]["mode"];
  version: string;
  /** What the gateway's dongle runs, `null` until it said so. */
  gateway: string | null;
}

/** Where a board stands. `paired`: its pairing, of a node ([`pairing`]). */
export function standing(
  device: Device,
  described: Described | null,
  paired: Pairing | null,
  { mode, version, gateway }: Measure,
): Standing {
  const dongle = device.board === "radio_dongle";
  if (device.gateway) {
    return gateway === null || gateway === version
      ? { key: "gateway", tone: "good", next: "open_gateway" }
      : { key: "gateway_outdated", tone: "good", next: "update" };
  }
  if (!described) return { key: "checking", tone: "idle", next: null };
  switch (described.state) {
    case "bootloader":
      return { key: "waits", tone: "idle", next: "firmware" };
    case "silent":
      return { key: dongle ? "blank_dongle" : "blank", tone: "idle", next: "firmware" };
    case "mismatch":
      return { key: "mismatch", tone: "warn", next: "firmware" };
    case "refused":
      return { key: "refused", tone: "warn", next: "firmware" };
    case "tower":
      break;
  }
  if (described.role === "gateway") {
    const usable = mode === "local" && dongle && device.usb_serial !== null;
    return usable
      ? { key: "spare_gateway", tone: "good", next: "use_as_gateway" }
      : { key: "a_gateway", tone: "good", next: null };
  }
  if (dongle) return { key: "wrong_firmware", tone: "warn", next: "firmware" };
  switch (paired?.kind) {
    case "here":
      return described.version === version
        ? { key: "here", tone: "good", next: "open_node" }
        : { key: "outdated", tone: "good", next: "update" };
    case "orphan":
    case "lost_key":
      return { key: paired.kind, tone: "warn", next: "pair" };
    case "elsewhere":
      return { key: "elsewhere", tone: "idle", next: "pair" };
    case "credentials":
      return { key: "credentials", tone: "good", next: null };
    default:
      return { key: "not_paired", tone: "idle", next: "pair" };
  }
}
