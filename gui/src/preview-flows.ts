// What the Flows page shows in the browser preview in place of Node-RED's editor: it says whether there are
// changes that were not deployed, as the real one does (node-red/src/editor.ts).

const say = (dirty: boolean) => window.parent.postMessage({ towerFlows: { dirty } }, "*");

document.querySelector("input")?.addEventListener("input", () => say(true));
document.querySelector("button")?.addEventListener("click", () => say(false));
