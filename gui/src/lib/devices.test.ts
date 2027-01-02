import { describe, expect, it } from "vitest";
import {
  actions,
  describeDue,
  flashFraction,
  imagesFor,
  firmwareOf,
  type LastAnswer,
  pairing,
  RECHECK_EVERY_MS,
  standing,
} from "./devices";
import type { BoardKind, Described, Device, FirmwareImage } from "./types";

function image(firmware: string, board: BoardKind = "core_module"): FirmwareImage {
  const name = board === "core_module_r1" ? `${firmware}-r1` : firmware;
  return { name, firmware, size: 1024, modified_ms: null, board };
}

const SET = [
  ...["blinky", "radio_climate", "radio_button", "zeta"].map((name) => image(name)),
  image("radio_gateway", "radio_dongle"),
  image("radio_motion", "core_module_r1"),
];

describe("imagesFor", () => {
  it("offers what was built for the board, in order", () => {
    expect(imagesFor(SET, "radio_dongle").map((i) => i.name)).toEqual(["radio_gateway"]);
    expect(imagesFor(SET, "core_module_r1").map((i) => i.name)).toEqual(["radio_motion-r1"]);
    expect(imagesFor(SET, "core_module").map((i) => i.name)).toEqual([
      "radio_climate",
      "radio_button",
      "blinky",
      "zeta",
    ]);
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
  const core: Device = { port: "/dev/a", board: "core_module", usb_serial: null, gateway: false, bootloader: false };
  const dongle: Device = { ...core, board: "radio_dongle", usb_serial: "bc-usb-dongle-1" };
  const node: Described = {
    state: "tower",
    role: "node",
    firmware: "radio_button",
    version: "v1.2.0",
    addr: "0x00000001",
    provisioned: false,
    paired_to: null,
  };
  const gateway: Described = { ...node, role: "gateway", firmware: "radio_gateway" };

  it("offers what a board can do", () => {
    const gateways = { flash: true, pair: false, reset: false, console: true };
    expect(actions(core, node)).toEqual({ flash: true, pair: true, reset: true, console: true });
    expect(actions(core, { state: "silent" }).pair).toBe(false);
    expect(actions({ ...dongle, gateway: true }, null)).toEqual(gateways);
    expect(actions({ ...core, bootloader: true }, { state: "bootloader" }).console).toBe(false);
  });

  const next = (device: Device, described: Described | null, mode: "local" | "remote" = "local") =>
    standing(device, described, null, { mode, version: firmwareOf("1.2.0"), gateway: null }).next;

  it("leads to firmware for a board that has none of ours", () => {
    expect(next({ ...core, bootloader: true }, { state: "bootloader" })).toBe("firmware");
    expect(next(core, { state: "silent" })).toBe("firmware");
    expect(next(dongle, { state: "mismatch", what: "radio_gateway v0.1.0" })).toBe("firmware");
    expect(next(dongle, node)).toBe("firmware");
    expect(next(core, null)).toBe(null);
  });

  it("offers a free dongle with the gateway's firmware as the gateway", () => {
    expect(next(dongle, gateway)).toBe("use_as_gateway");
    expect(next(dongle, gateway, "remote")).toBe(null);
    expect(next({ ...dongle, usb_serial: null }, gateway)).toBe(null);
    expect(next({ ...dongle, gateway: true }, null)).toBe("open_gateway");
  });

  it("leads a node to its pairing, its update and its page", () => {
    const of = (paired: Parameters<typeof standing>[2], version = "1.2.0") =>
      standing(core, node, paired, { mode: "local", version: firmwareOf(version), gateway: null });
    expect(of({ kind: "none" }).next).toBe("pair");
    expect(of({ kind: "orphan" })).toEqual({ key: "orphan", tone: "warn", next: "pair" });
    expect(of({ kind: "lost_key", name: "kitchen" }).tone).toBe("warn");
    expect(of({ kind: "here", name: "kitchen" })).toEqual({ key: "here", tone: "good", next: "open_node" });
    expect(of({ kind: "here", name: "kitchen" }, "1.3.0").next).toBe("update");
    expect(of({ kind: "credentials", gateway: "0xc0ffee" }).next).toBe(null);
  });

  it("offers the gateway's dongle the firmware of this app, once it has said that it has another", () => {
    const of = (gateway: string | null) =>
      standing({ ...dongle, gateway: true }, null, null, { mode: "local", version: firmwareOf("1.3.0"), gateway });
    expect(of(null).key).toBe("gateway");
    expect(of("v1.3.0")).toEqual({ key: "gateway", tone: "good", next: "open_gateway" });
    expect(of("v1.2.0")).toEqual({ key: "gateway_outdated", tone: "good", next: "update" });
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
