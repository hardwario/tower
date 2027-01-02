// Whether there is a newer version of the app: the newest release on GitHub, asked for at the start and once a
// day, unless the settings say not to.

import { live } from "./live.svelte";

const LATEST = "https://api.github.com/repos/hardwario/tower/releases/latest";
const DAY_MS = 24 * 3600 * 1000;

export interface Release {
  version: string;
  url: string;
}

/** `v1.10.0` as numbers; `null` for what is no version of the app. */
const numbers = (version: string): number[] | null => /^v?(\d+)\.(\d+)\.(\d+)$/.exec(version)?.slice(1).map(Number) ?? null;

export function isNewer(version: string, than: string): boolean {
  const [a, b] = [numbers(version), numbers(than)];
  if (!a || !b) return false;
  const i = a.findIndex((n, at) => n !== b[at]);
  return i >= 0 && a[i] > b[i];
}

class Update {
  release = $state.raw<Release | null>(null);

  start(): void {
    void this.look();
    setInterval(() => void this.look(), DAY_MS);
  }

  /** Without the internet there is no news; the next day asks again. */
  async look(): Promise<void> {
    this.release = null;
    if (!live.settings?.check_for_updates || !live.app || live.app.simulated) return;
    try {
      const said = await fetch(LATEST, { headers: { accept: "application/vnd.github+json" } });
      if (!said.ok) return;
      const { tag_name: tag, html_url: url } = (await said.json()) as { tag_name: string; html_url: string };
      if (isNewer(tag, live.app.version)) this.release = { version: tag.replace(/^v/, ""), url };
    } catch {
      // As above.
    }
  }
}

export const update = new Update();
