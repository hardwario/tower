// Node-RED inside TOWER Playground: the program the app's service starts for the Flows page
// (`crates/hub/src/flows.rs`). It gets what to run with as the first line of its standard input, and it ends
// when that input closes, so it never outlives the app, however the app ended.
//
// Two HTTP servers: the outer one listens and lets through what `guard.ts` allows; the inner one is the one
// Node-RED and its dashboard attach to, and never listens itself. So no handler of theirs, now or added by a
// node, can be reached around the check.

import { createServer, type IncomingMessage, type ServerResponse } from "node:http";
import { createInterface } from "node:readline";
import type { AddressInfo } from "node:net";
import { mkdirSync } from "node:fs";
import RED from "node-red";
import { Codes, refusal } from "./guard.ts";
import { type Command, type Config, say } from "./protocol.ts";
import { settings } from "./settings.ts";
import { plantStarter } from "./starter.ts";

/** How long Node-RED gets to stop its flows. */
const STOP_WITHIN_MS = 2_000;

const codes = new Codes();

async function main(): Promise<void> {
  const input = createInterface({ input: process.stdin });
  const lines = input[Symbol.asyncIterator]();
  const first = await lines.next();
  if (first.done) return;
  const config = JSON.parse(first.value) as Config;

  // What the flows' MQTT node names (`starter.ts`): the app's broker, whatever it is today.
  process.env["TOWER_MQTT_URL"] = config.mqtt.url;
  process.env["TOWER_MQTT_USERNAME"] = config.mqtt.username;
  process.env["TOWER_MQTT_PASSWORD"] = config.mqtt.password;

  mkdirSync(config.dir, { recursive: true, mode: 0o700 });
  plantStarter(config);

  const inner = createServer(answer(config));
  const outer = createServer();
  const port = await listen(outer, config.port);
  const ancestors = `frame-ancestors 'self' ${config.frames.join(" ")}`;
  outer.on("request", (req, res) => {
    if (refused(req, port)) {
      res.writeHead(403, { "content-type": "text/plain; charset=utf-8" }).end("Refused.\n");
      return;
    }
    res.setHeader("content-security-policy", ancestors);
    inner.emit("request", req, res);
  });
  outer.on("upgrade", (req, socket, head) => {
    if (refused(req, port) || !inner.emit("upgrade", req, socket, head)) {
      socket.end("HTTP/1.1 403 Forbidden\r\nconnection: close\r\n\r\n");
    }
  });

  RED.init(inner, settings(config, import.meta.dirname));
  RED.events.on("flows:started", () => say({ flows: "started" }));
  await RED.start();
  say({ ready: { port } });
  setInterval(() => say({ alive: true }), 2_000);

  for await (const line of { [Symbol.asyncIterator]: () => lines }) {
    codes.add((JSON.parse(line) as Command).code);
  }
  // The input closed: the app stops us, or is gone.
  setTimeout(() => process.exit(0), STOP_WITHIN_MS).unref();
  await RED.stop();
}

function refused(req: IncomingMessage, port: number): boolean {
  const asked = { method: req.method ?? "GET", url: req.url ?? "/", headers: req.headers };
  const why = refusal(asked, port);
  if (why) say({ log: { level: "warn", text: `A request from ${why} was refused (${asked.method}).` } });
  return why !== null;
}

/** Express marks the errors that are the client's (a body that is no JSON, an address with a wrong %). */
function blamesTheRequest(error: unknown): boolean {
  const status = (error as { status?: unknown }).status;
  return typeof status === "number" && status >= 400 && status < 500;
}

