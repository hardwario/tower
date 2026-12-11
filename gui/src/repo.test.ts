/// <reference types="node" />
import { execSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

/** Files of gui/ and docs/gui/ (relative to gui/): tracked plus new ones that are not ignored. */
function files(): string[] {
  try {
    return execSync("git ls-files --cached --others --exclude-standard -- . ../docs/gui", {
      encoding: "utf8",
    })
      .split("\n")
      .filter(Boolean);
  } catch {
    return [];
  }
}

const TEXT = /\.(rs|ts|js|mjs|svelte|html|css|md|json|toml|ya?ml|svg|sh|plist)$/;

describe("repository", () => {
  // AGENTS.md, "Writing style": use a comma, a semicolon, a colon or two sentences.
  it("has no em or en dashes", () => {
    const listed = files();
    expect(listed).toContain("package.json");
    const offenders: string[] = [];
    for (const file of listed.filter((f) => TEXT.test(f) && !f.endsWith("package-lock.json"))) {
      let text: string;
      try {
        text = readFileSync(file, "utf8");
      } catch {
        continue; // deleted but not yet staged
      }
      text.split("\n").forEach((line, i) => {
        if (/[\u2013\u2014]/.test(line)) offenders.push(`${file}:${i + 1}: ${line.trim()}`);
      });
    }
    expect(offenders).toEqual([]);
  });

  // One release line (D23): the app's npm version is the workspace's, which tower-gui and
  // tower-cli inherit; the release workflow checks the tag against both.
  it("has the workspace version in package.json", () => {
    const pkg = JSON.parse(readFileSync("package.json", "utf8")).version;
    const cargo = readFileSync("../Cargo.toml", "utf8");
    const workspace = /^\[workspace\.package\][^[]*?^version\s*=\s*"([^"]+)"/m.exec(cargo)?.[1];
    expect(pkg).toBe(workspace);
  });
});
