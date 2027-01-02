import { describe, expect, it } from "vitest";
import { overall, waiting } from "./status";
import type { GatewayState, GatewayStatus, LinkState } from "./types";

const RUNNING: GatewayState = { state: "running", port: "p", usb_serial: "bc-usb-dongle-1", addr: "0x1" };
const CONNECTED: LinkState = { state: "connected", target: "127.0.0.1:1883" };

function status(state: GatewayStatus["state"]): GatewayStatus {
  return {
    state,
    schema: 9,
    addr: "0x1",
    firmware: "radio_gateway",
    firmware_version: "1.2.0",
    session_id: 1,
    wire: "f00d",
    serial_port: "p",
  };
}

describe("waiting", () => {
  it("counts what somebody sent and the node does not have yet", () => {
    expect(waiting([{ ref: 1, state: "queued", kind: "describe" }, { ref: 2, state: "queued", kind: "time" }])).toBe(0);
    expect(
      waiting([
        { ref: 1, state: "delivered", kind: "shell", id: "a", line: "help" },
        { ref: 2, state: "queued", kind: "shell", id: "b", line: "help" },
        { ref: null, state: "waiting", kind: "set", prop: "heartbeat", value: 600 },
      ]),
    ).toBe(2);
  });
});

describe("overall", () => {
  it("is online with a running gateway, a link and an online status", () => {
    expect(overall(RUNNING, CONNECTED, status("online"), false)).toEqual({ tone: "good", key: "online" });
    expect(overall(RUNNING, CONNECTED, status("online"), true).key).toBe("simulated");
  });

  it("names the gateway's trouble before the link's", () => {
    const busy: GatewayState = { state: "busy", port: "p", error: "busy" };
    expect(overall(busy, CONNECTED, null, false)).toEqual({ tone: "bad", key: "attention" });
    // Unplugged, the bridge kept: the question comes before its "degraded".
    expect(overall({ state: "asking", dongles: [] }, CONNECTED, status("degraded"), false)).toEqual({
      tone: "warn",
      key: "asking",
    });
  });

  it("says that the gateway gets new firmware", () => {
    const flashing: GatewayState = { state: "flashing", port: "p", usb_serial: "bc-usb-dongle-1" };
    expect(overall(flashing, CONNECTED, status("degraded"), false)).toEqual({ tone: "idle", key: "flashing" });
  });

  it("follows the link and the retained status", () => {
    const connecting: LinkState = { state: "connecting", target: "t", error: null };
    expect(overall(RUNNING, connecting, null, false).key).toBe("connecting");
    expect(overall(RUNNING, { state: "schema_mismatch", theirs: 4, ours: 5 }, null, false).tone).toBe("bad");
    expect(overall({ state: "off" }, CONNECTED, status("degraded"), false)).toEqual({ tone: "warn", key: "degraded" });
    expect(overall({ state: "off" }, CONNECTED, null, false).key).toBe("off");
  });
});
