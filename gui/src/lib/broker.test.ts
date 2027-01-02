import { describe, expect, test } from "vitest";
import { listenOn, listens, problemOf } from "./broker";
import type { Settings } from "./types";

test("an address says who can reach it", () => {
  expect(listens("127.0.0.1:1883")).toEqual({ where: "local", host: "127.0.0.1", port: "1883" });
  expect(listens("[::1]:1883").where).toBe("local");
  expect(listens("0.0.0.0:8883")).toMatchObject({ where: "network", port: "8883" });
  expect(listens("192.168.1.5:1883").where).toBe("network");
});

test("who can reach it changes without the port, and an address of one's own stays", () => {
  expect(listenOn("127.0.0.1:1884", "network")).toBe("0.0.0.0:1884");
  expect(listenOn("0.0.0.0:1884", "local")).toBe("127.0.0.1:1884");
  expect(listenOn("192.168.1.5:1883", "network")).toBe("192.168.1.5:1883");
});

describe("what is wrong with it", () => {
  const broker: Settings["broker"] = {
    bind: "127.0.0.1:1883",
    username: "",
    password: false,
    tls_identity: "",
    tls_identity_password: false,
    allow_plaintext: false,
  };
  const remote: Settings["remote"] = {
    host: "",
    port: 1883,
    tls: false,
    ca: "",
    client_identity: "",
    client_identity_password: false,
    username: "",
    password: false,
  };
  const local = (b: Partial<Settings["broker"]>, prefix = "tower/") =>
    problemOf({ gateway: { mode: "local" }, broker: { ...broker, ...b }, remote, prefix });
  const away = (r: Partial<Settings["remote"]>) =>
    problemOf({ gateway: { mode: "remote" }, broker, remote: { ...remote, ...r }, prefix: "" });

  test("on this computer", () => {
    expect(local({})).toBeNull();
    expect(local({ bind: "127.0.0.1:" })).toBe("port");
    expect(local({ bind: "127.0.0.1:99999" })).toBe("port");
    expect(local({ username: "tower" })).toBe("halfLogin");
    expect(local({}, "home/+/")).toBe("prefix");
  });

  test("on the network", () => {
    const bind = "0.0.0.0:1883";
    expect(local({ bind })).toBe("needsLogin");
    expect(local({ bind, username: "tower", password: true })).toBe("needsEncryption");
    expect(local({ bind, username: "tower", password: "new", allow_plaintext: true })).toBeNull();
    expect(local({ bind, username: "tower", password: true, tls_identity: "/a.p12" })).toBeNull();
  });

  test("elsewhere", () => {
    expect(away({})).toBe("host");
    expect(away({ host: "raspberrypi.local" })).toBeNull();
    expect(away({ host: "raspberrypi.local", port: 0 })).toBe("port");
    expect(away({ host: "raspberrypi.local", password: true })).toBe("halfLogin");
  });
});
