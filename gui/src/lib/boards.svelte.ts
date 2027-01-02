// The TOWER boards on USB, and what the app does to them (docs/gui/design.md, *Devices*): kept apart from
// the pages, so that a flash or a cable pairing goes on, and its end is seen, whichever page is open.
//
// The list is polled while a page shows it. A board is asked what it runs (`Describe`) when it appears,
// again after an action changed it, and every few seconds while its answer is not TOWER firmware
// (`describeDue`): a board that leaves its bootloader shows what it runs without a Refresh. The board of the
// open console is asked once and then left alone: every question takes its port for a moment.

import { api, on } from "./api";
import { consoleStore } from "./console.svelte";
import { live } from "./live.svelte";
import { describeDue, flashFraction, type LastAnswer } from "./devices";
import type { Device, FirmwareImage, FlashStep } from "./types";

const POLL_EVERY_MS = 1000;
/** A board that was restarted answers about then. */
const BOOTED_MS = 1500;

interface JobState {
  device: Device;
  state: "running" | "done" | "failed";
  error: unknown;
}

export type Job = JobState &
  (
    | { kind: "flash"; image: FirmwareImage; step: FlashStep | null; fraction: number; seconds: number }
    /** `addr`: of the node it paired. */
    | { kind: "pair"; addr: string | null }
  );

class Boards {
  list = $state.raw<Device[]>([]);
  /** The ports in the order they were first seen: a board that restarts comes back to its place. */
  private places = $state.raw<string[]>([]);
  /** Whether the list was read at least once. */
  loaded = $state(false);
  error = $state.raw<unknown>(null);
  /** What each board answered, by port. */
  info = $state<Record<string, LastAnswer>>({});
  /** The last flash or pairing of a board, by port, until the user closes it. */
  jobs = $state<Record<string, Job>>({});
  /** Ports another action is under way on (a reset, a check as the gateway): not asked meanwhile. */
  private busy = new Set<string>();
  private watchers = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private listening: Promise<unknown> | undefined;

  /** Keep the list current until the returned function is called (for a page's `onMount`). */
  watch(): () => void {
    this.watchers++;
    if (this.watchers === 1) void this.poll();
    return () => {
      this.watchers--;
      if (!this.watchers) clearTimeout(this.timer);
    };
  }

  /** One look after the other: a slow one delays the next, and does not overtake it. */
  private async poll(): Promise<void> {
    clearTimeout(this.timer);
    await this.refresh();
    clearTimeout(this.timer);
    if (this.watchers) this.timer = setTimeout(() => void this.poll(), POLL_EVERY_MS);
  }

  /** List the boards and ask those that are due (`force`: every free one). */
  async refresh(force = false): Promise<void> {
    try {
      this.list = await api.listDevices();
      this.error = null;
    } catch (e) {
      this.error = e;
    }
    this.loaded = true;
    const ports = new Set(this.list.map((d) => d.port));
    const fresh = [...ports].filter((port) => !this.places.includes(port));
    if (fresh.length) this.places = [...this.places, ...fresh];
    for (const port of Object.keys(this.info)) if (!ports.has(port)) delete this.info[port];
    const now = Date.now();
    for (const d of this.list) {
      const known = this.info[d.port];
      const blank = { usb: d.usb_serial, described: null, error: null, at: 0 };
      if (d.gateway) {
        this.info[d.port] = { ...blank, checking: false };
        continue;
      }
      if (this.busy.has(d.port) || this.jobs[d.port]?.state === "running") continue;
      const due = describeDue(known, d.usb_serial, now) && (!known || consoleStore.state?.port !== d.port);
      if (due || (force && !known?.checking)) {
        // The same board keeps its answer on screen while it is asked again; another one does not.
        this.info[d.port] = { ...(known?.usb === d.usb_serial ? known : blank), checking: true };
        void this.describe(d.port);
      }
    }
  }

