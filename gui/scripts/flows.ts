// Builds what TOWER Playground needs to run Node-RED (the Flows page) into src-tauri/flows/:
//
//   node[.exe]                        the official Node.js program, for the computer the app is built for
//   node-red-<version>-<hash>.tar.gz  Node-RED, its dashboard, our program around it (../node-red), the same
//                                     for every computer; the app unpacks it when Flows first starts
//   THIRD-PARTY-NOTICES.md            the licenses of all of it
//
//   just gui flows                                 for this computer
//   just gui flows --target universal-apple-darwin for both kinds of Mac
//
// Nothing is compiled: the packages are JavaScript only (checked below), so one archive does for every system.
// It is an archive rather than 8,000 files, which installers, signatures and virus scanners are slow with.
// Node.js is the official build, with the signature of its makers: what nodes the user adds (some bring a
// compiled part) expect exactly that one. It is checked against the checksum written here.

import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { cpSync, existsSync, mkdirSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { stripTypeScriptTypes } from "node:module";
import { dirname, join, posix, relative, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const GUI = join(dirname(fileURLToPath(import.meta.url)), "..");
const SOURCE = join(GUI, "node-red");
const OUT = join(GUI, "src-tauri", "flows");
/** Downloads are kept here, beside the other tools' caches. */
const CACHE = join(GUI, "node_modules", ".cache", "tower-node");

/** Node.js: the long term support line Node-RED asks for, and the checksums of its SHASUMS256.txt. */
const NODE = "24.24.0";
const SHA256: Record<string, string> = {
  "darwin-arm64.tar.gz": "a729e07b7a04780eaf657544ab0a6d6c25a64a06f835cbc4caf50d9fe4126e14",
  "darwin-x64.tar.gz": "584e8ea7a28ae61bd74d550c23883026b6febf7c0def35588a0ff62128875272",
  "linux-arm64.tar.gz": "b6f6681e3560e4d61ffbcd6686e25640624276f4b6b28015647bbeee0fb9a5a8",
  "linux-x64.tar.gz": "dde10a3a9dc4b3a942ecd0aef322dd9ed3ad869eebe7988cfba8101efd6ea937",
  "win-x64.zip": "97cde0e6f2bfc44422cdb37ea507ca06f257b8bd70852ee532d44684e46561fc",
};

/** The builds of Node.js for a Rust target triple, or for this computer. */
function builds(target: string | undefined): string[] {
  switch (target ?? `${process.platform}-${process.arch}`) {
    case "universal-apple-darwin":
      return ["darwin-arm64.tar.gz", "darwin-x64.tar.gz"];
    case "aarch64-apple-darwin":
    case "darwin-arm64":
      return ["darwin-arm64.tar.gz"];
    case "x86_64-apple-darwin":
    case "darwin-x64":
      return ["darwin-x64.tar.gz"];
    case "x86_64-unknown-linux-gnu":
    case "linux-x64":
      return ["linux-x64.tar.gz"];
    case "aarch64-unknown-linux-gnu":
    case "linux-arm64":
      return ["linux-arm64.tar.gz"];
    case "x86_64-pc-windows-msvc":
    case "win32-x64":
      return ["win-x64.zip"];
    default:
      throw new Error(`no Node.js build is listed here for ${target ?? `${process.platform}-${process.arch}`}`);
  }
}

/** The dashboard names these as dependencies, but they are built into its own files already (`dist/`), and none
 * of its programs loads them: 130 MB nobody reads. Their licenses stay in the notices. */
const BUILT_IN = ["acorn", "core-js", "d3", "echarts", "escodegen", "vue"];
const DASHBOARD = "node_modules/@flowfuse/node-red-dashboard";

interface Locked {
  version?: string;
  license?: string;
  dependencies?: Record<string, string>;
  optional?: boolean;
}

/** The packages of the lockfile that are needed, by their folders, and the ones that are not. */
function packages(): { needed: Map<string, Locked>; unneeded: Map<string, Locked> } {
  const lock = JSON.parse(readFileSync(join(SOURCE, "package-lock.json"), "utf8")) as {
    packages: Record<string, Locked>;
  };
  const needed = new Map<string, Locked>();
  /** Where `name` comes from for the package at `from`: the nearest folder upwards, as Node.js looks. */
  const find = (from: string, name: string): string | undefined => {
    for (let at = from; ; at = at.slice(0, Math.max(0, at.lastIndexOf("/node_modules/")))) {
      const path = at ? `${at}/node_modules/${name}` : `node_modules/${name}`;
      if (lock.packages[path]) return path;
      if (!at) return undefined;
    }
  };
  const follow = (path: string): void => {
    const locked = lock.packages[path];
    if (!locked || needed.has(path)) return;
    if (path) needed.set(path, locked);
    for (const name of Object.keys(locked.dependencies ?? {})) {
      if (path === DASHBOARD && BUILT_IN.includes(name)) continue;
      const found = find(path, name);
      if (found) follow(found);
    }
  };
  follow("");
  const unneeded = new Map(
    Object.entries(lock.packages).filter(([path, p]) => path && !needed.has(path) && !p.optional),
  );
  return { needed, unneeded };
}

/** Every file under `dir`, as paths from it with `/`. */
function files(dir: string): string[] {
  return readdirSync(dir, { recursive: true, withFileTypes: true })
    .filter((entry) => entry.isFile())
    .map((entry) => relative(dir, join(entry.parentPath, entry.name)).split(sep).join("/"));
}

const LICENSE = /^(licen[sc]e|copying|notice)/i;

/** Whether a file of a package is of use to the running program. Node-RED's own packages are taken whole (the
 * editor shows their documents, and their TypeScript files tell its code editor what a function may use). */
function isOfUse(path: string): boolean {
  const name = posix.basename(path);
  if (LICENSE.test(name) || path.includes("/@node-red/")) return true;
  return !/\.(map|md|markdown|ts|mts|cts)$/.test(name);
}

/** The package a file of `node_modules` belongs to. */
function owner(path: string): string {
  const parts = path.split("/");
  const at = parts.lastIndexOf("node_modules") + 1;
  return parts.slice(0, at + (parts[at]?.startsWith("@") ? 2 : 1)).join("/");
}

/** The archive's files: our program, the examples as a package of their own, and the packages. */
function contents(needed: Map<string, Locked>): Map<string, Buffer> {
  const found = new Map<string, Buffer>();
  found.set("package.json", readFileSync(join(SOURCE, "package.json")));
  for (const name of files(join(SOURCE, "src"))) {
    if (/\.(d|test)\.ts$/.test(name)) continue;
    const text = readFileSync(join(SOURCE, "src", name));
    // The editor's page loads it, and a browser reads JavaScript only.
    if (name === "editor.ts") found.set("src/editor.js", Buffer.from(stripTypeScriptTypes(text.toString())));
    else found.set(`src/${name}`, text);
  }
  for (const name of files(join(SOURCE, "tower"))) {
    found.set(`node_modules/tower-playground/${name}`, readFileSync(join(SOURCE, "tower", name)));
  }
  for (const name of files(join(SOURCE, "node_modules"))) {
    const path = `node_modules/${name}`;
    if (!needed.has(owner(path)) || !isOfUse(path)) continue;
    if (path.endsWith(".node")) throw new Error(`${path} is compiled: it would need a build for each system`);
    found.set(path, readFileSync(join(SOURCE, path)));
  }
  return new Map([...found].sort(([a], [b]) => (a < b ? -1 : 1)));
}

/** A tar archive (ustar) with no dates or owners in it, so the same files make the same archive. */
function tar(contents: Map<string, Buffer>): Buffer {
  const blocks: Buffer[] = [];
  for (const [path, data] of contents) {
    const header = Buffer.alloc(512);
    // A long path is split at a slash: 155 characters of folders, 100 of the rest.
    const cut = path.length <= 100 ? -1 : path.indexOf("/", path.length - 101);
    if (cut > 155 || (cut < 0 && path.length > 100)) throw new Error(`the path is too long for the archive: ${path}`);
    header.write(path.slice(cut + 1), 0);
    header.write("0000644\0" + "0000000\0" + "0000000\0", 100);
    header.write(`${data.length.toString(8).padStart(11, "0")}\0${"0".repeat(11)}\0`, 124);
    header.write(" ".repeat(8) + "0", 148);
    header.write("ustar\x0000", 257);
    if (cut > 0) header.write(path.slice(0, cut), 345);
    const sum = header.reduce((total, byte) => total + byte, 0);
    header.write(`${sum.toString(8).padStart(6, "0")}\0 `, 148);
    blocks.push(header, data, Buffer.alloc((512 - (data.length % 512)) % 512));
  }
  return Buffer.concat([...blocks, Buffer.alloc(1024)]);
}

/** The license texts of a package's folder. */
function licenses(dir: string): string {
  if (!existsSync(dir)) return "";
  return readdirSync(dir, { withFileTypes: true })
    .filter((entry) => entry.isFile() && LICENSE.test(entry.name))
    .map((entry) => readFileSync(join(dir, entry.name), "utf8").trim())
    .join("\n\n");
}

function notices(all: Map<string, Locked>, nodeLicense: string): string {
  const sections = [...all]
    .map(([path, { version, license }]) => ({
      title: `${path.slice(path.lastIndexOf("node_modules/") + "node_modules/".length)} ${version ?? ""}`,
      license: license ?? "see below",
      text: licenses(join(SOURCE, path)),
    }))
    .sort((a, b) => (a.title < b.title ? -1 : 1));
  const seen = new Set<string>();
  const parts = sections
    .filter(({ title }) => !seen.has(title) && seen.add(title))
    .map(({ title, license, text }) => `## ${title}\n\nLicense: ${license}\n${text ? `\n${fenced(text)}\n` : ""}`);
  return [
    "# What the Flows page is made of\n\nNode.js, and Node-RED with its dashboard and the packages they use. " +
      "TOWER Playground runs them as a program of their own.\n",
    `## Node.js ${NODE}\n\n${fenced(nodeLicense.trim())}\n`,
    ...parts,
  ].join("\n");
}

const fenced = (text: string): string => `\`\`\`text\n${text.replaceAll("```", "'''")}\n\`\`\``;

/** Download a build of Node.js, check it, and give the program and its license. */
async function node(build: string): Promise<{ program: string; license: string }> {
  const name = `node-v${NODE}-${build}`;
  const archive = join(CACHE, name);
  const want = SHA256[build];
  const good = (data: Buffer): boolean => createHash("sha256").update(data).digest("hex") === want;
  if (!existsSync(archive) || !good(readFileSync(archive))) {
    console.log(`Downloading ${name}`);
    const answer = await fetch(`https://nodejs.org/dist/v${NODE}/${name}`);
    if (!answer.ok) throw new Error(`${name}: HTTP ${answer.status}`);
    const data = Buffer.from(await answer.arrayBuffer());
    if (!good(data)) throw new Error(`${name} does not have the checksum written in scripts/flows.ts`);
    mkdirSync(CACHE, { recursive: true });
    writeFileSync(`${archive}.part`, data);
    renameSync(`${archive}.part`, archive);
  }
  const folder = name.replace(/\.(tar\.gz|zip)$/, "");
  const program = build.startsWith("win") ? "node.exe" : "bin/node";
  const wanted = [`${folder}/${program}`, `${folder}/LICENSE`];
  // Windows' own tar reads a zip as well; the one of Git, which may come first in the PATH, does not.
  const tool = process.platform === "win32" ? join(process.env["SystemRoot"] ?? "C:\\Windows", "System32", "tar.exe") : "tar";
  execFileSync(tool, ["-xf", name, ...wanted], { cwd: CACHE, stdio: "inherit" });
  return { program: join(CACHE, folder, program), license: readFileSync(join(CACHE, folder, "LICENSE"), "utf8") };
}

async function main(): Promise<void> {
  const at = process.argv.indexOf("--target");
  const target = at < 0 ? undefined : process.argv[at + 1];
  const wanted = builds(target);

  execFileSync("npm", ["ci", "--omit=dev", "--omit=optional", "--ignore-scripts", "--no-audit", "--no-fund"], {
    cwd: SOURCE,
    stdio: "inherit",
    shell: process.platform === "win32", // `npm` is a .cmd file there
  });
  const { needed, unneeded } = packages();
  const programs = await Promise.all(wanted.map(node));

  const plain = tar(contents(needed));
  const hash = createHash("sha256").update(plain).digest("hex").slice(0, 12);
  const version = needed.get("node_modules/node-red")?.version;
  const packed = gzipSync(plain, { level: 9 });

  rmSync(OUT, { recursive: true, force: true });
  mkdirSync(OUT, { recursive: true });
  const archive = `node-red-${version}-${hash}.tar.gz`;
  writeFileSync(join(OUT, archive), packed);
  const [first, second] = programs;
  if (!first) throw new Error("no Node.js");
  const program = join(OUT, wanted[0]?.startsWith("win") ? "node.exe" : "node");
  if (second) execFileSync("lipo", ["-create", first.program, second.program, "-output", program]);
  else cpSync(first.program, program);
  writeFileSync(join(OUT, "THIRD-PARTY-NOTICES.md"), notices(new Map([...needed, ...unneeded]), first.license));
  const mb = (bytes: number): string => `${(bytes / 1e6).toFixed(0)} MB`;
  console.log(`${archive}: ${needed.size} packages, ${mb(packed.length)} (${mb(plain.length)} unpacked); Node.js ${NODE}`);
}

await main();
