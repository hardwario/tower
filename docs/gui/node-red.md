# Node-RED: what it did for TOWER users, and what the GUI does with it

> **Revised 2027-01-01 (D46): Node-RED is part of TOWER Playground.** This page is the survey behind D21, which
> had left it out. Its findings and measurements hold; its conclusion does not. What is built is T83 in
> [TASKS.md](../../TASKS.md): Node-RED and its dashboard in every installer, started when somebody first opens the
> Flows page, next to the core that works without it.

The previous TOWER generation (BigClown, then HARDWARIO with the C SDK `twr-sdk`) shipped Node-RED
inside its desktop app, HARDWARIO Playground. This page records what Node-RED was in Playground,
every flow we could find that users were given or built with it, what each kind of flow needs, and
how the new TOWER GUI (Tauri + Svelte, no code yet: T36) could serve the same needs without
bundling Node-RED, why Playground bundled it and what changed since. It ends with decision D21 in
[TASKS.md](../../TASKS.md): the GUI does not bundle Node-RED.

Surveyed 2026-12-08 and 2026-12-09, D21 decided 2026-12-09. Apart from D21 nothing here is a
commitment; the GUI has no design yet.

## Summary

- Node-RED in Playground was **host-side automation over MQTT**, nothing else. It never touched
  the firmware or generated code (code generation was a separate Blockly tool, see *Playground*
  below), and pairing, flashing and the gateway were Playground's own code.
- The **61 distinct flows** found (documentation, STEM course, Hackster projects, GitHub repos,
  the forum) are small: median 6 nodes; one flow has more than 42 (a 10-tab smart-home demo of
  about 300 nodes, built by repeating one pattern per room). No flow uses a subflow; 27 contain
  any JavaScript, 9 more than 30 lines of it.
- **About 70 % of them** need only what a GUI would offer anyway or a small rule engine: watch
  MQTT, display values, switch things, simple rules with timing, notifications and webhooks,
  stored history. With a dashboard reachable from a phone, about 75 %.
- **The remaining quarter** is integrations with other ecosystems (Alexa, HomeKit, Google
  Assistant, IKEA, Azure, Twitter) and genuinely custom logic (games, HTTP to other devices,
  shell commands, a custom heat-map view). Most of it is demos by HARDWARIO itself.
- **Decision (D21, 2026-12-09):** no bundled Node-RED. The core of the app works on its own: a
  dashboard generated from the property tables, general rules, history, with base examples. The
  rest composes from outside: an external Node-RED or Home Assistant over the documented MQTT
  API, history over a local REST API, with a guide and example flows for the new topics. The core
  stays clean enough to hack (rules written in Rust remain possible).
- **Why it changed:** Playground bundled Node-RED because in Electron it was nearly free. A Tauri
  app has no Node.js at run time (Vite needs it only to build), so Node-RED would bring a second
  runtime of its own, roughly 75 MB or more per installer against 20 to 24 MB.

## Node-RED in Playground

HARDWARIO Playground 2.0.0 (its repository is now in `github.com/hardwario/tower-legacy`, with its history in the ZIP): Electron 28, React 18,
Vite. What its Node-RED was:

| Aspect | What Playground did | Where |
|---|---|---|
| Runtime | `require("node-red")` (3.1) **in the Electron main process**, on an Express server at `127.0.0.1:1880`; an instance already on that port is used instead | `src/background/NodeREDWorker.js` |
| Storage | `userDir = <userData>/node-red`; `flows.json` written on every Deploy, with one previous copy (`.flows.json.backup`) and no versioning; no context store configured, so flow context and the dashboard's chart data live in memory and are gone after a restart; a migration rewrites old `mqtt-broker` nodes | same |
| Editor in the UI | an always-visible background iframe of `http://127.0.0.1:1880/`; the app's other pages open as modals over it | `src/render/App.tsx` |
| Dashboard | `node-red-dashboard` 3.x served by Node-RED at `/ui`; Playground 1.x had an iframe tab for it (added 2018-05-28), 2.0 only lists the URL in Settings | `src/render/components/Settings.tsx` |
| Broker | Aedes, embedded, TCP 1883 + WebSocket 9001, without persistence (retained messages are lost when the app quits); a broker already on 1883 is used instead; the *Messages* page keeps the last 50 messages in the window | `src/background/MqttBroker.js`, `src/render/hooks/useMqttLog.ts` |
| Starter content | `flows.json`: `mqtt in node/#` to a debug node, an empty dashboard (no widgets); library flows Climate, CO2, Motion Monitor, Power Controller, three voice examples | `src/assets/node-red/` |
| Palettes | `@hardwario/node-red-contrib-hardwario`, `node-red-dashboard`, Azure IoT Central, Blynk (two), IFTTT, Ubidots | `package.json` |
| Packaging fix | Node-RED's registry patched so palette example flows load from outside `app.asar` | `patch/patch.js` |

