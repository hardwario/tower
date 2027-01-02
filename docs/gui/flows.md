# Flows: Node-RED in TOWER Playground

[Node-RED](https://nodered.org/) is an editor in which blocks are connected into flows: what a node of the kit
reports goes in on the left, and something happens on the right. TOWER Playground brings it with everything it
needs; nothing is installed and nothing is downloaded.

Node-RED calls its blocks *nodes* too. In this guide a **node** is a board of the kit, and a **block** is what the
editor connects.

## First steps

1. Open **Flows** in the menu and press **Turn on Flows**. The first time takes up to a minute.
2. The editor opens with a first flow, *First steps*. Click the button of a node: the event shows in the *Debug*
   panel on the right (the icon with the beetle).
   **Dashboard**, beside **Editor** at the top of the page, shows the last temperature that came.
3. Change something and press **Deploy** on the top right. Only what is deployed runs.

From then on the flows run whenever the app does, whichever page is open, and stop when it is closed. The button on
the right of the page's head turns Flows off; the flows stay and run again when it is turned on.

**Open in browser** opens the same editor in a larger window. It works only from the app: the address alone asks for
a key.

## The examples

The menu on the top right of the editor, **Import**, **Examples**, **tower-playground**:

| Example | What it does |
|---|---|
| *Temperature chart* | Every thermometer of every node as a line of one chart, on the Dashboard |
| *Button switches a relay* | A click of any node's button switches the relays of all actuator nodes; a switch on the Dashboard does too |
| *Motion calls a web address* | Motion calls an address on the web, and the other way round: an address of your own, which other programs on this computer call |

Press **Deploy** after the import. What an example draws is on the **Dashboard** of the same page.

## How a flow talks to the nodes

Through MQTT. Two blocks do all of it, *mqtt in* and *mqtt out*, with the server **TOWER Playground**, which is set up
already: it is the app's broker, with its login, and it follows the app's settings. The topics, in short (the whole
list is the [MQTT API](../cli/mqtt-api.md)):

| To | Block | Topic | Message |
|---|---|---|---|
| know what the nodes measure | *mqtt in* | `tower/nodes/+/state/#` | `{"value": 21.5, "ts": 1700000000}` |
| know what happened | *mqtt in* | `tower/nodes/+/event/+` | `{"value": "click", "count": 42, ...}` |
| switch or set something | *mqtt out* | `tower/nodes/0x0000cd34/set/power-relay` | `true`, `21.5`, `"auto"` |
| ask the gateway for something | *mqtt out* | `tower/gateway/cmd` | a request, see the MQTT API |

- `+` stands for any node. The address of one is on the **Nodes** page, and **Messages** shows every message as it
  comes, which is the fastest way to find a topic.
- The value is in `msg.payload.value`: a *change* block that sets `msg.payload` to `msg.payload.value` gives the bare
  number.
- Leave *Retain* off in an *mqtt out* block that sets something.
- The prefix is `tower`, unless it was changed in the app's settings.
- After Deploy and after a start, the last value of each topic comes again, and more than once where the topics of
  several blocks overlap (`state/#` and `state/temperature/+`). An event is not kept and comes once. Only a broker
  outside the app may send a copy of it for each such block; then give the blocks topics that don't overlap.

## When something does not work

- **The log** (the button with the scroll in the page's head) shows what Node-RED and the blocks say.
- **A flow that ends Node-RED** (an error nobody catches, most often in a *function* block or an added one) is tried
  twice. After that the app shows the flows without running them, so that they can be repaired: change the one at
  fault, press Deploy, and all of them run again.
- **Restart** starts Node-RED again. The editor waits for it and keeps what was not deployed.

## More blocks

The menu of the editor, **Manage palette**, **Install**. This needs the internet. An added block is a program by
somebody else which runs with your rights on your computer: install what you know. Most of them work; the few that
need to be compiled want the developer tools of your system.

## Your flows as files

They are in the folder `flows` of the app's data folder (macOS: `~/Library/Application Support/com.hardwario.tower`,
Linux: `~/.local/share/com.hardwario.tower`, Windows: `%LOCALAPPDATA%\com.hardwario.tower`): `flows.json`, the logins
of the blocks in `flows_cred.json`, and the added blocks. An update of the app leaves them alone.

To take a flow to another computer, use **Export** and **Import** in the editor's menu. `flows_cred.json` keeps
passwords in plain text: do not give that file away.

## Flows from the previous HARDWARIO Playground

Export them there, import them here, then change three things.

**The server.** Open any *mqtt* block and choose **TOWER Playground** as its server.

**The topics.** The new nodes describe themselves, so their topics are of one form. The address (`0x...`) takes the place
of the node's old name.

| | Previous kit | Now |
|---|---|---|
| Button | `node/push-button:0/push-button/-/event-count` | `tower/nodes/0x.../event/button` |
| Temperature, Core Module | `node/.../thermometer/0:1/temperature` | `tower/nodes/0x.../state/temperature/system` |
| Temperature, Climate Module | `node/.../thermometer/0:0/temperature` | `tower/nodes/0x.../state/temperature/climate` |
| Humidity | `node/.../hygrometer/0:4/relative-humidity` | `tower/nodes/0x.../state/humidity` |
| Illuminance | `node/.../lux-meter/0:0/illuminance` | `tower/nodes/0x.../state/illuminance` |
| Pressure | `node/.../barometer/0:0/pressure`, in Pa | `tower/nodes/0x.../state/pressure`, in hPa |
| CO2 | `node/.../co2-meter/-/concentration` | `tower/nodes/0x.../state/co2` |
| Motion | `node/.../pir/-/event-count` | `tower/nodes/0x.../event/motion` |
| Power Module relay | `node/.../relay/-/state/set` | `tower/nodes/0x.../set/power-relay` |
| Relay Module | `node/.../relay/0:0/state/set` | `tower/nodes/0x.../set/signal-relay` |
| LED strip | `node/.../led-strip/-/effect/set`, `color/set`, `brightness/set` | `tower/nodes/0x.../set/strip-effect`, `strip-color`, `strip-brightness` |
| Pairing | `gateway/usb-dongle/pairing-mode/start` | the **Nodes** page, or `tower/gateway/cmd` |

**The message.** It was the bare value (`24.69`); now it is an object with the value and its time. Put a *change* block
behind the *mqtt in* block that sets `msg.payload` to `msg.payload.value`, and the rest of the flow works as before. An
event comes with what happened (`"click"`, `"hold"`) in place of a count.

**The dashboard.** The old dashboard blocks (`node-red-dashboard`) are no longer maintained by their makers. The app has
their successor, Dashboard 2.0, with the same kinds of widgets; they have to be placed again. *Temperature chart* is an
example to start from.

## What is different from Node-RED installed by hand

- It listens on this computer only. Nobody on the network reaches the editor, the dashboard or an *http in* block.
- The editor opens only from the app ([security model](../security-model.md), 4.4.2).
- Its versions come with the app: Node.js and Node-RED are updated by updating the app.
- It needs macOS 13.5 or later (Node.js does); the rest of the app runs on macOS 11 as well.

A Node-RED that is installed elsewhere works with TOWER too: point its *mqtt* blocks at the app's broker.
