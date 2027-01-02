// The app's state mirrored from the back end and kept current by its events (tower-bridge's
// `Live`, docs/gui/design.md, *`Live`*): subscribe first, remember which keys an event touched,
// then apply the snapshot only where no event beat it.

import { api, on, type Events } from "./api";
import { i18n, resolveLang, t } from "./i18n/index.svelte";
import { byName, fitted } from "./props";
import { NOISE } from "./radio";
import { theme } from "./theme.svelte";
import { normalizePrefix } from "./topic-filter";
import type {
  ApiState,
  AppInfo,
  BrokerState,
  Card,
  FlowsState,
  GatewayState,
  GatewayStats,
  GatewayStatus,
  LinkState,
  Node,
  PairingState,
  PropTable,
  Rule,
  Settings,
} from "./types";

class Live {
  ready = $state(false);
  app = $state<AppInfo | null>(null);
  gateway = $state<GatewayState>({ state: "off" });
  link = $state<LinkState>({ state: "disconnected" });
  broker = $state<BrokerState>({ state: "off" });
  /** The server for AI assistants (the Connect page). */
  api = $state<ApiState>({ state: "off" });
  status = $state<GatewayStatus | null>(null);
  stats = $state<GatewayStats | null>(null);
  pairing = $state<PairingState | null>(null);
  /** The registry in the order of the names, as every page lists it; replaced whole by the `nodes` event. */
  nodes = $state.raw<Node[]>([]);
  /** What the nodes report and take, by fingerprint; only ever grows. */
  tables = $state.raw<Record<string, PropTable>>({});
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
  rules = $state.raw<Rule[]>([]);
  /** How the user arranged the Dashboard, and why it was not kept. */
  cards = $state.raw<Card[]>([]);
  cardsError = $state.raw<unknown>(null);
  /** Why the window did not close when the user closed it. */
  closing = $state<Events["closing"] | null>(null);
  /** What time it is, every second: what is shown as "5 min ago" goes on with it. */
  nowMs = $state(Date.now());
  /** Since when there is a history (Unix seconds), once it said so. */
  since = $state<number | null>(null);
  /** Whether a node was ever heard, as far back as the history goes. */
  hadNodes = $state<boolean | null>(null);
  private stored: Settings | null = null;
  /** The changes that are not stored yet, oldest first. */
  private changes: ((s: Settings) => void)[] = [];
  private saving: Promise<void> = Promise.resolve();

  /** Where the history begins: with what comes next, when there is none. */
  readSince(): void {
    api.historyInfo().then(
      (info) => {
        this.since = info.oldest_ts ?? Math.floor(Date.now() / 1000);
        this.hadNodes = info.events.length > 0 || info.values.some((s) => s.prop !== NOISE.name);
      },
      // The charts say why there is no history.
      () => (this.hadNodes = false),
    );
  }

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
      on("api-state", (a) => {
        fresh.add("api");
        this.api = a;
      }),
      on("gateway-status", (s) => {
        fresh.add("status");
        this.status = s.status;
        this.stats = s.stats;
      }),
      on("nodes", (n) => {
        fresh.add("nodes");
        this.nodes = byName(t(), n, i18n.locale);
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
      on("node-table", ({ fingerprint, table }) => {
        this.tables = { ...this.tables, [fingerprint]: table };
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
      on("rules", (r) => {
        fresh.add("rules");
        this.rules = r;
      }),
      on("closing", (why) => (this.closing = why)),
      on("settings-changed", (s) => {
        fresh.add("settings");
        this.setStored(s);
      }),
    ]);
    this.readSince();
    const s = await api.snapshot();
    this.app = s.app;
    this.cards = s.cards;
    this.tables = { ...s.tables, ...this.tables };
    if (!fresh.has("gateway")) this.gateway = s.gateway;
    if (!fresh.has("link")) this.link = s.link;
    if (!fresh.has("broker")) this.broker = s.broker;
    if (!fresh.has("api")) this.api = s.api;
    if (!fresh.has("status")) {
      this.status = s.status;
      this.stats = s.stats;
    }
    if (!fresh.has("nodes")) this.nodes = byName(t(), s.nodes, i18n.locale);
    if (!fresh.has("pairing")) {
      this.pairing = s.pairing;
      this.joinIsNews = s.pairing?.state === "open";
    }
    if (!fresh.has("flows")) this.flows = s.flows;
    if (!fresh.has("rules")) this.rules = s.rules;
    if (!fresh.has("settings")) this.setStored(s.settings);
    setInterval(() => (this.nowMs = Date.now()), 1000);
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
    this.saveError = null;
    return this.store(change).catch((e) => void (this.saveError = e));
  }

  /** The same for a form, which says itself why a change was not stored: it rejects with that. */
  async store(change: (s: Settings) => void): Promise<void> {
    if (!this.stored) return;
    this.changes.push(change);
    this.setStored(this.stored);
    const stored = this.saving.then(async () => {
      try {
        const next = structuredClone(this.stored as Settings);
        change(next);
        this.stored = await api.saveSettings(next);
      } finally {
        this.changes.shift();
        this.setStored(this.stored as Settings);
      }
    });
    // The next change does not fail with this one.
    this.saving = stored.catch(() => undefined);
    return stored;
  }

  /** What the gateway's topics begin with, as the bridge writes it: nothing, or a text ending in `/`. */
  get prefix(): string {
    return normalizePrefix(this.settings?.prefix ?? "");
  }

  /** The node of a join on `gateway/pairing` not acknowledged yet (from this app, another client or late). */
  get join(): string | null {
    return (this.joinIsNews && this.pairing?.joined) || null;
  }

  /** A pairing window is open. What the gateway said of it ends with the link to it. */
  get pairs(): boolean {
    return this.connected && this.pairing?.state === "open";
  }

  /** What a node reports and takes; `null` until it has said so. */
  tableOf({ table, states }: Pick<Node, "table" | "states">): PropTable | null {
    const known = table && this.tables[table];
    return known ? fitted(known, states) : null;
  }

  /** Arrange the Dashboard, and keep it so. */
  arrange(cards: Card[]): void {
    this.cards = cards;
    this.saving = this.saving
      .then(() => api.saveCards(cards))
      .then(
        () => (this.cardsError = null),
        (e) => (this.cardsError = e),
      );
  }

  /** Take a node out, and what the Dashboard has of it: paired again, it is a new one. */
  async removeNode(addr: string): Promise<void> {
    await api.removeNode(addr);
    const others = this.cards.filter((c) => c.addr !== Number(addr));
    if (others.length !== this.cards.length) this.arrange(others);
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

export const live = new Live();
