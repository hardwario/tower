// The Devices page's pure helpers (docs/gui/design.md, *Devices*): which images fit a board,
// the progress of a flash as one bar, and what a board can do. Unit-tested.

import { shortAddr } from "./format";
import type { BoardKind, Described, Device, FirmwareImage, FlashStep, Settings } from "./types";

/** The order the wizard lists images in: the products, then the example. */
const ORDER = [
  "radio_gateway",
  "radio_button",
  "radio_climate",
  "radio_motion",
  "radio_actuator",
  "radio_thermostat",
  "blinky",
];

function rank(name: string): number {
  const i = ORDER.indexOf(name);
  return i < 0 ? ORDER.length : i;
}

/**
 * The images the wizard offers for a board: those made for it (the gateway for a Radio Dongle,
 * the rest for a Core Module), or all with `showAll`; in the products' order, unknown names last.
 */
export function imagesFor(images: FirmwareImage[], board: BoardKind, showAll: boolean): FirmwareImage[] {
  const fits = (i: FirmwareImage) =>
    board === "radio_dongle" ? i.board === "radio_dongle" : i.board !== "radio_dongle";
  return images
    .filter((i) => showAll || fits(i))
    .sort((a, b) => rank(a.name) - rank(b.name) || a.name.localeCompare(b.name));
}

/** Whether an image is a node's: one to pair after flashing. */
export function isNodeImage(name: string): boolean {
  return name.startsWith("radio_") && name !== "radio_gateway";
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

/** Kilobytes, rounded, for an image size. */
export function kib(bytes: number): number {
  return Math.round(bytes / 1024);
}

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

/** Whether a pairing needs the user: the two records disagree, so the node can't talk to it. */
export function pairingBroken(p: Pairing): boolean {
  return p.kind === "orphan" || p.kind === "lost_key";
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

/**
 * What a board offers: flash (not the gateway's board, not an r1), pair (a node), reset, and to run
 * the gateway (another Radio Dongle that answers as one; in remote mode no board here does).
 */
export function actions(device: Device, described: Described | null, mode: Settings["gateway"]["mode"]) {
  const free = !device.gateway;
  return {
    flash: free && device.board !== "core_module_r1",
    pair: free && described?.state === "tower" && described.role === "node",
    reset: free,
    gateway:
      free &&
      mode === "local" &&
      device.board === "radio_dongle" &&
      device.usb_serial !== null &&
      described?.state === "tower" &&
      described.role === "gateway",
  };
}