Three details matter for what a replacement must do:

- `@hardwario/node-red-contrib-hardwario` 1.0.1 contains **no nodes** (`"node-red": {"nodes":
  {}}`): only example flows and an icon. There never were HARDWARIO-specific nodes; flows used
  plain `mqtt in` / `mqtt out` with hand-typed topics such as
  `node/climate-monitor:0/thermometer/0:0/temperature`.
- The voice examples use `hardwario-voice` / `hardwario-scene` from
  `@hardwario/node-red-contrib-hardwario-voice`, which Playground does not install: they open as
  unknown nodes. The forum shows the same failure for other palettes (`unknown: ubidots_out`,
  forum topic 352).
- **Nothing kept history.** Values over time lived only in the dashboard's memory. Durable
  history was always somewhere else: `mqtt2influxdb` into InfluxDB with Grafana, or a cloud
  service (the *History* category below).

**Code generation was not Node-RED.** "HARDWARIO Blockly" (npm `hardwario-blockly-dev` 1.0.11,
2023, no linked source repository) turned a Blockly workspace into `application.c` from YAML
templates of `twr_` SDK calls, cloned `hardwario/twr-skeleton`, built it locally with cmake,
ninja and `arm-none-eabi-gcc`, and handed the binary to Playground's flasher. Playground 2.0 still
starts its server (port 8000) but no longer shows it. It is out of scope here.

### Why Playground bundled it

Node-RED started outside. The 2017 BigClown documentation (`github.com/wooferx/doc.bigclown.com`,
`docs/node-red.md`) had users install Node.js and run `sudo npm install -g --unsafe-perm
node-red` on their computer or on the Raspberry Pi hub; the hub image (`bc-raspbian` v1.0.1)
shipped Mosquitto and `bc-gateway`, not Node-RED. Playground's first commit is from 2018-05-25,
"Add NodeRED" followed on 2018-05-27. No document gives the reasons, but the code shows them:

- **In Electron it was nearly free.** Electron's main process is Node.js, so Node-RED was one npm
  dependency started in-process (`RED.init`, `RED.start`): no second runtime, nothing for the
  user to install.
- **It came wired.** The broker on `127.0.0.1:1883`, starter flows with the broker node set up,
  the editor in the *Functions* tab: a STEM lesson could say "open Functions and import this".
- **It was the dashboard.** Playground had no dashboard of its own; widgets came from
  `node-red-dashboard`.

Playground also accepted an external one: with port 1880 (or 1883) already taken it started
nothing and showed whatever was listening there.

## How the flows were found

- **Documentation sources, cloned and parsed:** `github.com/hardwario/website-hardwario-stem`
  (stem.hardwario.com: projects and STEM lessons), `github.com/hardwario/website-hardwario-docs`
  (docs.hardwario.com), `github.com/robertrongen/bc-developers` (a mirror of the 2019
  developers.hardwario.com; the original repository is gone), `github.com/synaptiko/bc-website`
  (the 2017 BigClown site), `github.com/wooferx/doc.bigclown.com` (2017).
- **Hackster.io** project pages of HARDWARIO and BigClown, read through web.archive.org
  snapshots (Hackster answers automated requests with 403), and the GitHub gists they link.
- **GitHub repositories** with flow files: `github.com/hardwario/twr-*` (now in `tower-legacy`), and the HARDWARIO project
  repositories now under `github.com/SmejkalJakub/`.
- **Archived pages** (web.archive.org) of developers.hardwario.com, tower.hardwario.com and
  docs.hardwario.com, and **forum.hardwario.com** threads about Node-RED.

Every JSON array of Node-RED nodes in those sources was extracted, configuration nodes (broker,
dashboard tabs and groups, credentials) left out, and duplicates merged (the same flow is often
in several projects, or in two languages); two near-identical copies were merged by hand. That
leaves 61 flows. Each was classified by hand by its main need. About 22 further STEM projects
describe their flows only in prose and screenshots; they are not counted, but match the same
categories (alarm arming toggles with a Blynk notification, a terrarium setpoint, small games).

## Categories: what each kind of flow needs, and how without Node-RED

