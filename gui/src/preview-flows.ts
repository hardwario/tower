// What the Flows page shows in the browser preview in place of Node-RED's editor: it says whether there are
// changes that were not deployed, as the real one does (node-red/src/editor.ts).

const say = (dirty: boolean) => window.parent.postMessage({ towerFlows: { dirty } }, "*");

const flow = document.querySelector("input");
flow?.addEventListener("input", () => say(true));
document.querySelector("button")?.addEventListener("click", () => say(false));
// Somebody was faster than this script.
if (flow?.value) say(true);
