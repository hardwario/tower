// The app's state mirrored from the back end and kept current by its events (tower-bridge's
// `Live`, docs/gui/design.md, *`Live`*): subscribe first, remember which keys an event touched,
// then apply the snapshot only where no event beat it.

import { api, errorCode, errorMessage, on } from "./api";
import { gatewayChoice } from "./devices";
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
  Saved,
  SeenDongle,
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
   * Saved settings apply only at the app's next start: the gateway runs on with those it started
   * with (the service decides, comparing them with what the settings now choose).
   */
  restartPending = $state(false);
  /** The pairing join the user acknowledged, so the retained `gateway/pairing` stops showing it. */
  seenJoin = $state<string | null>(null);
  /** Counts seconds, so relative times re-render. */
  tick = $state(0);
  private pendingSaves = 0;
  /**
   * The settings as the back end last stored them (its event, a save's answer, the snapshot),
   * whatever the page shows meanwhile: every save is made from them.
   */
  private stored: Settings | null = null;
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
        this.pairing = p;
      }),
      on("restart-pending", (p) => {
        fresh.add("restart");
        this.restartPending = p;
      }),
      on("settings-changed", (s) => {
        fresh.add("settings");
        this.stored = s;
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
    if (!fresh.has("restart")) this.restartPending = s.restart_pending;
    if (!fresh.has("settings") || !this.settings) {
      this.stored = s.settings;
      this.setSettings(s.settings);
    }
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
   * replaces what the page shows. Each save applies `mutate` to the settings the back end stores
   * then, over them as its base: when they changed meanwhile (the gateway's dongle remembered, an
   * MCP client), it reads them again and applies `mutate` once more, so that change is kept. A
   * failed save puts back what the back end has and says why.
   */
  async save(mutate: (s: Settings) => void): Promise<void> {
    if (!this.settings) return;
    const next = structuredClone($state.snapshot(this.settings)) as Settings;
    mutate(next);
    this.setSettings(next);
    this.pendingSaves++;
    const run = this.saving.then(async () => {
      try {
        let saved: Saved;
        try {
          saved = await this.saveOnStored(mutate);
        } catch (e) {
          if (errorCode(e) !== "settings_changed") throw e;
          this.stored = (await api.snapshot()).settings;
          saved = await this.saveOnStored(mutate);
        }
        this.stored = saved.settings;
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

  /** `mutate` applied to the settings stored now, saved over them. */
  private saveOnStored(mutate: (s: Settings) => void): Promise<Saved> {
    const stored = this.stored ?? this.settings;
    if (!stored) return Promise.reject(new Error("no settings yet"));
    const base = structuredClone($state.snapshot(stored)) as Settings;
    const next = structuredClone(base);
    mutate(next);
    return api.saveSettings(next, base);
  }

  /**
   * Make the dongle `target` the gateway's (docs/gui/design.md, *Devices*): by its USB serial
   * number (`gateway.dongle`, `gateway.port` back to auto), or by its port when the number is
   * missing or shared with another of `all` ([`gatewayChoice`]). Applies at once while no gateway
   * runs; after a restart while one runs on another dongle (`restartPending`). A failed save shows
   * in the app's save bar (`saveError`).
   */
  async useAsGateway(target: SeenDongle, all: SeenDongle[]): Promise<void> {
    const choice = gatewayChoice(target, all);
    await this.save((s) => {
      s.gateway.port = choice.port;
      if (choice.dongle !== undefined) s.gateway.dongle = choice.dongle;
    });
  }

  /** A join on `gateway/pairing` not acknowledged yet (from this app, another client or late). */
  get join(): { addr: string; sas: string } | null {
    const p = this.pairing;
    return p?.joined && p.joined !== this.seenJoin ? { addr: p.joined, sas: p.sas ?? "" } : null;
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
