// Development preview: runs the app in a plain browser with a mocked backend (no Tauri, no
// hardware). `npm run dev`, then open http://localhost:1420/preview.html. The UI smoke test
// (scripts/ui-smoke.mjs) drives the same page.

import { mockIPC } from "@tauri-apps/api/mocks";
import { mount } from "svelte";
import App from "./App.svelte";
import pkg from "../package.json";

mockIPC((cmd) => {
  switch (cmd) {
    case "plugin:app|version":
      return pkg.version;
    default:
      throw new Error(`preview: no mock for the command ${cmd}`);
  }
});

const target = document.getElementById("app");
if (!target) throw new Error("#app missing");

export default mount(App, { target });
