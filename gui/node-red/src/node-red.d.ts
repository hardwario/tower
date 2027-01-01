// What we use of Node-RED, which ships no types.

declare module "node-red" {
  import type { IncomingMessage, Server, ServerResponse } from "node:http";

  type Handler = (req: IncomingMessage, res: ServerResponse, next: (error?: unknown) => void) => void;

  interface LogMessage {
    level: number;
    type?: string;
    name?: string;
    id?: string;
    msg: unknown;
  }

  interface Red {
    init(server: Server, settings: Record<string, unknown>): void;
    start(): Promise<void>;
    stop(): Promise<void>;
    readonly events: { on(event: string, heard: () => void): void };
    readonly httpAdmin: Handler;
    readonly httpNode: Handler;
  }

  const RED: Red;
  export type { Handler, LogMessage };
  export default RED;
}