| Category                                    | Flows   | What it needs from Node-RED                                                                     | Without Node-RED, in the TOWER GUI                                                                                             | Covered                       |
| ------------------------------------------- | ------- | ----------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------ | ----------------------------- |
| **Inspect**: watch topics, support snippets | 3 (5%)  | `mqtt in` → `debug`                                                                             | the MQTT explorer (planned for the GUI anyway)                                                                                 | yes                           |
| **Display**: show values                    | 8 (13%) | `mqtt in` → `ui_gauge`, `ui_chart`, `ui_text`                                                   | dashboard cards generated from the node's property table                                                                       | yes                           |
| **Control**: switch, set, send              | 5 (8%)  | `inject`, `ui_button`, `ui_slider`, `ui_switch` → `mqtt out`                                    | dashboard controls from the property table; node management (pairing) is a page of the app                                     | yes, except free text (below) |
| **Rule**: one condition → action            | 8 (13%) | `switch` / `change` / a short `function` → `mqtt out` or a toast                                | the rule engine: *when* a property crosses, equals or changes, *then* set a property or notify                                 | yes                           |
| **Timing**: delays, durations, periodic     | 5 (8%)  | `delay`, `trigger`, `inject` with an interval or cron, a counter in flow context                | the rule engine's timing: delay, "for longer than", "N events within T", schedule, a sequence of actions                       | yes                           |
| **History**: store values elsewhere         | 4 (7%)  | `http request` / `https-node` / `mysql` / `ubidots_out` with a formatting `function`            | history kept by the app (SQLite), CSV / XLSX export; a webhook action for a cloud sheet                                        | mostly                        |
| **Notify**: push or webhook                 | 9 (15%) | `http request` to IFTTT, `ifttt out`, `blynk-ws-out-notify`                                     | OS notifications, and a generic webhook action (IFTTT and phone-push services take one)                                        | yes                           |
| **Phone**: Blynk as the mobile UI           | 4 (7%)  | `blynk-ws-in-write` / `blynk-ws-out-write`                                                      | only if the app serves its dashboard to phones on the LAN (open question)                                                      | open                          |
| **Ecosystem**: other platforms              | 7 (11%) | Alexa, HomeKit, Google Assistant, IKEA Trådfri, Azure IoT, Firebase, Twitter nodes              | out of the app: Home Assistant or Node-RED, external, over the MQTT API                                                        | no, by design                 |
| **Custom**: real programs                   | 8 (13%) | many `function` nodes with state, `exec`, HTTP + XML to other devices, `ui_template`, many tabs | out of the app (external Node-RED); later maybe rules written in Rust; a module-specific widget where the need is a view        | no                            |

In-app coverage: Inspect to Notify, **42 of 61 flows (69 %)**; with a phone dashboard 46 (75 %).
External by design: 15 (25 %).

### What TOWER already does that flows used to do

Part of the old wiring worked around the previous system and has no counterpart to build:

| A flow did | TOWER today |
|---|---|
| `inject` buttons to `gateway/.../pairing-mode/start`, `nodes/get`, `nodes/purge` (the same 12-node snippet opens 8 STEM projects) | `tower nodes add`, `list`, `remove`, the `node_*` RPCs; a page of the GUI |
| `change` nodes rewriting topics and wrapping payloads in quoted JSON strings | typed properties; every value is JSON of its declared type |
| setpoint against temperature, then the relay (2019 thermostat) | `radio_thermostat` does it on the node (setpoint, mode, weekly program, demand) |
| `rbe` deadband before publishing | the node's `temperature-delta` |
| a `delay` between commands ("one text command per radio packet", forum topic 366) | the gateway's downlink queue |
| click and hold recognised from counters | the `button` event: `press`, `release`, `click`, `hold` (counting double clicks still needs a rule) |

### Gaps the GUI alone cannot close

- **Free text to a node.** Two flows send composed strings to a display (a clock to an LED
  matrix; a `WIFI:T:..;S:..;P:..` string for a QR code on the LCD). TOWER's property types are
  `Bool`, `Number` and `Enum` (`crates/protocol/src/props.rs`); a text property would be a
  protocol change, not a GUI feature.
- **A view per unusual module.** The Infra Grid flow unpacks an 8x8 thermal image and draws a
  heat map with `ui_template`. In TOWER this would be a widget for that module's kind, once the
  module has an app.

## The flows

