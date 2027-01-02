import { readdirSync, readFileSync } from "node:fs";
import path from "node:path";
import { describe, expect, it } from "vitest";
import { starter } from "./starter.ts";

const EXAMPLES = path.join(import.meta.dirname, "../tower/examples");

describe("the starter flow", () => {
  it("holds the same shared blocks as the examples", () => {
    const own = new Map(starter("en", "tower/").map((node) => [node.id, node]));
    const shared = new Set<string>();
    for (const file of readdirSync(EXAMPLES)) {
      const flow = JSON.parse(readFileSync(path.join(EXAMPLES, file), "utf8")) as { id: string }[];
      for (const node of flow) {
        if (!own.has(node.id)) continue;
        expect(node, `${file}: ${node.id}`).toEqual(own.get(node.id));
        shared.add(node.id);
      }
    }
    expect([...shared].sort()).toEqual(["tower-broker", "tower-dashboard", "tower-page", "tower-theme", "tower-tls"]);
  });

  it("has every block its blocks name, in every language", () => {
    for (const language of ["en", "cs", "sk", "de", "pl"] as const) {
      const nodes = starter(language, "tower/");
      const ids = new Set(nodes.map(({ id }) => id));
      // The broker's own field `broker` is an address.
      for (const node of nodes.filter(({ type }) => type !== "mqtt-broker")) {
        for (const key of ["z", "broker", "ui", "theme"]) {
          if (typeof node[key] === "string") expect(ids, `${node.id}.${key}`).toContain(node[key]);
        }
      }
    }
  });
});
