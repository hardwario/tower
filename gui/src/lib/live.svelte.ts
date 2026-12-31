// The app's state mirrored from the back end and kept current by its events (tower-bridge's
// `Live`, docs/gui/design.md, *`Live`*): subscribe first, remember which keys an event touched,
// then apply the snapshot only where no event beat it.

import { api, errorMessage, on } from "./api";
import { i18n, resolveLang } from "./i18n/index.svelte";
import { theme } from "./theme.svelte";
import type {
  AppInfo,
  BrokerState,
  EventSample,
  GatewayState,
  GatewayStats,
  GatewayStatus,
  LinkState,
  Node,
  PairingState,
  Settings,
} from "./types";

/** Live events kept, newest first. */
const EVENTS_KEPT = 500;

class Live {
  ready = $state(false);
  app = $state<AppInfo | null>(null);
  firstRun = $state(false);
  gateway = $state<GatewayState>({ state: "off" });
  link = $state<LinkState>({ state: "disconnected" });
  broker = $state<BrokerState>({ state: "off" });
  status = $state<GatewayStatus | null>(null);
  stats = $state<GatewayStats | null>(null);
  pairing = $state<PairingState | null>(null);
  /** The registry in address order; replaced whole by the `nodes` event. */
  nodes = $state.raw<Node[]>([]);
  events = $state.raw<EventSample[]>([]);
  settings = $state<Settings | null>(null);
  /** Why the last settings save failed, until the next one works. */
  saveError = $state<string | null>(null);
  /**
   * The node whose join the user acknowledged, so the retained `gateway/pairing` stops showing it.
   * It lasts until a window opens: a join comes only of a window, so the same node paired again
   * shows again.
   */
  private seenJoin = $state<string | null>(null);
  /** Counts seconds, so relative times re-render. */
  tick = $state(0);
  private pendingSaves = 0;
  private saving: Promise<void> = Promise.resolve();

  async init(): Promise<void> {
    const fresh = new Set<string>();
    await Promise.all([
      on("gateway-state", (g) => {
        fresh.add("gateway");
        this.gateway = g;
      }),
      on("link-state", (l) => {
        fresh.add("link");
        this.link = l;
      }),
      on("broker-state", (b) => {
        fresh.add("broker");
        this.broker = b;
      }),
      on("gateway-status", (s) => {
        fresh.add("status");
        this.status = s.status;
        this.stats = s.stats;
      }),
      on("nodes", (n) => {
        fresh.add("nodes");
        this.nodes = sortNodes(n);
      }),
      on("node-state", (s) => {
        // One property of one node: the registry event carries it too, this is sooner.
        this.nodes = this.nodes.map((n) =>
          n.addr_num === s.addr
            ? {
                ...n,
                states: { ...n.states, [s.prop]: { value: s.value, ts: s.ts } },
                heard_ts: Math.max(n.heard_ts ?? 0, s.ts),
              }
            : n,
        );
      }),
      on("node-event", (e) => {
        this.events = [e, ...this.events].slice(0, EVENTS_KEPT);
        this.nodes = this.nodes.map((n) =>
          n.addr_num === e.addr ? { ...n, heard_ts: Math.max(n.heard_ts ?? 0, e.ts) } : n,
        );
      }),
      on("pairing", (p) => {
        fresh.add("pairing");
        if (p?.state === "open") this.seenJoin = null;
        this.pairing = p;
      }),
      on("settings-changed", (s) => {
        fresh.add("settings");
        // An echo of a save still under way would undo later changes.
        if (this.pendingSaves === 0) this.setSettings(s);
      }),
    ]);
    const s = await api.snapshot();
    this.app = s.app;
    this.firstRun = s.first_run;
    if (!fresh.has("gateway")) this.gateway = s.gateway;
    if (!fresh.has("link")) this.link = s.link;
    if (!fresh.has("broker")) this.broker = s.broker;
    if (!fresh.has("status")) {
      this.status = s.status;
      this.stats = s.stats;
    }
    if (!fresh.has("nodes")) this.nodes = sortNodes(s.nodes);
    if (!fresh.has("pairing")) this.pairing = s.pairing;
    if (!fresh.has("settings") || !this.settings) this.setSettings(s.settings);
    setInterval(() => this.tick++, 1000);
    this.ready = true;
  }

  /** Store settings and apply the theme and the language at once. */
  private setSettings(s: Settings) {
    this.settings = s;
    theme.apply(s.theme);
    i18n.set(resolveLang(s.language, this.app?.system_language));
  }

  /**
   * Persist settings: shown at once, saved one after another; only the reply to the last save
   * replaces what the page shows. A failed save puts back what the back end has and says why.
   */
  async save(mutate: (s: Settings) => void): Promise<void> {
    if (!this.settings) return;
    const next = structuredClone($state.snapshot(this.settings)) as Settings;
    mutate(next);
    this.setSettings(next);
    this.pendingSaves++;
    const run = this.saving.then(async () => {
      try {
        const saved = await api.saveSettings(structuredClone($state.snapshot(this.settings)) as Settings);
        this.saveError = null;
        if (this.pendingSaves === 1) this.setSettings(saved.settings);
      } catch (e) {
        this.saveError = errorMessage(e);
        try {
          this.setSettings((await api.snapshot()).settings);
        } catch {
          // The back end is gone; the page shows the error.
        }
      } finally {
        this.pendingSaves--;
      }
    });
    this.saving = run;
    return run;
  }

  /** The node of a join on `gateway/pairing` not acknowledged yet (from this app, another client or late). */
  get join(): string | null {
    const joined = this.pairing?.joined;
    return joined && joined !== this.seenJoin ? joined : null;
  }

  /** The user has seen the join on `gateway/pairing`: stop showing it. */
  acknowledgeJoin(): void {
    this.seenJoin = this.pairing?.joined ?? null;
  }

  /** Whether the network can be reached: the gateway's broker link is up and speaks our schema. */
  get connected(): boolean {
    return this.link.state === "connected";
  }

  /** The gateway is online (its retained status), so RPCs reach the dongle. */
  get online(): boolean {
    return this.connected && this.status?.state === "online";
  }
}

export function sortNodes(nodes: Node[]): Node[] {
  return [...nodes].sort((a, b) => a.addr_num - b.addr_num);
}

export const live = new Live();
