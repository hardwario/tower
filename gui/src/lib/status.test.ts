import { describe, expect, it } from "vitest";
import { overall } from "./status";
import type { GatewayState, GatewayStatus, LinkState } from "./types";

const RUNNING: GatewayState = {
  state: "running",
  port: "p",
  addr: "0x1",
  serial_up: true,
  usb_serial: null,
  chosen: "only",
};
const CONNECTED: LinkState = { state: "connected", target: "127.0.0.1:1883" };

function status(state: string): GatewayStatus {
  return {
    state,
    schema: 5,
    gateway: "0x1",
    firmware: "radio_gateway",
    firmware_version: "1.2.0",
    session_id: 1,
    wire: "f00d",
    serial_port: "p",
    serial_up: true,
  };
}

describe("overall", () => {
  it("is online with a running gateway, a link and an online status", () => {
    expect(overall(RUNNING, CONNECTED, status("online"), false)).toEqual({ tone: "good", key: "online" });
    expect(overall(RUNNING, CONNECTED, status("online"), true).key).toBe("simulated");
  });

  it("names the gateway's trouble before the link's", () => {
    const busy: GatewayState = { state: "busy", port: "p", error: "busy" };
    expect(overall(busy, CONNECTED, null, false)).toEqual({ tone: "bad", key: "attention" });
    expect(overall({ state: "searching", reason: "", dongles: [] }, CONNECTED, null, false).key).toBe("searching");
  });

  it("follows the link and the retained status", () => {
    const connecting: LinkState = { state: "connecting", target: "t", error: null };
    expect(overall(RUNNING, connecting, null, false).key).toBe("connecting");
    expect(overall(RUNNING, { state: "schema_mismatch", theirs: 4, ours: 5 }, null, false).tone).toBe("bad");
    expect(overall(RUNNING, CONNECTED, status("degraded"), false)).toEqual({ tone: "warn", key: "degraded" });
    expect(overall({ state: "off" }, CONNECTED, null, false).key).toBe("off");
  });
});
