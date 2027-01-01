// Node-RED as the Flows page shows it (docs/gui/design.md, *Flows*): the address of its editor, its log, and
// whether the editor has changes that were not deployed. Its state is `live.flows`.

import { api, on } from "./api";
import { SeqFeed } from "./seq-feed.svelte";
import type { Download, FlowsLine } from "./types";

/** The log lines the window keeps, as many as the service. */
const LINES = 500;

/** What the editor's page says (`gui/node-red/src/editor.ts`). */
interface Said {
  towerFlows?: { dirty?: unknown };
}

class Flows {
  feed = new SeqFeed<FlowsLine>(api.flowsLog, (lines) => lines.slice(-LINES));
  /** The editor's address, once it runs. It changes with its port only, so the editor is not loaded again when
   * Node-RED is started again: it connects by itself, with what the user was writing. */
  address = $state.raw<string | null>(null);
  /** The page was opened: from then on it stays, hidden, as the editor in it keeps what was not deployed. */
  visited = $state(false);
  unsaved = $state(false);
  /** The last file the editor exported, until the user closes the note. */
  download = $state.raw<Download | null>(null);

  /** Where the editor and the dashboard are. */
  readonly origin = $derived(this.address === null ? null : new URL(this.address).origin);

  async start(): Promise<void> {
    await on("flows-log", (lines) => this.feed.receive(lines));
    await on("download", (file) => (this.download = file));
    await this.feed.load();
  }

  async load(): Promise<void> {
    this.address = await api.flowsAddress();
  }

  /** A message of a page in a frame of ours: only Node-RED's are listened to. (Whether it is the editor's, or one
   * of a page a flow made, is not asked: it can only bring up a question. `e.source` is not the frame's window
   * in every WebKit.) */
  hear(e: MessageEvent<unknown>): void {
    if (e.origin !== this.origin) return;
    const dirty = (e.data as Said | null)?.towerFlows?.dirty;
    if (typeof dirty === "boolean") this.setUnsaved(dirty);
  }

  /** The service knows it too: it is asked when the window closes. */
  setUnsaved(unsaved: boolean): void {
    if (this.unsaved === unsaved) return;
    this.unsaved = unsaved;
    void api.flowsUnsaved(unsaved);
  }
}

export const flows = new Flows();
