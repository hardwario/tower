// npm's known vulnerabilities in what the Flows page runs (node-red/package-lock.json): moderate and worse
// fail, as in the app's own packages, except the ones named here with the reason.
//
//   just gui flows-audit          (a part of the root's `just audit`)
//
// Node-RED pins exact versions, so a fixed version of something it uses comes sooner through `overrides` in
// node-red/package.json: take it there, run `just gui flows-test`, and drop it once Node-RED names it itself.

import { spawnSync } from "node:child_process";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const SOURCE = join(dirname(fileURLToPath(import.meta.url)), "..", "node-red");

/** What has no fixed version that fits, and why it may stay. Not needed any more: it fails, and goes. */
const KNOWN: Record<string, string> = {
  domutils: "cheerio (the html node) works with its version 3 only; a hostile page can keep a flow busy, no more",
  "css-what": "cheerio again; it reads selectors, and those are the user's own",
};
/** npm brings its packages in its own archive, so only a newer npm changes them. Node-RED runs it to install
 * nodes the user picked. */
const IN_NPM = "node_modules/npm/";

interface Advisory {
  title: string;
  severity: string;
  url: string;
}

const npm = spawnSync("npm", ["audit", "--json"], {
  cwd: SOURCE,
  encoding: "utf8",
  shell: process.platform === "win32", // `npm` is a .cmd file there
});
const answer = JSON.parse(npm.stdout) as {
  vulnerabilities?: Record<string, { nodes: string[]; via: (Advisory | string)[] }>;
  message?: string;
};
if (!answer.vulnerabilities) throw new Error(`npm audit: ${answer.message ?? npm.stdout}`);

const bad: string[] = [];
const seen = new Set<string>();
for (const [name, { nodes, via }] of Object.entries(answer.vulnerabilities)) {
  const advisories = via.filter((v) => typeof v !== "string").filter((v) => v.severity !== "low");
  // The rest only use a package that has one.
  if (!advisories.length) continue;
  seen.add(name);
  const where = nodes.filter((path) => !path.startsWith(IN_NPM));
  if (!where.length) console.log(`known: ${name}, inside npm`);
  else if (KNOWN[name]) console.log(`known: ${name}: ${KNOWN[name]}`);
  else bad.push(`${name} (${where.join(", ")})`, ...advisories.map((a) => `  ${a.severity}: ${a.title}, ${a.url}`));
}
bad.push(...Object.keys(KNOWN).filter((n) => !seen.has(n)).map((n) => `${n} is fixed: take it out of KNOWN`));
if (bad.length) {
  console.error(bad.join("\n"));
  process.exit(1);
}
