// Which page is open. A page that leads to another one (the console of a board) sets it here.

export type Tab =
  | "dashboard"
  | "nodes"
  | "rules"
  | "flows"
  | "history"
  | "messages"
  | "devices"
  | "console"
  | "connect"
  | "settings"
  | "manual";

// The Nodes page is the first one built (T41); the Dashboard becomes the start page in T43.
class Nav {
  tab = $state<Tab>("nodes");
}

export const nav = new Nav();
