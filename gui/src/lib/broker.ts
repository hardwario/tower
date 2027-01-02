// Who can reach the broker, as a person chooses it: the address in the settings (`broker.bind`) taken
// apart and put together, and what has to be true before the service takes it. Pure, unit-tested.

import type { Settings } from "./types";

export interface Listens {
  /** `local`: this computer alone. */
  where: "local" | "network";
  host: string;
  port: string;
}

export function listens(bind: string): Listens {
  const at = bind.lastIndexOf(":");
  const host = at < 0 ? bind : bind.slice(0, at);
  return {
    where: /^(127\.|\[::1\]$)/.test(host) ? "local" : "network",
    host,
    port: at < 0 ? "" : bind.slice(at + 1),
  };
}

/** The same address, reachable from elsewhere or from this computer alone. */
export function listenOn(bind: string, where: Listens["where"]): string {
  const now = listens(bind);
  return now.where === where ? bind : `${where === "local" ? "127.0.0.1" : "0.0.0.0"}:${now.port}`;
}

export const isPort = (text: string | number) => /^\d+$/.test(String(text)) && Number(text) >= 1 && Number(text) <= 65_535;

/** What is still wrong with it: the key of its text (`settings.problems`). */
export type Problem = "port" | "halfLogin" | "needsLogin" | "needsEncryption" | "host" | "prefix";

/** The service checks the same (`Settings::check`); here it is said in the app's language, and before. */
export function problemOf(
  s: Pick<Settings, "broker" | "remote" | "prefix"> & { gateway: Pick<Settings["gateway"], "mode"> },
): Problem | null {
  if (/[+#\0]|^\$/.test(s.prefix)) return "prefix";
  const half = (login: { username: string; password: string | boolean }) => !login.username.trim() !== !login.password;
  if (s.gateway.mode === "remote") {
    if (!s.remote.host.trim()) return "host";
    if (!isPort(s.remote.port)) return "port";
    return half(s.remote) ? "halfLogin" : null;
  }
  const { where, port } = listens(s.broker.bind);
  if (!isPort(port)) return "port";
  if (half(s.broker)) return "halfLogin";
  if (where === "local") return null;
  if (!s.broker.username.trim()) return "needsLogin";
  return s.broker.tls_identity.trim() || s.broker.allow_plaintext ? null : "needsEncryption";
}
