// Node-RED's settings, as TOWER Playground runs it. Node-RED's own file (`settings.js`) is not used: what is
// set here is what the Flows page promises (closed to others, the user's files in one folder, the app's look).

import path from "node:path";
import type { LogMessage } from "node-red";
import { type Config, say } from "./protocol.ts";

const LOG_LEVELS: Record<number, "error" | "warn" | "info"> = { 10: "error", 20: "error", 30: "warn", 40: "info" };

/** Who the editor says is logged in: its settings are kept under this name. */
export const USER = "TOWER Playground";

/** The settings for `config`; `here` is the folder of this program, with the script of the editor's page. */
export function settings(config: Config, here: string): Record<string, unknown> {
  return {
    // Node-RED's own start fills these in; the dashboard reads them.
    httpAdminRoot: "/",
    httpNodeRoot: "/",

    // The user's folder.
    userDir: config.dir,
    flowFile: "flows.json",
    flowFilePretty: true,
    // The logins in `flows_cred.json` are plain text in a folder only the user can read, as the app's own
    // settings are: a key beside the file would protect nothing, and without one Node-RED makes one and
    // warns about it. A lost key loses every login.
    credentialSecret: false,

    // The editor and its API take the app's token and nothing else: there is no user to log in as.
    adminAuth: {
      type: "credentials",
      users: [],
      tokens: async (token: string) =>
        token === config.token ? { username: USER, permissions: "*" } : null,
    },

    // A flow that never ends would stop every other one, and the editor to repair it with.
    globalFunctionTimeout: 10,
    safeMode: config.safe,
    // Nodes may use other npm packages in their code, as the lessons do.
    functionExternalModules: true,

    telemetry: { enabled: false, updateNotification: false },
    diagnostics: { enabled: false },
    runtimeState: { enabled: true, ui: true },

    editorTheme: {
      page: { title: "TOWER Flows", scripts: path.join(here, "editor.js") },
      // The page around it says Flows already; here it says whose editor this is.
      header: { title: "Node-RED" },
      // The app shows its own first steps, and it is not Node-RED's version that the user updates.
      tours: false,
      projects: { enabled: false },
      palette: { catalogues: ["https://catalogue.nodered.org/catalogue.json"] },
    },

    logging: {
      // Its standard output carries our lines; what it would print goes to the page's log instead.
      console: { level: "off" },
      app: {
        level: "info",
        metrics: false,
        audit: false,
        handler: () => (message: LogMessage) => {
          const level = LOG_LEVELS[message.level];
          if (level) say({ log: { level, text: line(message) } });
        },
      },
    },
  };
}

/** One log message as a line: the node it is about, then what it says. */
function line({ type, name, id, msg }: LogMessage): string {
  const text =
    msg instanceof Error ? (msg.stack ?? msg.message) : typeof msg === "string" ? msg : JSON.stringify(msg);
  return type ? `[${type}:${name || id}] ${text}` : text;
}
