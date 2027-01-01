import { describe, expect, it } from "vitest";
import { CODE_LIVES_MS, Codes, refusal } from "./guard";

const PORT = 1880;
const ask = (url: string, headers: Record<string, string> = {}, method = "GET") =>
  refusal({ method, url, headers: { host: `127.0.0.1:${PORT}`, ...headers } }, PORT);

describe("who may ask Node-RED", () => {
  it("programs of this computer and its own pages may", () => {
    expect(ask("/flows")).toBeNull();
    expect(ask("/flows", { host: `LOCALHOST:${PORT}` })).toBeNull();
    expect(ask("/flows", { origin: `http://127.0.0.1:${PORT}`, "sec-fetch-site": "same-origin" }, "POST")).toBeNull();
    expect(ask("/", { "sec-fetch-site": "none", "sec-fetch-mode": "navigate" })).toBeNull();
  });

  it("another name for this computer may not (DNS rebinding)", () => {
    for (const host of ["example.com", `example.com:${PORT}`, "127.0.0.1", "127.0.0.1:80", `127.0.0.1.nip.io:${PORT}`]) {
      expect(ask("/", { host }), host).toBe("another host name");
    }
    expect(refusal({ method: "GET", url: "/", headers: {} }, PORT)).toBe("another host name");
  });

  it("a page of another site may not, whatever it asks for", () => {
    for (const origin of ["https://example.com", "null", "http://127.0.0.1:8080", `https://127.0.0.1:${PORT}`, `http://localhost:${PORT}`]) {
      expect(ask("/comms", { origin }), origin).toBe("another origin");
    }
  });

  it("another site may open the pages, and only those", () => {
    const opened = { "sec-fetch-site": "cross-site", "sec-fetch-mode": "navigate" };
    for (const page of ["/", "/?access_token=1", "/dashboard", "/dashboard/nodes", "/open/123"]) {
      expect(ask(page, opened), page).toBeNull();
      expect(ask(page, { ...opened, "sec-fetch-mode": "no-cors" }), page).toBe("another page");
      expect(ask(page, opened, "POST"), page).toBe("another page");
    }
    // An `http in` block is no page: a link on another site must not run a flow.
    for (const other of ["/motion", "/flows", "/dashboards", "/opened"]) {
      expect(ask(other, opened), other).toBe("another page");
      expect(ask(other, { ...opened, "sec-fetch-site": "same-site" }), other).toBe("another page");
    }
  });
});

describe("the codes for the browser", () => {
  it("open once, and not for long", () => {
    const codes = new Codes();
    codes.add("a", 0);
    codes.add("b", 0);
    expect(codes.use("c", 1)).toBe(false);
    expect(codes.use("a", CODE_LIVES_MS - 1)).toBe(true);
    expect(codes.use("a", CODE_LIVES_MS - 1)).toBe(false);
    expect(codes.use("b", CODE_LIVES_MS)).toBe(false);
  });
});
