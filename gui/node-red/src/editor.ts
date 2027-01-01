// Runs in the page of Node-RED's editor. It tells the app's window whether there are changes that were not
// deployed, so the window can ask before it closes: the editor asks by itself only in a browser.

interface Editor {
  events: { on(event: "workspace:dirty", heard: (state: { dirty: boolean }) => void): void };
}

(() => {
  if (window.parent === window) return;
  const { RED } = window as unknown as { RED: Editor };
  // Only the app's window can hold this page in a frame (the page's `frame-ancestors`).
  RED.events.on("workspace:dirty", ({ dirty }) => window.parent.postMessage({ towerFlows: { dirty } }, "*"));
})();
