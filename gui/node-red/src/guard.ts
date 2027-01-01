// Who may ask Node-RED anything. It listens on loopback only, which keeps the network out, but not the
// web: a page of any site, open in a browser on this computer, can send requests to 127.0.0.1, and a name
// of its own can be made to point there. So every request and every WebSocket is looked at before Node-RED
// sees it. The editor and its API also want the app's token (`settings.ts`); the dashboard and the flows'
// own addresses (`http in`) want nothing more than this check, as the programs of this computer may use them.

import type { IncomingHttpHeaders } from "node:http";

/** What the check reads of a request. */
export interface Asked {
  method: string;
  /** The path with its query, as it came. */
  url: string;
  headers: IncomingHttpHeaders;
}

/** The pages that may be opened from somewhere else: the app's window shows the first two in a frame, and a
 * link in the browser may lead to them. Nothing happens when they are only loaded. */
function isPage(path: string): boolean {
  return path === "/" || path === "/dashboard" || path.startsWith("/dashboard/") || path.startsWith("/open/");
}

/** Why `asked` is refused by the server on `port`, or `null` when it may pass. */
export function refusal(asked: Asked, port: number): string | null {
  const host = asked.headers.host?.toLowerCase();
  if (host !== `127.0.0.1:${port}` && host !== `localhost:${port}`) {
    return "another host name";
  }
  // Browsers send it with every WebSocket and with every request that changes something.
  const origin = asked.headers.origin;
  if (origin !== undefined && origin.toLowerCase() !== `http://${host}`) {
    return "another origin";
  }
  // Browsers say where a request comes from; "none" is an address typed or opened by a program. Another port
  // of this computer is "same-site" and as foreign as any other page.
  const from = asked.headers["sec-fetch-site"];
  if (from !== undefined && from !== "same-origin" && from !== "none") {
    const opens = asked.headers["sec-fetch-mode"] === "navigate" && asked.method === "GET";
    if (!opens || !isPage(asked.url.split("?", 1)[0] ?? "")) {
      return "another page";
    }
  }
  return null;
}

/** How long a code opens the editor in the browser. */
export const CODE_LIVES_MS = 60_000;

/** The codes that open the editor in the browser, each once: the address handed to the browser is seen by
 * other programs and stays in its history, so it does not hold the token. */
export class Codes {
  readonly #until = new Map<string, number>();

  add(code: string, now = Date.now()): void {
    this.#until.set(code, now + CODE_LIVES_MS);
  }

  /** Whether `code` opens the editor now; it does not a second time. */
  use(code: string, now = Date.now()): boolean {
    for (const [known, until] of this.#until) {
      if (until <= now) this.#until.delete(known);
    }
    return this.#until.delete(code);
  }
}
