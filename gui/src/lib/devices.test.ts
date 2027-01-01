import { describe, expect, it } from "vitest";
import {
  actions,
  describeDue,
  flashFraction,
  imagesFor,
  isNodeImage,
  kib,
  type LastAnswer,
  pairing,
  pairingBroken,
  RECHECK_EVERY_MS,
} from "./devices";
import type { Described, Device, FirmwareImage } from "./types";

function image(name: string): FirmwareImage {
  return { name, size: 1024, modified_ms: null, board: name === "radio_gateway" ? "radio_dongle" : "core_module" };
}

const SET = ["blinky", "radio_climate", "radio_gateway", "radio_button", "zeta"].map(image);

describe("imagesFor", () => {
  it("offers the gateway for a dongle and the rest for a Core Module, in order", () => {
    expect(imagesFor(SET, "radio_dongle", false).map((i) => i.name)).toEqual(["radio_gateway"]);
    expect(imagesFor(SET, "core_module", false).map((i) => i.name)).toEqual([
      "radio_button",
      "radio_climate",
      "blinky",
      "zeta",
    ]);
    expect(imagesFor(SET, "core_module", true)[0].name).toBe("radio_gateway");
  });
});

describe("flashFraction", () => {
  it("runs from connecting to starting without going past 1", () => {
    expect(flashFraction({ phase: "connecting", attempt: 1, of: 5 })).toBeLessThan(0.05);
    expect(flashFraction({ phase: "erase", done: 0, total: 0 })).toBeCloseTo(0.05);
    expect(flashFraction({ phase: "write", done: 50, total: 100 })).toBeCloseTo(0.525);
    expect(flashFraction({ phase: "verify", done: 200, total: 100 })).toBeCloseTo(0.98);
    expect(flashFraction({ phase: "starting" })).toBeLessThan(1);
  });
});

describe("the board helpers", () => {
  const core: Device = { port: "/dev/a", board: "core_module", usb_serial: null, gateway: false };
  const node: Described = {
    state: "tower",
    role: "node",
    firmware: "radio_button",
    version: "v1",
    addr: "0x00000001",
    provisioned: false,
    paired_to: null,
  };

  it("offers what a board can do", () => {
    const nothing = { flash: false, pair: false, reset: false, gateway: false };
    expect(actions(core, node, "local")).toEqual({ ...nothing, flash: true, pair: true, reset: true });
    expect(actions(core, { state: "silent" }, "local")).toEqual({ ...nothing, flash: true, reset: true });
    expect(actions({ ...core, gateway: true }, null, "local")).toEqual(nothing);
    expect(actions({ ...core, board: "core_module_r1" }, node, "local").flash).toBe(false);
  });

  it("offers a free dongle with the gateway firmware as the gateway", () => {
    const dongle: Device = { ...core, board: "radio_dongle", usb_serial: "bc-usb-dongle-1" };
    const gateway: Described = { ...node, role: "gateway", firmware: "radio_gateway" };
    expect(actions(dongle, gateway, "local").gateway).toBe(true);
    expect(actions(dongle, gateway, "remote").gateway).toBe(false);
    expect(actions({ ...dongle, gateway: true }, gateway, "local").gateway).toBe(false);
    expect(actions({ ...dongle, usb_serial: null }, gateway, "local").gateway).toBe(false);
    expect(actions(dongle, node, "local").gateway).toBe(false);
    expect(actions(dongle, null, "local").gateway).toBe(false);
    expect(actions({ ...core, usb_serial: "hio-core-module-1" }, gateway, "local").gateway).toBe(false);
  });

  it("knows node images and sizes", () => {
    expect(isNodeImage("radio_climate")).toBe(true);
    expect(isNodeImage("radio_gateway")).toBe(false);
    expect(isNodeImage("blinky")).toBe(false);
    expect(kib(166_776)).toBe(163);
  });
});

describe("pairing", () => {
  const GW = "0x00a1b2c3";
  const registry = [{ addr: "0x0000ab10", addr_num: 0xab10, name: "kitchen" }];
  const board = (paired_to: string | null, addr = "0x0000ab10") => ({ addr, paired_to });

  it("reads both records: the board's key and the gateway's registry", () => {
    expect(pairing(board(GW), GW, registry)).toEqual({ kind: "here", name: "kitchen" });
    expect(pairing(board("0xa1b2c3"), GW, registry)).toEqual({ kind: "here", name: "kitchen" });
    expect(pairing(board(GW, "0x0000ee01"), GW, registry)).toEqual({ kind: "orphan" });
    expect(pairing(board(null), GW, registry)).toEqual({ kind: "lost_key", name: "kitchen" });
    expect(pairing(board("0x00000bad"), GW, registry)).toEqual({ kind: "lost_key", name: "kitchen" });
    expect(pairing(board("0x00000bad", "0x0000ee01"), GW, registry)).toEqual({
      kind: "elsewhere",
      gateway: "0x00000bad",
    });
    expect(pairing(board(null, "0x0000ee01"), GW, registry)).toEqual({ kind: "none" });
  });

  it("only reads the board's record without a gateway online", () => {
    expect(pairing(board(GW), null, [])).toEqual({ kind: "credentials", gateway: GW });
    expect(pairing(board(null), null, [])).toEqual({ kind: "none" });
  });

  it("flags the two records disagreeing", () => {
    expect(pairingBroken({ kind: "orphan" })).toBe(true);
    expect(pairingBroken({ kind: "lost_key", name: "x" })).toBe(true);
    expect(pairingBroken({ kind: "here", name: "x" })).toBe(false);
    expect(pairingBroken({ kind: "none" })).toBe(false);
  });
});

describe("describeDue", () => {
  const TOWER: Described = {
    state: "tower",
    role: "node",
    firmware: "radio_climate",
    version: "1.2.0",
    addr: "0x3ff68d56",
    provisioned: true,
    paired_to: null,
  };
  const at = 1_000_000;
  const answer = (part: Partial<LastAnswer>): LastAnswer => ({
    usb: "A",
    described: TOWER,
    error: null,
    checking: false,
    at,
    ...part,
  });

  it("asks a board it has not asked, and another board on the same port", () => {
    expect(describeDue(undefined, "A", at)).toBe(true);
    expect(describeDue(answer({}), "B", at)).toBe(true);
    expect(describeDue(answer({ checking: true }), "B", at)).toBe(true);
  });

  it("keeps a TOWER answer until the board changes", () => {
    expect(describeDue(answer({}), "A", at + 10 * RECHECK_EVERY_MS)).toBe(false);
  });

  it("asks again a board that was not TOWER firmware, once the wait is over", () => {
    for (const described of [{ state: "silent" }, { state: "refused", reason: "busy" }, { state: "mismatch", what: "x" }] as Described[]) {
      expect(describeDue(answer({ described }), "A", at + RECHECK_EVERY_MS - 1)).toBe(false);
      expect(describeDue(answer({ described }), "A", at + RECHECK_EVERY_MS)).toBe(true);
    }
  });

  it("asks a board it could not ask again at the next poll", () => {
    expect(describeDue(answer({ described: null, error: new Error("busy") }), "A", at + 1)).toBe(true);
  });

  it("does not ask a board that is being asked", () => {
    expect(describeDue(answer({ described: { state: "silent" }, checking: true }), "A", at + RECHECK_EVERY_MS)).toBe(false);
  });
});
