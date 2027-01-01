// Does a built app start? Runs it in its simulated mode with a data folder of its own, waits until Node-RED of
// its Flows page answers (so the program, its service and the files beside it are all there and work on this
// system), ends the app the hard way and looks that Node-RED went with it.
//
//   node scripts/app-smoke.ts <the program> [its arguments]
//
// It opens a window, so Linux without a screen needs `xvfb-run`.

import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:net";
import type { AddressInfo } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";

const WITHIN_MS = 150_000;
const PORTS = Array.from({ length: 10 }, (_, i) => 1880 + i);

const [program, ...args] = process.argv.slice(2);
if (!program) throw new Error("usage: app-smoke.ts <the program> [its arguments]");

const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

function freePort(): Promise<number> {
  return new Promise((done) => {
    const server = createServer().listen(0, "127.0.0.1", () => {
      const { port } = server.address() as AddressInfo;
      server.close(() => done(port));
    });
  });
}

/** Whether the app's Node-RED answers there: nobody else lets only the app's window frame it. */
async function isOurs(port: number): Promise<boolean> {
  try {
    const r = await fetch(`http://127.0.0.1:${port}/`, { signal: AbortSignal.timeout(2_000) });
    return r.status === 200 && (r.headers.get("content-security-policy") ?? "").includes("frame-ancestors 'self' ");
  } catch {
    return false;
  }
}

async function ours(): Promise<number | undefined> {
  const found = await Promise.all(PORTS.map(isOurs));
  return PORTS[found.indexOf(true)];
}

const dir = mkdtempSync(join(tmpdir(), "tower-app-"));
const data = join(dir, "simulated");
mkdirSync(data);
const bind = `127.0.0.1:${await freePort()}`;
writeFileSync(join(data, "settings.json"), JSON.stringify({ broker: { bind }, flows: { enabled: true } }));

if ((await ours()) !== undefined) throw new Error("the app runs here already: close it first");

const started = Date.now();
const seconds = () => `${((Date.now() - started) / 1000).toFixed(1)} s`;
// A process group of its own, except on Windows: an AppImage is a program that starts the program.
const grouped = process.platform !== "win32";
const app = spawn(program, [...args, "--simulate"], {
  env: { ...process.env, TOWER_DATA_DIR: dir },
  stdio: "inherit",
  detached: grouped,
});
let ended: string | undefined;
app.on("error", (e) => (ended = String(e)));
app.on("exit", (code, signal) => (ended = `it ended: ${code ?? signal}`));

function end(): void {
  if (ended !== undefined || app.pid === undefined) return;
  if (grouped) process.kill(-app.pid, "SIGKILL");
  else app.kill("SIGKILL");
}

function logs(): string {
  const all = readdirSync(dir, { recursive: true, encoding: "utf8" }).filter((f) => f.endsWith(".log"));
  return all.map((f) => `--- ${f}\n${readFileSync(join(dir, f), "utf8").slice(-4_000)}`).join("\n");
}

let problem: string | undefined;
let port: number | undefined;
while (port === undefined && problem === undefined) {
  await sleep(250);
  port = await ours();
  if (port === undefined && ended !== undefined) problem = ended;
  if (port === undefined && Date.now() - started > WITHIN_MS) problem = `no Node-RED after ${seconds()}`;
}
if (port !== undefined) {
  console.log(`ok  the app runs, Node-RED answers on port ${port} after ${seconds()}`);
  // A start that fails late would show now.
  await sleep(3_000);
  if (ended !== undefined) problem = ended;
}
end();
const killed = Date.now();
while (port !== undefined && (await isOurs(port))) {
  if (Date.now() - killed > 20_000) {
    problem ??= "Node-RED outlives the app";
    break;
  }
  await sleep(250);
}
if (problem === undefined) console.log(`ok  Node-RED ended with the app, within ${Date.now() - killed} ms`);
else console.error(`${problem}\n${logs()}`);
// Windows lets go of an ended program's files a moment later.
rmSync(dir, { recursive: true, force: true, maxRetries: 20, retryDelay: 250 });
process.exit(problem === undefined ? 0 : 1);