/** What the inner server answers: our two addresses, the editor with its API, then the flows' own. */
function answer({ token, language }: Config): (req: IncomingMessage, res: ServerResponse) => void {
  return (req, res) => {
    const path = (req.url ?? "/").split("?", 1)[0] ?? "/";
    // The editor in the browser: a code is changed for the token, which the editor takes from the address
    // and keeps for itself.
    if (path.startsWith("/open/")) {
      if (codes.use(path.slice("/open/".length))) {
        res.writeHead(303, { location: `/?access_token=${token}`, "cache-control": "no-store" }).end();
      } else {
        explain(res, 403, [
          "Open this page from TOWER Playground: <b>Flows</b>, then <b>Open in browser</b>.",
          "Otevřete tuto stránku z TOWER Playground: <b>Flows</b>, pak <b>Otevřít v prohlížeči</b>.",
        ]);
      }
      return;
    }
    // Node-RED would ask for a name and a password, which nobody has.
    if (path === "/auth/login" && req.method === "GET") {
      const button = { type: "button", label: "Open from TOWER Playground", url: "open/" };
      res.writeHead(200, { "content-type": "application/json" });
      res.end(JSON.stringify({ type: "strategy", prompts: [button] }));
      return;
    }
    const failed = (error: unknown): boolean => {
      if (!error) return false;
      say({ log: { level: "error", text: `${req.method} ${path}: ${String(error)}` } });
      if (res.headersSent) {
        res.destroy();
      } else {
        const text = { "content-type": "text/plain; charset=utf-8" };
        res.writeHead(blamesTheRequest(error) ? 400 : 500, text).end("It failed; the log says more.\n");
      }
      return true;
    };
    RED.httpAdmin(req, res, (error) => {
      if (failed(error)) return;
      RED.httpNode(req, res, (error) => {
        if (failed(error)) return;
        if (req.method === "GET" && /^\/dashboard(\/|$)/.test(path)) {
          // It looks again by itself, so the dashboard shows once the flows that make it are deployed.
          explain(res, 404, [NO_DASHBOARD[language]], `<meta http-equiv="refresh" content="3">`);
          return;
        }
        res.writeHead(404, { "content-type": "text/plain; charset=utf-8" }).end("Not found.\n");
      });
    });
  };
}

const NO_DASHBOARD: Record<Config["language"], string> = {
  en: `There is no dashboard yet: your flows make it. In the editor, open the menu on the top right, choose
    <b>Import</b>, <b>Examples</b>, <b>tower-playground</b>, <b>Temperature chart</b>, and press <b>Deploy</b>.`,
  cs: `Zatím tu není žádný dashboard: vytvoří ho vaše flow. V editoru otevřete menu vpravo nahoře, vyberte
    <b>Import</b>, <b>Examples</b>, <b>tower-playground</b>, <b>Temperature chart</b> a stiskněte <b>Deploy</b>.`,
  sk: `Zatiaľ tu nie je žiadny dashboard: vytvoria ho vaše flow. V editore otvorte ponuku vpravo hore, vyberte
    <b>Import</b>, <b>Examples</b>, <b>tower-playground</b>, <b>Temperature chart</b> a stlačte <b>Deploy</b>.`,
  de: `Hier gibt es noch kein Dashboard: Ihre Flows erstellen es. Öffnen Sie im Editor das Menü rechts oben, wählen Sie
    <b>Import</b>, <b>Beispiele</b>, <b>tower-playground</b>, <b>Temperature chart</b> und klicken Sie auf <b>Übernahme (deploy)</b>.`,
  pl: `Nie ma tu jeszcze dashboardu: tworzą go Twoje przepływy. W edytorze otwórz menu w prawym górnym rogu, wybierz
    <b>Import</b>, <b>Examples</b>, <b>tower-playground</b>, <b>Temperature chart</b> i naciśnij <b>Deploy</b>.`,
};

/** A page that says why there is nothing else: no token (the browser was opened by hand, or the app was closed
 * meanwhile), or no dashboard. */
function explain(res: ServerResponse, status: number, paragraphs: string[], head = ""): void {
  res.writeHead(status, { "content-type": "text/html; charset=utf-8", "cache-control": "no-store" });
  res.end(`<!doctype html><meta charset="utf-8"><title>TOWER Flows</title>${head}
<body style="font: 16px/1.5 system-ui, sans-serif; max-width: 34em; margin: 4em auto; padding: 0 1em">
${paragraphs.map((text) => `<p>${text}</p>`).join("\n")}
`);
}

/** Listen on `wanted`, one of the nine ports after it, or any free one; the port it is. */
async function listen(server: ReturnType<typeof createServer>, wanted: number): Promise<number> {
  const ports = [...Array.from({ length: 10 }, (_, i) => wanted + i), 0];
  for (const port of ports) {
    try {
      await new Promise<void>((resolve, reject) => {
        server.once("error", reject);
        server.listen({ host: "127.0.0.1", port, exclusive: true }, () => {
          server.off("error", reject);
          resolve();
        });
      });
      return (server.address() as AddressInfo).port;
    } catch (error) {
      const code = (error as NodeJS.ErrnoException).code;
      if (port === 0 || (code !== "EADDRINUSE" && code !== "EACCES")) throw error;
    }
  }
  throw new Error("no free port");
}

// Node-RED leaves errors nobody caught to the program around it, and so do we: the service reads why on the
// standard error, starts us again, and shows the flows without running them if it happens twice.
await main();
process.exit(0);
