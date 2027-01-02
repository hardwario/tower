import { beforeEach, describe, expect, it, vi } from "vitest";
import type { Settings } from "./types";

// The store talks to the back end only through `api`: each test plays it.
const backend = vi.hoisted(() => ({
  handlers: new Map<string, (payload: unknown) => void>(),
  snapshot: vi.fn(),
  saveSettings: vi.fn(),
}));
vi.mock("./api", () => ({
  api: {
    snapshot: backend.snapshot,
    saveSettings: backend.saveSettings,
    historyInfo: async () => ({ oldest_ts: null, values: [], events: [] }),
  },
  on: (event: string, handler: (payload: unknown) => void) => {
    backend.handlers.set(event, handler);
    return Promise.resolve(() => {});
  },
}));
vi.mock("./theme.svelte", () => ({ theme: { apply: () => {} } }));

const emit = (event: string, payload: unknown) => backend.handlers.get(event)?.(payload);
const settings = { theme: "system", language: "en", prefix: "tower/", retention_days: 90 } as unknown as Settings;
const snapshot = () => ({
  app: { system_language: "en" },
  settings,
  gateway: { state: "off" },
  link: { state: "disconnected" },
  broker: { state: "off" },
  status: null,
  stats: null,
  pairing: { state: "idle", joined: "0x0000ab10" },
  nodes: [{ name: "hall", addr_num: 1 }, { name: "attic", addr_num: 2 }],
});

async function start() {
  vi.resetModules();
  const { live } = await import("./live.svelte");
  await live.init();
  return live;
}

beforeEach(() => {
  vi.useFakeTimers();
  backend.handlers.clear();
  backend.snapshot.mockReset().mockImplementation(async () => structuredClone(snapshot()));
  backend.saveSettings.mockReset().mockImplementation(async (s: Settings) => s);
});

describe("live", () => {
  it("keeps what an event said while the snapshot was on its way", async () => {
    backend.snapshot.mockImplementation(async () => {
      emit("link-state", { state: "connected", target: "a" });
      return snapshot();
    });
    const live = await start();
    expect(live.connected).toBe(true);
    expect(live.nodes.map((n) => n.addr_num)).toEqual([2, 1]);
  });

  it("shows a join only of a window that was open while the app ran", async () => {
    const live = await start();
    expect(live.join).toBeNull();
    emit("pairing", { state: "open", remaining: 60 });
    emit("pairing", { state: "idle", joined: "0x0000ab10" });
    expect(live.join).toBe("0x0000ab10");
    live.acknowledgeJoin();
    expect(live.join).toBeNull();
    emit("pairing", { state: "idle", joined: "0x0000ab10" });
    expect(live.join).toBeNull();
  });

  it("stores a change that was made while the one before it failed", async () => {
    const live = await start();
    backend.saveSettings.mockRejectedValueOnce({ code: "io", message: "disk full" });
    const first = live.save((s) => (s.prefix = "a/"));
    const second = live.save((s) => (s.retention_days = 7));
    expect(live.settings).toMatchObject({ prefix: "a/", retention_days: 7 });
    await Promise.all([first, second]);
    expect(live.settings).toMatchObject({ prefix: "tower/", retention_days: 7 });
    // The one that worked does not hide the one that did not.
    expect(live.saveError).toMatchObject({ code: "io" });
    await live.save((s) => (s.prefix = "b/"));
    expect(live.saveError).toBeNull();
  });

  it("does not undo a change on its way when other settings arrive", async () => {
    const live = await start();
    const saved = live.save((s) => (s.prefix = "a/"));
    emit("settings-changed", { ...settings, retention_days: 7 });
    expect(live.settings).toMatchObject({ prefix: "a/", retention_days: 7 });
    await saved;
    expect(live.settings).toMatchObject({ prefix: "a/" });
  });
});
