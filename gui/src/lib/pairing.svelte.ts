// Pairing over the air, as this window asked for it: it goes on while the user looks at another page.

import { api } from "./api";
import { live } from "./live.svelte";

/** How long the gateway waits for a node (seconds). */
export const WINDOWS = [60, 120, 300, 600];

class OverAir {
  /** The panel is there, also once nothing waits any more. */
  shown = $state(false);
  /** The gateway waits because of this window; its answer is the end of that. */
  asked = $state(false);
  cancelling = $state(false);
  /** The time was over, and nobody had come. */
  expired = $state(false);
  error = $state.raw<unknown>(null);
  seconds = $state(120);

  async start(): Promise<void> {
    live.acknowledgeJoin();
    [this.shown, this.asked, this.expired, this.error] = [true, true, false, null];
    try {
      const { joined } = await api.startPairing(this.seconds);
      this.expired = joined === null;
    } catch (e) {
      this.error = e;
    } finally {
      this.asked = false;
    }
  }

  /** Nobody is waited for any more, whoever asked for it. */
  async cancel(): Promise<void> {
    [this.cancelling, this.error] = [true, null];
    try {
      await api.cancelPairing();
      this.close();
    } catch (e) {
      this.error = e;
    } finally {
      this.cancelling = false;
    }
  }

  /** The user has seen how it ended. */
  close(): void {
    live.acknowledgeJoin();
    [this.shown, this.expired, this.error] = [false, false, null];
  }
}

export const overAir = new OverAir();
