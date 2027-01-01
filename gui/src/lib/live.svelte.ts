// The app's state mirrored from the back end and kept current by its events (tower-bridge's
// `Live`, docs/gui/design.md, *`Live`*): subscribe first, remember which keys an event touched,
// then apply the snapshot only where no event beat it.

import { api, on, type Events } from "./api";
import { i18n, resolveLang } from "./i18n/index.svelte";
import { theme } from "./theme.svelte";
import type {
  AppInfo,
  BrokerState,
  FlowsState,
  GatewayState,
  GatewayStats,
  GatewayStatus,
  LinkState,
  Node,
  PairingState,
  Settings,
} from "./types";

class Live {
  ready = $state(false);
  app = $state<AppInfo | null>(null);
  gateway = $state<GatewayState>({ state: "off" });
  link = $state<LinkState>({ state: "disconnected" });
  broker = $state<BrokerState>({ state: "off" });
  status = $state<GatewayStatus | null>(null);
  stats = $state<GatewayStats | null>(null);
  pairing = $state<PairingState | null>(null);
  /** The registry in address order; replaced whole by the `nodes` event. */
  nodes = $state.raw<Node[]>([]);
  /** What is stored, with the changes still on their way to it. */
  settings = $state.raw<Settings | null>(null);
  /** Why a change of the settings was not stored, until the next change. */
  saveError = $state.raw<unknown>(null);
  /**
   * Whether the join on the retained `gateway/pairing` is news. It is once a window was open while the app
   * ran, whoever opened it, until the user acknowledges it: what a remote gateway retained from before is
   * not, and the same node paired again is.
   */
  private joinIsNews = $state(false);
  /** Node-RED, for the Flows page. */
  flows = $state.raw<FlowsState>({ state: "off" });
  /** Why the window did not close when the user closed it. */
  closing = $state<Events["closing"] | null>(null);
  /** Counts seconds, so relative times re-render. */
  tick = $state(0);
  private stored: Settings | null = null;
  /** The changes that are not stored yet, oldest first. */
  private changes: ((s: Settings) => void)[] = [];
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
        this.nodes = this.nodes.map((n) =>
          n.addr_num === e.addr ? { ...n, heard_ts: Math.max(n.heard_ts ?? 0, e.ts) } : n,
        );
      }),
      on("pairing", (p) => {
        fresh.add("pairing");
        if (p?.state === "open") this.joinIsNews = true;
        this.pairing = p;
      }),
      on("flows-state", (f) => {
        fresh.add("flows");
        this.flows = f;
      }),
      on("closing", (why) => (this.closing = why)),
      on("settings-changed", (s) => {
        fresh.add("settings");
        this.setStored(s);
      }),
    ]);
    const s = await api.snapshot();
    this.app = s.app;
    if (!fresh.has("gateway")) this.gateway = s.gateway;
    if (!fresh.has("link")) this.link = s.link;
    if (!fresh.has("broker")) this.broker = s.broker;
    if (!fresh.has("status")) {
      this.status = s.status;
      this.stats = s.stats;
    }
    if (!fresh.has("nodes")) this.nodes = sortNodes(s.nodes);
    if (!fresh.has("pairing")) {
      this.pairing = s.pairing;
      this.joinIsNews = s.pairing?.state === "open";
    }
    if (!fresh.has("flows")) this.flows = s.flows;
    if (!fresh.has("settings")) this.setStored(s.settings);
    setInterval(() => this.tick++, 1000);
    this.ready = true;
  }

  /** What is stored now; the changes on their way to it are shown on top. */
  private setStored(stored: Settings) {
    this.stored = stored;
    const shown = structuredClone(stored);
    for (const change of this.changes) change(shown);
    this.settings = shown;
    theme.apply(shown.theme);
    i18n.set(resolveLang(shown.language, this.app?.system_language));
  }

  /**
   * Change the settings: shown at once, stored one change after another, each on what is stored by then. One
   * that cannot be stored is put back, which says why, and the others stay.
   */
  async save(change: (s: Settings) => void): Promise<void> {
    if (!this.stored) return;
    this.saveError = null;
    this.changes.push(change);
    this.setStored(this.stored);
    this.saving = this.saving.then(async () => {
      try {
        const next = structuredClone(this.stored as Settings);
        change(next);
        this.stored = await api.saveSettings(next);
      } catch (e) {
        this.saveError = e;
      }
      this.changes.shift();
      this.setStored(this.stored as Settings);
    });
    return this.saving;
  }

  /** The node of a join on `gateway/pairing` not acknowledged yet (from this app, another client or late). */
  get join(): string | null {
    return (this.joinIsNews && this.pairing?.joined) || null;
  }

  /** The user has seen the join on `gateway/pairing`: stop showing it. */
  acknowledgeJoin(): void {
    this.joinIsNews = false;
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
