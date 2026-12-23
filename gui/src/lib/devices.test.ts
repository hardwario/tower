import { describe, expect, it } from "vitest";
import {
  actions,
  choiceNames,
  chosenAsGateway,
  describeDue,
  flashFraction,
  gatewayChoice,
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
    expect(actions(core, node)).toEqual({ flash: true, pair: true, reset: true });
    expect(actions(core, { state: "silent" })).toEqual({ flash: true, pair: false, reset: true });
    expect(actions({ ...core, gateway: true }, null)).toEqual({ flash: false, pair: false, reset: false });
    expect(actions({ ...core, board: "core_module_r1" }, node).flash).toBe(false);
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
  const registry = [{ addr_num: 0xab10, name: "kitchen" }];
  const board = (paired_to: string | null, addr = "0x0000ab10") => ({ addr, paired_to });

  it("reads both records: the board's key and the gateway's registry", () => {
    expect(pairing(board(GW), GW, registry)).toEqual({ kind: "here", name: "kitchen" });
    expect(pairing(board("0xa1b2c3"), GW, registry)).toEqual({ kind: "here", name: "kitchen" });
    expect(pairing(board(GW, "0x0000ee01"), GW, registry)).toEqual({ kind: "orphan" });
    expect(pairing(board(null), GW, registry)).toEqual({ kind: "lost_key", name: "kitchen", holds: null });
    // The key of another gateway (another Radio Dongle's): named, so the user can go back to it.
    expect(pairing(board("0x00000bad"), GW, registry)).toEqual({
      kind: "lost_key",
      name: "kitchen",
      holds: "0x00000bad",
    });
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
    expect(pairingBroken({ kind: "lost_key", name: "x", holds: null })).toBe(true);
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
    retry: false,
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
    for (const described of [{ state: "silent" }, { state: "refused", code: 1 }, { state: "mismatch", what: "x" }] as Described[]) {
      expect(describeDue(answer({ described }), "A", at + RECHECK_EVERY_MS - 1)).toBe(false);
      expect(describeDue(answer({ described }), "A", at + RECHECK_EVERY_MS)).toBe(true);
    }
  });

  it("asks again after an error, at once when the port was busy", () => {
    const failed = answer({ described: null, error: new Error("gone") });
    expect(describeDue(failed, "A", at + 1)).toBe(false);
    expect(describeDue(failed, "A", at + RECHECK_EVERY_MS)).toBe(true);
    expect(describeDue({ ...failed, retry: true }, "A", at + 1)).toBe(true);
  });

  it("does not ask a board that is being asked", () => {
    expect(describeDue(answer({ described: { state: "silent" }, checking: true }), "A", at + RECHECK_EVERY_MS)).toBe(false);
  });
});

describe("gatewayChoice", () => {
  const a = { port: "/dev/cu.usbserial-14330", usb_serial: "bc-usb-dongle-r1.0-8cf56936bcb1" };
  const b = { port: "/dev/cu.usbserial-14120", usb_serial: "bc-usb-dongle-r1.0-0e4951c19b97" };
  const gateway = { mode: "local" as const, port: "auto", dongle: "", reset_on_attach: false };

  it("chooses a dongle by its USB serial number, the port back on auto", () => {
    expect(gatewayChoice(b, [a, b])).toEqual({ port: "auto", dongle: b.usb_serial });
    expect(chosenAsGateway(b, [a, b], { ...gateway, dongle: b.usb_serial })).toBe(true);
    expect(chosenAsGateway(b, [a, b], { ...gateway, port: " AUTO ", dongle: b.usb_serial })).toBe(true);
    expect(chosenAsGateway(b, [a, b], { ...gateway, dongle: a.usb_serial })).toBe(false);
    // A port the settings name wins over the remembered dongle: not chosen yet.
    expect(chosenAsGateway(b, [a, b], { ...gateway, port: a.port, dongle: b.usb_serial })).toBe(false);
  });

  it("chooses by the port when the serial number cannot tell the dongle apart", () => {
    const twin = { port: "/dev/cu.usbserial-14110", usb_serial: a.usb_serial };
    expect(gatewayChoice(a, [a, twin, b])).toEqual({ port: a.port });
    expect(gatewayChoice({ port: "/dev/ttyUSB0", usb_serial: null }, [a])).toEqual({ port: "/dev/ttyUSB0" });
    expect(gatewayChoice({ port: "/dev/ttyUSB1", usb_serial: " A50285BI " }, [a])).toEqual({ port: "/dev/ttyUSB1" });
    expect(chosenAsGateway(a, [a, twin], { ...gateway, port: a.port })).toBe(true);
    expect(chosenAsGateway(a, [a, twin], { ...gateway, port: "/dev/tty.usbserial-14330" })).toBe(true);
    expect(chosenAsGateway(a, [a, twin], gateway)).toBe(false);
  });

  it("knows when the settings would leave the dongle the gateway runs on", () => {
    // Remembered, or chosen by its port (either of macOS's names): kept at a restart.
    expect(choiceNames(a, { ...gateway, dongle: a.usb_serial })).toBe(true);
    expect(choiceNames(a, { ...gateway, port: "/dev/tty.usbserial-14330", dongle: b.usb_serial })).toBe(true);
    expect(choiceNames(a, gateway)).toBe(true);
    // A substitute for the one remembered, or another port set: left.
    expect(choiceNames(a, { ...gateway, dongle: b.usb_serial })).toBe(false);
    expect(choiceNames(a, { ...gateway, port: b.port, dongle: a.usb_serial })).toBe(false);
  });
});