  /**
   * Ask the board on `port` what it runs, all boards at once: one that just started answers after
   * three to four seconds. An answer that comes when the entry is another one by then (the board
   * was unplugged, the gateway took it) belongs to nobody.
   */
  private async describe(port: string): Promise<void> {
    const asked = this.info[port];
    let answer: Pick<LastAnswer, "described" | "error">;
    try {
      answer = { described: await api.describeDevice(port), error: null };
    } catch (error) {
      // The error replaces the earlier answer, which no longer holds.
      answer = { described: null, error };
    }
    if (asked && this.info[port] === asked) {
      this.info[port] = { ...asked, ...answer, checking: false, at: Date.now() };
    }
  }

  /** A board changed (flashed, paired, reset): what it answered holds no more; ask it once it has booted. */
  private changed(port: string): void {
    const known = this.info[port];
    if (!known) return;
    this.info[port] = { ...known, described: null, error: null, checking: true };
    const mine = this.info[port];
    setTimeout(() => {
      if (this.info[port] === mine) void this.describe(port);
    }, BOOTED_MS);
  }

  /** Do something short on a port, which is not asked meanwhile. */
  async hold<T>(port: string, action: () => Promise<T>): Promise<T> {
    this.busy.add(port);
    try {
      return await action();
    } finally {
      this.busy.delete(port);
    }
  }

  async reset(port: string): Promise<void> {
    await this.hold(port, () => api.resetDevice(port));
    this.changed(port);
  }

  async flash(device: Device, image: FirmwareImage): Promise<void> {
    const { port } = device;
    this.listening ??= on("flash-progress", ({ port, ...step }) => {
      const job = this.jobs[port];
      if (job?.kind !== "flash" || job.state !== "running") return;
      job.step = step;
      // The first block is written last, after the rest was verified: the bar does not go back for it.
      job.fraction = Math.max(job.fraction, flashFraction(step));
    });
    await this.listening;
    const begun = Date.now();
    this.jobs[port] = {
      kind: "flash",
      device,
      image,
      state: "running",
      step: null,
      fraction: 0,
      seconds: 0,
      error: null,
    };
    const job = this.jobs[port] as Extract<Job, { kind: "flash" }>;
    try {
      const now = await api.flashFirmware(port, image);
      job.seconds = Math.round((Date.now() - begun) / 1000);
      job.fraction = 1;
      job.state = "done";
      if (now !== port) this.moved(job, port, now);
      this.changed(now);
    } catch (e) {
      job.error = e;
      job.state = "failed";
      // The window stays open after all: the user sees what happened, and decides again.
      live.closing = null;
    }
  }

  /** A Core Module r1 that was flashed in its bootloader has a serial port of its own now. */
  private moved(job: Job, from: string, to: string): void {
    job.device = { ...job.device, port: to, bootloader: false };
    this.jobs[to] = job;
    delete this.jobs[from];
    this.places = this.places.filter((port) => port !== to).map((port) => (port === from ? to : port));
    this.info[to] ??= { usb: null, described: null, error: null, checking: true, at: 0 };
    void this.refresh();
  }

  async pair(device: Device, name: string): Promise<void> {
    const { port } = device;
    this.jobs[port] = { kind: "pair", device, state: "running", addr: null, error: null };
    const job = this.jobs[port] as Extract<Job, { kind: "pair" }>;
    try {
      job.addr = await api.pairByCable(port, name);
      job.state = "done";
      this.changed(port);
    } catch (e) {
      job.error = e;
      job.state = "failed";
    }
  }

  /** The user has seen how a job ended. */
  dismiss(port: string): void {
    if (this.jobs[port]?.state !== "running") delete this.jobs[port];
  }

  /** The boards to show: those on USB, and one that went away in the middle of a job, which says so. */
  get shown(): Device[] {
    const here = new Set(this.list.map((d) => d.port));
    const gone = Object.values(this.jobs).filter((job) => !here.has(job.device.port));
    const place = ({ port }: Device) => this.places.indexOf(port);
    return [...this.list, ...gone.map((job) => job.device)].sort((a, b) => place(a) - place(b));
  }

  isPlugged(device: Device): boolean {
    return this.list.some((d) => d.port === device.port);
  }
}

export const boards = new Boards();