Sources:
- **stem** `github.com/hardwario/website-hardwario-stem`
- **docs** `github.com/hardwario/website-hardwario-docs
- **bcd** `github.com/robertrongen/bc-developers`
- **bcw** `github.com/synaptiko/bc-website`
- **bcdoc** `github.com/wooferx/doc.bigclown.com`
- **hk** `hackster.io/<path>` (read through web.archive.org)
- **gist** `gist.github.com/<id>` (linked from Hackster)
- **sj** `github.com/SmejkalJakub/<repo>`
- **hw** `github.com/hardwario/<repo>`
- **wb** a web.archive.org snapshot
- **forum** `forum.hardwario.com/t/<n>`. Nodes: functional nodes, configuration nodes not counted.

| # | Flow | Source | Nodes | What it does | Notable Node-RED use |
|---|---|---|---|---|---|
| | **Inspect** | | | | |
| 1 | Quick tutorial | bcw `content/doc/basics/quick-tutorial.md` | 2 | every topic to the debug pane | `mqtt in`, `debug` |
| 2 | LCD thermostat, watch | stem `projects/radio-lcd-thermostat.md` | 2 | the thermostat's topics to debug | `mqtt in`, `debug` |
| 3 | Working directory | forum 671 | 3 | finds Node-RED's directory to place dashboard icons | `exec pwd` |
| | **Display** | | | | |
| 4 | Quick tutorial, gauge | bcw `content/doc/basics/quick-tutorial.md` | 3 | temperature on a gauge | `ui_gauge` |
| 5 | VOC sensor | stem `projects/radio-voc-sensor.md` | 6 | 3 values, 3 gauges | `ui_gauge` |
| 6 | Lesson 104 | stem `stem/lesson-104/L104-experiment.md` | 8 | gauges and charts | `ui_gauge`, `ui_chart` |
| 7 | IAQ monitor (lesson 105) | stem `stem/lesson-105/L105-experiment.md` | 10 | 5 values, 5 gauges | `ui_gauge` |
| 8 | Lesson 106 | stem `stem/lesson-106/L106-experiment.md` | 2 | a value on a chart | `ui_chart` |
| 9 | Lesson 107 | stem `stem/lesson-107/L107-experiment.md` | 4 | 2 values as text | `ui_text` |
| 10 | Non-invasive climate monitor | hk `jakub-smejkal/hardwario-non-invasive-monitoring-climate-monitor-544ffc` | 12 | 6 values, 6 gauges | `ui_gauge` |
| 11 | Rotation monitor | hk `jakub-smejkal/hardwario-non-invasive-monitoring-rotation-monitor-050ab0` | 3 | encoder rotation, gauge and chart | `ui_gauge`, `ui_chart` |
| | **Control** | | | | |
| 12 | Gateway control snippet | stem `projects/radio-lcd-thermostat.md` (and 7 other projects) | 12 | buttons: pairing start/stop, list nodes, purge | `inject` → `mqtt out` |
| 13 | Smart LED strip | stem `projects/radio-smart-led-strip.md` | 22 | 20 buttons for colours, effects, brightness | `inject`, `change` (topic placeholder) |
| 14 | Fingerprint sensor | sj `twr-radio-fingerprint-sensor` | 5 | lock state on a switch, switch back to the node | `ui_switch` |
| 15 | QR Wi-Fi terminal | sj `twr-radio-qr-wifi-terminal` | 10 | form fields build a Wi-Fi QR string for the LCD | `ui_text_input`, `ui_dropdown`, `function` |
| 16 | Music player | sj `twr-radio-music-player` | 42 | buttons and sliders drive a player node; Blynk mirror | `ui_button`, `ui_slider`, 11 `function` with counters, Blynk |
| | **Rule** | | | | |
| 17 | Lesson 106, threshold | stem `stem/lesson-106/L106-experiment.md` | 4 | value over a limit → toast | `switch`, `ui_toast` |
| 18 | Lesson 107, colour by temperature | stem `stem/lesson-107/L107-experiment.md` | 6 | one node's temperature over 25 °C turns another node's LED strip red, else blue | `switch`, `change`, `mqtt out` |
| 19 | Pulse counter (lesson 108) | stem `stem/lesson-108/L108-experiment.md`; hk `330935/hardwario-pulse-counter-15ce72` | 7 | count on text and chart; toast at 30 and 70 | `switch`, `ui_toast` |
| 20 | Soil sensor (lesson 109) | stem `stem/lesson-109/L109-experiment.md` | 14 | 3 moisture levels → LED colour, temperature → relay | `switch` (3 rules), `change`, `ui_gauge` |
| 21 | LCD thermostat 2019 | bcd `projects/radio-lcd-thermostat.md` | 13 | setpoint vs temperature → relay; Blynk | `inject` 1 s poll, flow context, JSONata |
| 22 | Mailbox | gist `96d15213475b0b53b54fccd2013fab4b` (hk `hubmartin/easy-mail-box-notification-to-your-phone-fe6169`) | 11 | two door sensors set a "mail" flag; Blynk push | flow context, `ui_switch`, Blynk notify |
| 23 | Stop the mold | hk `164810/stop-the-mold-with-hardwario-iot-kit-climate-module-d01b1f` | 3 | humidity > 60 → push | `function` (5 lines), Blynk notify |
| 24 | Key code | hw `twr-radio-key-code` | 7 | code `1234` → relay pulse; Blynk push and unlock | `function` (19 lines), Blynk |
| | **Timing** | | | | |
| 25 | Door sensor, duration | stem `projects/radio-door-sensor.md` | 12 | how long the door is open; at 22:00 an alert if it is open | `inject` every 1 s and cron `00 22 * * *`, flow context, 2-output `function` |
| 26 | Click counter | forum 316 | 6 | single, double, triple click from event counts | `function` counter, `trigger` 2 s window |
| 27 | LED matrix clock | gist `1bcca873db55165ff283221b54c86ae3` | 6 | current time to an LED matrix every few seconds | `inject` interval, `function` |
| 28 | Fridge monitor | sj `twr-radio-fridge-monitor` | 8 | light above 20 lx for too long → alert | `function` counters (25 lines), Blynk |
| 29 | Scary pumpkin | gist `9adf981645ae29f6a399149a50f432b2` (hk `117975/scary-iot-pumpkin-with-motion-triggered-servo-dbdce5`) | 19 | motion → LED effects and servo, then reset | `delay` 3 s and 1200 s, Ubidots in/out |
| | **History** | | | | |
| 30 | IAQ logger (lesson 105) | stem `stem/lesson-105/L105-experiment.md` | 15 | 4 values into flow context, POST to Google Sheets | 8 `change`, `http request` |
| 31 | Google Sheets | bcd `integrations/google-sheets.md` | 10 | values to a sheet | 4 `function`, `https-node` |
| 32 | Ubidots | bcd `integrations/ubidots.md` | 3 | values to Ubidots (a cloud dashboard) | `function` (15 lines), `ubidots_out` |
| 33 | InfluxDB | forum 163 | 6 | values as InfluxDB line protocol over HTTP | `function`, `http request` |
| | **Notify** | | | | |
| 34 | Wireless push button (2017) | bcw `content/doc/projects/wireless-push-button.md` | 3 | press → IFTTT | `http request` |
| 35 | Wireless motion detector (2017) | bcw `content/doc/projects/wireless-motion-detector.md` | 4 | motion → IFTTT, delayed 30 s | `delay` |
| 36 | Wireless flood detector (2017) | bcw `content/doc/projects/wireless-flood-detector.md` | 3 | flood → IFTTT | `http request` |
| 37 | Radio push button | stem `projects/radio-push-button.md` | 3 | press → IFTTT | `http request` |
| 38 | Radio motion detector | stem `projects/radio-motion-detector.md` | 4 | motion → IFTTT, delayed 30 s | `delay` |
| 39 | Radio flood detector | stem `projects/radio-flood-detector.md` | 3 | flood → IFTTT | `switch`, `ifttt out` |
| 40 | Radio door sensor, IFTTT | stem `projects/radio-door-sensor.md` | 3 | door opened → IFTTT | `switch`, `ifttt out` |
| 41 | Push the button | bcd `projects/push-the-button.md`; hk `359450/push-the-button-f7e7c4` | 3 | press → Blynk push | Blynk notify |
| 42 | Smart doorbell | sj `bcf-radio-smart-doorbell` | 3 | ring → Blynk push | Blynk notify |
| | **Phone** | | | | |
| 43 | Radio climate monitor | bcd `projects/radio-climate-monitor.md`; hk `360778/radio-climate-monitor-96de57` | 6 | 3 values to the Blynk app | Blynk write |
| 44 | Radio CO2 monitor | bcd `projects/radio-co2-monitor.md` | 9 | 4 values to the Blynk app | Blynk write |
| 45 | Blynk LED strip and relay | docs `tower/platform-integrations/blynk-app.md` | 15 | phone colour, brightness and effect widgets → LED strip | 7 `function` (74 lines), flow context |
| 46 | Door lock | sj `twr-radio-door-lock` | 3 | phone button → unlock | Blynk in, `function` |
| | **Ecosystem** | | | | |
| 47 | Amazon Alexa | bcd `integrations/amazon-alexa.md`; hk `119238/lights-up-step-by-step-guide-to-alexa-controlled-led-strip-44ac5c` | 7 | voice colour → LED strip | `switch` on `payload.hue`, Alexa node |
| 48 | Google Assistant | bcd `integrations/google-assistant.md` | 17 | voice queries answered from cached values | 5 `function`, Blynk |
| 49 | HomeKit and Siri | docs `tower/platform-integrations/homekit-and-siri.md` | 2 | temperature to HomeKit | `template`, homekit node |
| 50 | Firebase | bcd `integrations/firebase.md` | 4 | values to Firebase | `firebase modify` |
| 51 | Azure IoT Central | wb `developers.hardwario.com/integrations/azure-iot-central` (2020) | 8 | values to Azure IoT | `function`, `azureiothub` |
| 52 | Shock sensor → IKEA light | gist `1a26862c2b7d59c9495050010a1ac8c4` (hk `hubmartin/wireless-shock-sensor-sense-opening-doors-or-windows-020105`) | 6 | shock → Trådfri light on, off after 3 s | `delay`, `tradfri-out` |
| 53 | Twitter doorbell (2017) | bcdoc `docs/doorbell.md` | 4 | ring → tweet | `json`, `template`, `twitter out` |
| | **Custom** | | | | |
| 54 | Smart home | sj `BP-codes`, `Node-RED flows/flows.json` (2021) | ~300 | 10 tabs, one per room: values to text, charts, Blynk and MySQL; thermostats; IKEA lights | 60 `change`, 19 `function` (136 lines), `rbe`, `link`, `mysql` |
| 55 | NETIO LCD monitor | sj `twr-radio-netio-lcd-monitor` | 36 | polls NETIO sockets over HTTP, parses XML, shows and toggles them on the LCD | `http request`, `xml`, 92 lines JS |
| 56 | Night lamp | sj `bcf-radio-night-lamp` | 32 | light events only within a time window, sliders, Blynk | 14 `function` (57 lines) |
| 57 | Turris MOX LCD monitor | sj `twr-radio-turris-lcd-monitor` | 14 | router status from shell commands to the LCD, reboot | 4 `exec` |
| 58 | Infra Grid heat map | sj `bcf-radio-infragrid-sensor` | 7 | unpacks the 8x8 thermal image, draws a heat map | 92 lines JS, `ui_template` |
| 59 | Light control of LED strip | sj `bcf-radio-light-control`; hk `159159/hardwario-iot-kit-light-control-of-led-strip-7fe73c` | 13 | button orientation picks an effect, hold steps brightness, click cycles colours | 6-way `switch`, flow context, 39 lines JS |
| 60 | Colour game | sj `bcf-radio-color-game` | 14 | random colour and its name to strip and LCD | 4 `function`, `delay` |
| 61 | Presenter | hw `twr-radio-presenter` | 8 | tilt → next / previous slide on a PC | 48 lines JS |

## Node types across the 61 flows

| Node type | Nodes | Flows |
|---|---|---|
| `mqtt in` | 151 | 54 |
| `function` | 99 | 27 |
| `mqtt out` | 56 | 22 |
| `change` | 123 | 22 |
| `inject` | 48 | 15 |
| `switch` | 40 | 14 |
| `debug` | 17 | 13 |
| `ui_gauge` | 29 | 9 |
| `http request` | 11 | 8 |
| Blynk write (out / in) | 59 / 32 | 8 / 7 |
| Blynk notify | 11 | 7 |
| `ui_chart` | 23 | 6 |
| `delay` | 7 | 5 |
| `ui_text` | 41 | 5 |
| `json` | 6 | 4 |
| `ui_text_input` | 12 | 4 |
| `ui_switch`, `ui_slider` | 3, 6 | 3, 3 |
| `ifttt out`, `ui_toast`, `template`, `ubidots_out`, `ui_dropdown`, `exec` | | 2 each |
| `trigger`, `rbe`, `link in/out`, `xml`, `mysql`, `ui_template`, `ui_button`, `ui_numeric`, `https-node`, `firebase modify`, `azureiothub`, `twitter out`, `tradfri-out`, IKEA, `ubidots_in` | | 1 each |

The smart-home demo (54) alone holds 60 of the `change`, 38 of the Blynk writes, 36 of the
`ui_text` and 17 of the `ui_chart` nodes. **Never found:** subflows, `split` / `join`, e-mail,
Telegram, `file`, `ui_form`. InfluxDB and Grafana were normally fed without Node-RED (the
`mqtt2influxdb` daemon in the 2019 and current docs); flow 33 is the exception.

## How users built them

- 2017 to 2021 documentation: a flow as one line of JSON in a code block, imported with
  *Menu, Import*, then *Deploy*. Topics hard-coded to aliases (`node/door-sensor:0/...`).
- The current STEM projects: step by step with screenshots ("drag an `mqtt in` node from the
  network section"), JavaScript pasted into a `function` node; no JSON given.
- The forum: import failures from palettes Playground does not install (topic 352), how to
  install nodes (topic 565), where Node-RED's directory is (topic 671), and pacing commands to a
  node (topic 366). Several users moved to Home Assistant or Node-RED on a Raspberry Pi.

**The old flows do not carry over to TOWER** in any variant: topics are now
`tower/nodes/0x0000ab12/state/temperature/climate` with `{"value": .., "ts": ..}` payloads
instead of `node/<alias>/thermometer/0:0/temperature` with bare values, names are not in topics,
and management is RPC on `gateway/cmd` ([MQTT API](../cli/mqtt-api.md)). Whatever is chosen,
the examples have to be rewritten.

## The GUI without Node-RED

### Dashboards

TOWER nodes describe themselves: each kind's property table (`tower_protocol::props`) gives
every value's name, type (`Bool`, `Number { min, max, decimals, unit }`, `Enum(names)`) and
access (state, control, event, setting). A Rust back end linking `tower-protocol` knows all of it
(the MQTT API does not publish the tables), so a widget is chosen from the type instead of wired
by hand:

| Property | Default widget |
|---|---|
| `Number` state | value with its unit, sparkline, chart; a gauge between `min` and `max` |
| `Number` control or setting | slider or number field within `min`, `max`, `decimals` |
| `Bool` control or setting | switch |
| `Enum` control or setting | segmented control or select of the names |
| event | event log, counter, last seen |
| node health | RSSI, last uplink, battery, queued downlinks |

A dashboard is data (pages, cards, widgets bound to a node address and a property), stored by
the app; pairing a node creates its card, the user rearranges it.

### History

The back end stores every state and event in SQLite (tower-bridge's way), so charts survive
restarts and export works. From outside, history is read through a local REST API on
tower-bridge's model (`/api/v1`, with an OpenAPI description): off by default, loopback only
unless the network is allowed, a token on every request, read-only unless changes are allowed.
MQTT alone can't serve it: a retained topic holds only the latest value. The database schema becomes a
public interface only once it has settled over a few iterations of a working app.

### Rules

A rule runs in the Rust back end (so it works with the window closed, as tower-bridge's alerts
do) and is edited as a form, not as wiring:

- **when**: a property crosses, equals or changes; an event; N events within a time; a state
  that lasts longer than a time; a schedule (time of day, weekdays, interval);
- **and only if**: another property's value, a time window;
- **then**: set a property (a value, a toggle, the next of a list, a step up or down), wait,
  notify (OS notification), call a webhook (URL, method, a template of the values).

That covers the Rule, Timing and Notify categories, the History webhooks and the counters most
`function` nodes held.

The engine is kept apart from the UI, so the core stays clean enough to hack: a crate with no
Tauri or Svelte dependency, a pure state machine like the gateway engine
(`crates/mqtt/src/engine.rs`). Property changes, events and expired timers go in, actions come
out, and the service carries them out (MQTT, notifications, webhooks). A rule made in the GUI is
data the engine runs. Rules written in Rust are not planned before a working app shows whether
users want them, but nothing in the design should stand in their way: a type implementing the
same rule interface, compiled into the app or a headless runner, unit-tested without hardware.

### Composable from outside

Ecosystem integrations and custom programs go to tools built for them (Home Assistant, a
Node-RED the user runs) through the app's interfaces:

- the MQTT API: live values, events, control, node management ([MQTT API](../cli/mqtt-api.md));
- the REST API: history (above);
- webhooks: rules calling out.

Every value the dashboard shows and every action a rule takes goes through the MQTT API, so an
outside tool can do the same; what outside tools lack today is the property tables (*Open
questions*). Beyond that, the app's part is documentation: a guide to connecting Node-RED to the
TOWER broker and example flows on the new topics.

## Bundling Node-RED in a Tauri app

### What changed since Playground

The new app follows tower-bridge (Tauri 2, Svelte 5, a Rust back end), which removes the reasons
Playground had (*Why Playground bundled it*):

- **No Node.js at run time.** A Tauri app is a Rust binary and the system's WebView. Vite needs
  Node.js only to build the front end, whose HTML, JS and CSS are then embedded in the binary:
  tower-bridge 1.1.1 is built that way and its installers hold no Node.js (24 MB on macOS,
  universal; 20 MB on Windows). A bundled Node-RED would bring its own Node.js as a sidecar
  process (Tauri's `externalBin`).
- **The core can do the dashboard and the rules itself.** Playground's flows handled bare values
  on hand-typed topics; TOWER nodes describe themselves (`tower_protocol::props`), so a Rust back
  end can generate the widgets, run rules with the window closed (as tower-bridge's alerts do)
  and keep history.
- **The broker and the API are already there.** `tower gateway` hosts a broker (rmqtt), and its
  topic tree is a documented, versioned interface; an external Node-RED needs one broker node
  pointed at `127.0.0.1:1883`.
- **tower-bridge already has the outside interfaces:** GUI, CLI and headless service as front
  ends of one service crate, and a local REST API (*History*).
- **Node-RED moved on.** Playground stayed on Node-RED 3.1 and `node-red-dashboard` 3.x,
  deprecated in 2024. Node-RED is at 5.0.10; the dashboard's successor is FlowFuse's Dashboard 2.0
  (`@flowfuse/node-red-dashboard`, Vue), so bundled dashboards would be a rewrite anyway.

What a sidecar would add, measured 2026-12-09:

| Part | Size |
|---|---|
| Node.js 26.15.0 LTS, the download per platform | 32 to 57 MB; a universal macOS app needs two |
| Node-RED 5.0.10 with Dashboard 2.0 1.39.0 | 514 npm packages, 243 MB installed, 48 MB compressed; one native module (bcrypt), built per platform |
| Together | roughly 75 MB or more per installer, against 20 to 24 MB today |

### Pros and cons

Measured against what the app should be: a core that works on its own with base examples,
composable from outside, hackable.

| | Node-RED bundled (sidecar) | Not bundled |
|---|---|---|
| **Solid core** | features can hide in flows, as Playground's dashboard did; when Node-RED broke (a palette, port 1880), they broke with it | everything the core needs is in the app; base examples (dashboards, rules) ship with it |
| **Composable from outside** | adds nothing an external Node-RED can't do over the same broker; pins users to the bundled version | the MQTT and REST APIs are the way in, for Node-RED, Home Assistant or scripts; users pick their tools and versions |
| **Hackable** | custom logic without Rust, in a visual editor; flows are hard to test or version (one backup file) | the rule engine is a crate without UI dependencies; rules written in Rust stay possible, tested with `cargo test` |
| **Beginners** | one click to a visual editor; lessons can rely on it | who wants Node-RED installs it (Node.js, Docker, a Home Assistant add-on) |
| **Size** | roughly 75 MB or more per installer | 20 to 24 MB |
| **Security** | the editor is a web server that runs any program (`exec` node), with no login unless configured; 514 npm packages run on users' machines | only the app's own interfaces, under the access rules tower-bridge's API already has |
| **Maintenance** | Node.js and Node-RED security releases become app releases; the sidecar and its native module signed and notarised per platform; an npm tree to audit next to the front end's | the guide and the example flows follow the MQTT API |
| **Run time** | a second process and web server to start, watch and stop; port conflicts | one process |

What not bundling gives up is a visual editor one click away. The app can make up for most of
it: rules as forms, and a *Connect* page with the broker address, the login and the example
flows to copy, linking to a Node-RED that already answers at `127.0.0.1:1880`.

### What it came to (2027-01-01, T83)

| | Estimated | Built |
|---|---|---|
| Node-RED with its dashboard | 243 MB installed, 48 MB compressed | 104 MB, 26 MB compressed: without what only builds the dashboard (`gui/scripts/flows.ts`) |
| A native module for each platform | bcrypt | none: Node-RED 5 uses the JavaScript one, so one archive is for every system |
| Signing and notarising the sidecar | ours | Node.js keeps the signature of its makers |
| Port conflicts | | the next free port from 1880 on |
| The editor without a login | | a token and a guard in front of it ([security model](../security-model.md), 4.4.2) |

How it runs is in the [design](design.md), *Flows*; how it is used in [Flows](flows.md).

## Decision D21 (decided 2026-12-09, revised 2027-01-01)

Revised by D46: the app bundles Node-RED, in the form of option (b) below, with Dashboard 2.0 and a page of its own.
The maintainer's reason: it is a key component of Playground. What follows is the decision as it was made.

**Does the TOWER GUI bundle Node-RED? (a) No.**

The core works on its own: the dashboard generated from the property tables, general rules with
timing, OS notifications, webhooks, history with export and an MQTT explorer, with base
examples. That covers about 70 % of the surveyed flows. Integrations and custom programs compose
from outside: an external Node-RED or Home Assistant over the MQTT API, history over the REST
API, with a guide and example flows. The core is kept clean enough to hack: rules written in
Rust and a public database schema stay possible, to be decided once a working app shows whether
users need them.

Why: the flows that need Node-RED are a quarter of what was found, mostly HARDWARIO's own demos;
what users built is display, switching and simple rules, which the property tables let the app
do better than wiring. And the reasons Playground had for bundling are gone (*Bundling Node-RED
in a Tauri app*).

The options weighed:

- **(a)** as above;
- **(b)** (a) plus an optional Node-RED sidecar for automation only (no dashboards), connected to
  the built-in broker, off by default: the custom quarter inside the app, at the cost above. It
  stays possible later without changing (a): the broker and the MQTT API are the same;
- **(c)** the Playground model: Node-RED bundled for automation and dashboards (Dashboard 2.0),
  the app a frame around it. Least to build at first, but every widget wired by hand, and the
  cost paid by every user.

## Open questions

- **A dashboard on the phone.** Blynk was the phone UI of 4 flows directly and of most alarm
  projects in prose. Should the app serve its dashboard to phones on the LAN (with the access
  rules the embedded broker already has)?
- **Text properties.** Sending composed text to a display (flows 15 and 27) needs a string
  property type in `tower_protocol::props`.
- **The property tables on the API.** The app links the tables from `tower-protocol`; an
  outside tool sees only topic names and values, not types, ranges or units. Publishing each
  kind's table (or Home Assistant's MQTT discovery) would let outside dashboards be generated
  too.
- **After a working app (D21):** rules written in Rust by users, and the database schema as a
  public interface.

## Not reached

- **Hackster** listings are JavaScript-only and the live site refuses automated requests, so the
  list of HARDWARIO projects there is incomplete. Projects with no flow because they have no
  archived copy: LED strip thermometer, heating control, pool monitor, soil moisture, radio CO2
  monitor (Hackster version), Excel Online integration, power outage alarm. Archived empty:
  Ubidots with a Raspberry Pi, LoRa tester, flashing from Android.
- **doc.bigclown.com** in web.archive.org (the index answered 503); its GitHub copy was used.
- **Users' own flows**, which never left their computers. The forum is the only window into them.
