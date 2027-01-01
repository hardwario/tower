# TOWER Playground: design

The product and the front end of TOWER Playground (T36): the sidebar and the pages, the
banners, the dashboard generated from the property tables, the structure of the Svelte front
end, the IPC contract between the webview and the app, i18n and testing, and the seven phases
of its delivery. The back end (`crates/hub` and the crates under it) is described by its code and,
in its place among the other parts, by [the architecture](../architecture.md).

**Status (2026-12-09; decisions updated 2026-12-10).** A design written before any GUI code exists.
Nothing in it is a commitment except the [decisions](../decisions.md) D21 to D26 and D29 to D33 (D34 is
open, in [TASKS.md](../../TASKS.md)). The visual style and the front-end structure are tower-bridge's
(`github.com/hardwario/tower-bridge`, 1.1.1); its files are cited by name.

## The shape

TOWER Playground is one window (1060 x 820, minimum 780 x 560, native title bar) with
tower-bridge's shell verbatim: a 208 px sidebar, 60 px when folded; no router and no modals: a
page shows its list, or an inline editor or sub-view with "Back" in the page head. Every value on
screen is a retained MQTT state the back end mirrors; every action is an MQTT `set` or a
`gateway/cmd` RPC the back end sends, so the MQTT explorer always shows what the GUI did. The
dashboard is data in `dashboard.json`, generated from the property tables in
`tower_protocol::props`.

## Closing the window

The window is the app, and it behaves the same on macOS, Windows and Linux (D30, 2026-12-10):

- The window opens at every launch; closing it quits the app, as do Cmd+Q and Ctrl+Q. A second
  launch while it runs brings the window to the front.
- Two things hold it open: a board that is being flashed (it says so, and closes by itself after that), and
  changes in the Flows editor that were not deployed (it asks once).
- There is no tray icon. The OS habits differ (macOS keeps an app alive in the Dock after its
  last window closes; Windows and Linux quit unless the program sits in the tray), and on Linux
  the tray belongs to the desktop: stock GNOME shows tray icons only with an extension. A design
  that needs the tray to get back to the window or to quit would strand those users.
- While the app is closed nothing runs: no gateway, no rules, no history, no API. The Rules page
  and the manual say so ("rules run while TOWER Playground is open").
- "Open at login" (Settings, General) opens the window at login, which keeps rules running on a
  desktop that stays on. Unattended automation (a Raspberry Pi, a server) is the headless hub of
  D26: `tower gateway --service` running the store, the rules and the API, with the app attached
  remotely.

## The sidebar and the pages

The sidebar: the brand logo (the symbol when folded, reversed in dark); the navigation, in
order: **Dashboard** (gauge), **Nodes** (radio), **Rules** (bell), **Flows** (`flow`), **History**
(table), **Messages** (`message`), **Devices** (plug), **Console** (`terminal`), **Connect**
(new icon `link`), **Settings** (sliders), **Manual** (book); badges: Nodes = the count of nodes needing attention (unnamed, or silent
beyond 3 x their heartbeat), Devices = 1 while the dongle needs flashing (`wrong_firmware`,
`schema_mismatch`); the `PrefsSwitcher` (theme, language), copied; a status block: the
`StatusPill` of the gateway, then one line per node (name, health dot; a click opens the node
detail; the sidebar scrolls when 16 do not fit), then "Broker 127.0.0.1:1883" and "API on
:8181" lines; About: Documentation, Forum, Store; the version line (answers Playground's
"version in the window title" feedback); the fold button (localStorage
`tower.sidebar.collapsed`).

| Page | Purpose | Replaces in Playground |
|---|---|---|
| Dashboard | generated cards, one per node, charts, controls | the Node-RED dashboard, for what needs no design of its own |
| Nodes | pairing, the registry, rename, remove, node detail (properties by access, events, remote shell), the gateway card | Devices + Radio manager; the gateway TUI's nodes table, shell dialog, pairing menu |
| Rules | when / and only if / then rules, notifications, rule log, examples | the simple Node-RED flows; Blockly (dropped) |
| Flows | Node-RED inside the app: the editor, its dashboard, example flows (D46, T83) | Functions and Dashboard |
| History | charts and table of stored values, events, CSV / XLSX export | nothing (new) |
| Messages | the explorer: a ring of every message, filters, retained flag, pins, publish | Messages (50-message limit, no search or export: fixed) |
| Devices | USB boards: the dongle and Core Modules; flash from the matched set or a file; console; cable pairing | Firmware; `tower devices`, `tower console`, `tower nodes add --cable` |
| Connect | the broker, the REST API, tokens, example flows, Home Assistant, Node-RED | Settings' connection info |
| Settings | General, Gateway, Broker, History, API, MQTT explorer, Notifications, About | Settings |
| Manual | the bundled manual, TOC, screenshots | Help links |

Pages not yet built in a phase show "Coming in a later version" under their nav entry, so the
navigation is complete from phase 1. Dashboard comes first, as tower-bridge's Overview, with the
first-run card on it.

## Banners and the first run

`GatewayBanners.svelte` (tower-bridge's `DeviceBanners`) renders on Dashboard and Nodes, one row
per active condition, in this order:

| Condition | Level | Text (the idea) | Actions |
|---|---|---|---|
| `asking`, no dongle on USB | warning | Plug the Radio Dongle into USB | "Try the demo" when nothing was ever paired |
| `asking`, dongles on USB | warning | Choose the Radio Dongle for the gateway: each one's port and serial number | "Use as the gateway" per dongle |
| `permission_denied` | error | No access to the port; on Linux the udev rule as a `CopyBlock` the back end supplies | Retry |
| `busy` | warning | Another program holds the port (`tower gateway`?) | Retry |
| `wrong_firmware` | warning | The dongle runs {firmware}; the gateway needs `radio_gateway` | "Flash the gateway firmware" (Devices) |
| `schema_mismatch` | error | Both tag pairs; the CLI's exit 125 situation | "Flash the matched firmware" (Devices) |
| `failed` | error | The gateway could not start: {message} | Retry |
| `degraded` (remote mode) | warning | The remote gateway's dongle was unplugged; reconnects by itself | |
| broker `error` | error | The port {port} is taken | "Change the port" (Settings) |
| broker `external` not connected | warning | Cannot reach {address}: {error} | Settings |
| `api` error | error | The API port is taken | Settings |
| update available | info | Version {v} is available (dismissed per version in localStorage) | Open the release |
| `simulated` | info | Simulated mode: no hardware, data in a separate folder | |

Settings save failures keep tower-bridge's sticky strip at the top of Settings.

The first run: nothing paired and no dongle: the `asking` banner and a "Getting started" card
with three numbered steps (plug the dongle; if it is new, flash `radio_gateway` on the Devices
page; pair a node on the Nodes page) and "Try the demo"; the dongle online and no nodes: "No
nodes yet" with "Pair a node" (opens the Nodes page's pairing panel). "Try the demo" relaunches
the app in the simulated mode (`tower_hub::simulate`: a fake dongle driving the real engine and
broker; data in `<data>/simulated/`); the same mode serves CI's end-to-end run and the
maintainer's screenshots, and a scenario file sets what it plays ([simulate.md](simulate.md)).

## The gateway's dongle

One saved choice, `gateway.dongle` (a USB serial number), which only the user changes. The gateway
runs on that Radio Dongle whenever it is plugged in, in any socket, and never picks another one by
itself, not even the only one there is (the supervisor, `tower_hub`).

| State | When | Leaves it |
|---|---|---|
| `asking` | nothing is chosen, or the chosen dongle is not plugged in | the user chooses one, or the chosen one is plugged in |
| `starting` | the gateway starts on the chosen dongle, or resumes on it | it runs, or `refused` / `busy` / `lost` |
| `running` | the gateway runs on the chosen dongle | it is unplugged: `asking`, with its nodes still shown; another one is chosen: it stops, then `starting` |
| `refused` | the chosen dongle has other firmware, or two dongles have its number | the USB ports change, or it was flashed |
| `busy` | another program has its port | tried every second |
| `lost` | anything else (the broker's port taken, a crashed engine) | tried every second (the broker's port) or every 10 s; a wrong setting once it changes |
| `off` | remote mode | the mode changes |

- **"Use as the gateway"** (`UseAsGateway`) is on a Radio Dongle's card on the Devices page, when it
  answers as this app's gateway firmware, and next to each dongle in the `asking` banner. When
  another dongle is already chosen, plugged in or not, it asks once, inline, as that one's nodes go
  out of sight; otherwise one click does. In remote mode it is not offered.
- **A choice is checked first**: plugged in, no second dongle with its number, not being flashed,
  the gateway firmware of this app. While a node is being paired (an open window, by cable) it is
  refused. A refused choice shows its reason, saves nothing, and the gateway runs on.
- **A choice holds.** The previous dongle plugged in again changes nothing, and a chosen dongle that
  fails after the previous gateway stopped stays chosen.
- **A dongle without a number of ours.** Some dongles' USB bridges have only the maker's number
  (`DO00DEFS`), which does not say what the board is. The `asking` banner offers such a board too (the
  dongle's USB id, no known number), and the check tells a dongle from a node; the Devices page lists it
  once the gateway is on it. The app never advises to flash the gateway's firmware onto one.
- Every other setting of the gateway applies at once too: another prefix, mode, reset on attach or
  embedded broker stops the gateway and starts it again within seconds. The broker itself keeps running,
  its MQTT clients connected, unless its own settings are what changed.

## The pages

Each page: its purpose, what it shows, its controls, its states, what it uses from the IPC
contract below.

### Dashboard

- **Purpose**: see every node at a glance and act on it without leaving the page; the
  ready-made counterpart of a Node-RED dashboard, with no configuration: pairing a node
  creates its card. A dashboard of one's own design is made in Flows (D46).
- **Page head**: the last-update chip (the newest `ts` of any state, mono), a span
  `SegmentedControl` (1h, 6h, 24h, 7d, 30d, 90d, 365d; localStorage), "Reset zoom".
- **Body**: a 2-column grid (1 column under 860 px) of `NodeCard`s in the stored order (*Dashboard
  generation*), draggable by the handle (the rightmost tool), `animate:flip`; a maximized card
  spans both columns (Escape restores). The gateway has no card here (it lives on Nodes).
- **Controls on a card**: every Control property as its widget (`BoolControl`, `EnumControl`,
  `NumberControl`) with the pending state; the chart property select; maximize; the `TopicInfo`
  popover.
- **States**: no gateway: the banners and the "Getting started" card; no nodes: "No nodes yet"
  with "Pair a node"; a node of an unknown kind: a header-only card, "Waiting for the node to
  describe itself"; a node silent beyond 3 x its heartbeat: the health dot and the relative time
  in the header (never hidden).
- **Uses**: the retained mirror (the snapshot, then `nodes`, `node-state`, `node-event`),
  `get_history` for the sparkline and the card chart, `set_property`, `get_dashboard` /
  `save_dashboard` and the `dashboard-changed` event.
- **Deferred** (D33): property cards (several nodes in one chart), several pages, hidden
  properties, titles, the gauge style, °F.

### Nodes

- **Purpose**: pairing, the registry, rename and remove, the gateway card and the node detail
  (states, controls, settings, events, the remote shell): the first page built, and the one
  that replaces Playground's Devices tab and the gateway TUI's node features.
- **Page head**: "Pair a node" (primary), "Pair by cable" (shown when a Core Module is on USB),
  "N nodes, M online".
- **Pairing panel** (`PairingPanel`). Open: a countdown with a bar; the window select 60 s / 2 min / 5
  min / 10 min (`pairing_open` takes 1 to 600 s); the instructions as three numbered steps (hold the
  node's button 5 s, let go when its LED flashes fast, the LED stays on 2 s when it is paired; the
  pairing hold of docs/firmware/taf.md, whose timing they follow), then two hints: which button (BOOT on
  a Core Module r1, *Pair* in the menu of a node with a screen), and what to do when the LED does not
  flash (the node is still paired); Cancel. Joined: "Node 0x0000cd34 joined" and where to find and
  rename it; Done; the new row gets a "Just paired" highlight and shows "naming..." until the first
  heartbeat names it, then the name field focuses. Expired or cancelled: "No node joined", Try again.
  RPC errors verbatim with hints (a window already open; capacity 16 reached; no TRNG). Pairing stops on
  a join (Playground's feedback).
- **Cable wizard** (`CableWizard`, phase 3): port select (Core Modules only), optional name,
  Pair; the five steps stream from the `cable-pairing-progress` event; the result row appears in
  the table.
- **The table** (`NodeTable`, sortable): health dot; Name (inline rename, 16 bytes, Enter /
  Escape; an unnamed node shows its auto-name muted with "(unnamed)"); Kind (icon + label,
  "unknown" for a kind the tables do not know); Address (mono, copy); Class (sleeping /
  listening icon); Last seen (relative, absolute in the tooltip); RSSI (dBm + 4 bars); a Queued
  badge; Actions (Open, Rename, Remove with the inline confirm "Remove kitchen? Its key is
  forgotten; pair it again to use it.").
- **The gateway card** (last, not draggable): address, firmware and version, band and channel,
  serial port, session id, uptime, uplinks, queued, an ambient RSSI sparkline (phase 7), "Reboot
  the gateway" (inline confirm), "Gateway log" (the last 200 lines from `get_gateway_log`).
- **Node detail** (a sub-view with "Back"; phase 2): a header card (name editable, kind,
  address, class, health, RSSI, uplinks, queued, time synced); State (every State property with
  value, unit and relative `ts`; grouped states under their group label; a `TopicInfo` popover
  with the topic, the raw payload, Copy topic, Show in MQTT); Controls (a `PropertyWidget` per
  Control property with the pending state); Settings (a widget per setting with the hint "Saved
  in the node's EEPROM; a sleeping node takes it at its next report" and the default muted;
  local settings read-only with "USB console only"); Events (live, newest first; "Load older"
  from history in phase 4); Remote shell (`ShellDialog`: a 56-byte line, TTL select 10 min / 1 h
  / 6 h, the pending queue with Drop / Drop all, the response stream with `truncated` and the
  result codes translated; a sleeping node gets "runs at the node's next report (within
  {heartbeat})"); Danger (Remove; "Reveal key" in phase 6 with the API page's warning).
- **States**: no gateway: the banners above an empty table; the dongle online and no nodes: "No
  nodes yet" with "Pair a node"; a removed node disappears from the table at the empty retained
  record.
- **Uses**: `start_pairing`, `cancel_pairing`, `rename_node`, `remove_node`, `renew_node_key`,
  `pair_by_cable`, `reboot_gateway`, `get_gateway_log`, `send_shell`, `drop_queued`, `list_queue`,
  `reveal_key`, `set_property`; the events `pairing`, `nodes`, `node-state`, `node-event`,
  `shell-response`, `cable-pairing-progress`, `gateway-state`.
- **Playground mapping**: the port select and Connect / Disconnect are gone: the dongle is chosen once
  and found by its USB serial number (*The gateway's dongle*); connection failures are banners with the
  reason; pairing stops on a join;
  copy buttons, "Just paired" and the inline delete confirm are kept.

### Rules

- **Purpose**: the "when / and only if / then" rules a user composes, the examples, the
  notifications section and the rule log: what most old Node-RED flows did, as a form. What a
  form cannot do is a flow in Flows (D46). The data is `tower-rules`' (`crates/rules`). Rules run while
  TOWER Playground is open; the page says so under its head.
- **Page head**: "New rule"; "Examples" (the base examples, each opening the editor prefilled
  with the user's nodes substituted for the placeholder addresses).
- **List**: one card per rule: an enabled `Toggle`, the name, a generated summary sentence
  ("When kitchen temperature/climate rises above 26 °C, notify"), last fired and the count, Edit,
  Duplicate, Delete (inline confirm); a warning chip when the rule's node was removed.
- **Editor** (`RuleForm`, in place of the list; "Back" asks on unsaved changes): Name; When
  (`TriggerEditor`: the trigger type select, then its fields; property pickers
  (`PropertyPicker`) are a node select plus a property select grouped by access, with the unit;
  the value field follows the property's type: a `Toggle` for Bool, an enum select, a number
  field with unit and range); And only if (`ConditionEditor` rows: a property comparison or a
  time window); Then (`ActionEditor`: ordered rows with drag handles: set a property (value /
  toggle / next of a list / step by), wait, notify, webhook, log); footer Save, Cancel, "Test
  actions" (`test_rule_actions`, with an inline confirm naming the properties it will set);
  inline validation with the back end's messages. Durations are entered as value + unit (s / min
  / h / d) by `DurationInput` and stored `_ms`.
- **Section Notifications** (moved from tower-bridge's Alerts): the toggles of the built-in
  notifications (gateway lost or back, a node silent, a node joined while pairing), "Send test",
  the macOS "notifications blocked" hint.
- **Section Recent** (`get_rule_log`, newest first): time, rule, action, outcome; "Load more".
- **States**: no nodes yet: the examples greyed with "Pair a node first"; a rule whose node is
  gone keeps its chip until edited; the engine's `Log` outputs for skipped actions ("no current
  value", "suppressed by cooldown") appear in Recent.
- **Uses**: `get_rules`, `save_rule`, `delete_rule`, `set_rule_enabled`, `test_rule_actions`,
  `get_rule_log`; the events `rules-changed`, `rule-fired`; the kinds table from the snapshot
  for the pickers and units; `lib/rules.ts` (`summary`, `validate`, `TEMPLATES`).

### History

- **Purpose**: charts and a table of stored values, the event log, and CSV / XLSX export; what
  the old generation never had.
- **Page head**: Export CSV / Export XLSX (a save dialog, the `export-progress` strip, Reveal
  when done), Open data folder.
- **Toolbar**: a range `SegmentedControl` (the spans of the Dashboard plus Custom with two
  `datetime-local` fields, bounded by `get_data_range`); Values | Events; a series picker (node
  select with "All nodes", property select with "All numbers" or one property; a grouped name
  such as `temperature` picks every thermometer of the selected nodes).
- **Values**: one `PropertyChart` per property with one line per node (the palette, a legend
  with hide / solo, min / avg / max stats per series); then a sticky-header sortable table
  (time, one column per node and property with its unit, at most 900 buckets; a wide selection
  is paginated by column).
- **Events**: time, node, event, value, count; filters by node and event; "Load more"
  (`before_ts`).
- **States**: no data yet: "Collecting..." with the oldest timestamp once there is one; a gap in
  a series shows as a break (the store's gap rule); an export error keeps the strip with the
  message; Cancel during export.
- **Uses**: `get_data_range`, `get_history`, `get_events`, `export_csv`, `export_xlsx`,
  `export-progress`; `lib/format.ts` for the time, decimal and unit formats of the settings.

### Messages

- **Purpose**: the explorer: every message in both directions, filters, pins and a publish form;
  the replacement for Playground's Messages tab without its limits.
- **Page head**: the connection chip (the broker address, up / down), Pause / Resume, Clear,
  Export (NDJSON or CSV).
- **Toolbar**: a text filter over topic and payload (`+` and `#` wildcards work; a node select
  narrows to one node as the TUI's F7 does), direction All / Received / Sent, Retained only,
  Auto-scroll.
- **Pinned strip** (localStorage): pinned topics show their latest payload at the top.
- **The list** (`TopicList` of `MessageRow`s, a hand-written window over 500 rows): time, a
  direction arrow, a retained chip, the topic without the prefix (full topic in the tooltip,
  copy), the raw payload JSON-highlighted, QoS; row actions Copy topic, Copy payload, Pin,
  Publish again (fills the form).
- **Publish form** (`PublishForm`): topic with completion from the seen topics, a payload
  textarea with Format JSON, QoS 0 / 1, Retain (disabled with a hint for `gateway/cmd`,
  `nodes/+/set/+` and `nodes/+/shell/req`, which the bridge refuses retained), Publish; errors
  (`retain_forbidden`, the link down) inline.
- **Watching**: on the embedded broker the back end sees `#` (everything); on an external
  broker an "Also watch" filter list (`mqtt_watch` / `mqtt_unwatch`) beside the `{prefix}#`
  subscription.
- **States**: paused (the counter of messages missed while paused); empty ("No messages yet");
  the link down (the chip and the form disabled).
- **Uses**: the ring is loaded once with `get_mqtt_log` and followed by `mqtt-messages`; a
  sequence gap reloads; `mqtt_publish`, `clear_mqtt_log`, `export_mqtt_log`;
  `lib/mqtt-feed.svelte.ts` (the capped ring, the filter, the draft) and `lib/topic-filter.ts`.

### Devices

- **Purpose**: the boards on USB (the Radio Dongle and Core Modules): what each runs, flashing
  from the matched firmware set or a file, reset, cable pairing;
  the replacement for Playground's Firmware tab and for `tower devices` and `tower flash`.
- **Page head**: Refresh (the list is also polled), "Boards on USB".
- **Cards, one per board**: the product (Core Module, Radio Dongle, Core Module r1, STM32 DFU), the port
  (mono, copy), the serial, what it runs (`Describe` when the port is free, which takes a board that was
  just plugged in three to four seconds; asked again every 10 s while the answer is not TOWER firmware,
  so a board out of its bootloader shows without Refresh, and every second while its port does not open;
  "in use by the gateway"; "unknown" with the reason); actions Flash, Console, Reset, Pair by cable, "Use
  as the gateway" (*The gateway's dongle*); a chip "built from another version" on a schema tag mismatch.
- **`FlashWizard`**: (1) firmware from the bundled matched set (the images CI builds from the
  same commit: radio_button, radio_climate, radio_motion, radio_actuator, radio_thermostat,
  radio_gateway, blinky; one-line descriptions; filtered to what fits the board, "Show all" to
  override) or Browse for a `.bin`; the firmware.hardwario.com catalogue of the old Playground is
  dropped: only images from this checkout match the schema tags, which also removes the old
  "Show all" confusion (the images are bundled as Tauri resources from the `firmware` CI job's
  artifacts; a dev build falls back to downloading the release's `tower-firmware-v<version>.zip`);
  (2) confirm (the gateway pauses while its dongle is flashed; a note for the r1's DFU route);
  (3) progress Connecting (n of m) / Chip identified / Erase (pages) / Write (bytes) / Verify /
  Starting, from `tower_flasher::flash::Progress`; Cancel during Connecting; (4) done ("Flashed
  radio_climate (94 KB) in 31 s"; a node image ends with "Next: pair it on the Nodes page") or
  an error with hints (no bootloader answer; readout protected; probably unplugged; the udev
  rule; Zadig on Windows for DFU).
- **Console** on a card opens the board on the Console page.
- **States**: empty: "No TOWER boards on USB" with per-OS hints; non-TOWER ports are never
  listed; a board held by the gateway shows "in use by the gateway" and offers Flash (with the
  pause) and Console (which shares its cable). The simulated mode leaves the boards on USB alone (a real node paired
  to the simulated gateway would lose its real pairing): the page shows its refusal
  (`errors.simulated`) instead of a list.
- **Uses**: `list_devices`, `list_bundled_firmware`, `flash_firmware`, `cancel_flash`,
  `reset_device`; the events `flash-progress`, `devices-changed`; `lib/devices.ts`, and
  `lib/boards.svelte.ts`, which keeps a flash or a pairing by cable while another page is shown.

### Console

- **Purpose**: a board's console as `tower console` shows it in a terminal (D34), for a beginner too: what the
  firmware logs, its events, and its shell. Both programs run the same session
  (`tower_host::console::Session`: which line is the answer to which command, completion, restarts and
  reconnects), which does no I/O of its own.
- **One console at a time**, on any board of the Devices page. On the gateway's dongle it shares the cable: the
  bridge hands it what the dongle says and sends its lines, so the gateway goes on. On another board it takes
  the port (`busy` when another program has it). It stays open while another page is shown, steps aside while
  the board is flashed or paired by cable, and comes back.
- **The head**: the board, its firmware, the state of the link, Restart, Disconnect. A board built from another
  version says so (`mismatch`), as its frames cannot be read.
- **Log** (`LogPane`): time, level, module, text; level and text filters, Pause, Clear; events and restarts
  between the lines. Scrolled up, it stays there and counts what is new below (`FollowList`).
- **Shell** (`ShellPane`): the line, Tab (what fits; the arrows choose among several), the history with the arrow
  up, "What can it do?" (`help`), the answer with its result in words.
- **Uses**: `get_console`, `open_console`, `close_console`, `console_run`, `console_complete`,
  `console_restart`, `clear_console`; the event `console` (the state with the new lines, in batches);
  `lib/console.svelte.ts`. Opened from the page or the board's card.

### Flows

- **Purpose**: Node-RED inside the app (D46): wiring flows by hand, integrations, a dashboard of
  one's own design. For its user: [Flows](flows.md).
- **Off until the user turns it on**: what Node-RED is, and one button. From then on it runs with the app,
  whichever page is open (`settings.flows.enabled`); the button in the head turns it off. Closing the app ends
  it, like the rules.
- **The head**: Editor / Dashboard, Open in browser (the one that is shown), the log, Restart, Turn off.
- **The body**: the editor in a frame. The page stays, hidden, once it was opened, because the editor keeps what
  was not deployed; the frame is loaded again only when its address changes. Turning Flows off and closing the
  window ask when there are changes that were not deployed (the editor says so to the window,
  `node-red/src/editor.ts`).
- **States** (`FlowsState`): `off`; `unpacking` (the first start of a version); `starting`; `running {port,
  safe}`, where `safe` means that the flows ended Node-RED twice and are shown without running, until Deploy;
  `failed {why, error}` with the log below it and "Start again".
- **Uses**: `flows_address`, `open_flows {page}`, `restart_flows`, `get_flows_log`, `flows_unsaved`; the events
  `flows-state`, `flows-log`, `download`, `closing`; `lib/flows.svelte.ts`, `views/flows/FlowsLog.svelte`.

**How it runs** (`tower_hub::flows`, `gui/node-red/`). Node-RED is JavaScript, so the app brings the official
Node.js program and one archive: Node-RED, Dashboard 2.0, the packages they need (pruned of what only builds
them), and a small program of ours around them. `just gui flows` makes both from a lockfile and a pinned
checksum (`gui/scripts/flows.ts`); they are resources of the bundle beside the firmware images
(`tauri.release.conf.json`). The hub unpacks the archive once per version into the data folder
(`flows-runtime/`), starts the program, gives it its settings as the first line of its input, and reads what it
says line by line. It ends when that input closes, so nothing is left running however the app ends. A start that
dies is tried again after a second; the second short life in a row starts without running the flows, the third
is the end (`failed`); one that stops answering for 20 s is started again. The user's flows, their logins and the
nodes they add are in `flows/` of the data folder, which an update never touches.

The flows reach the app's broker, embedded or remote, through one MQTT node whose address and login are
variables (`${TOWER_MQTT_URL}`, ...), so no password is written into the flows and a change in the settings
applies by itself (Node-RED is started again). Who can open it is in the
[security model](../security-model.md), 4.4.2.

### Connect

- **Purpose**: everything an outside tool needs to compose with the app: the broker's
  address and login, the REST API and its token, a Home Assistant snippet generator, an outside
  Node-RED, a pointer to webhooks.
- **MQTT broker**: the address, "anonymous on loopback" or the login, TLS on or off, a "Serve on
  the network" link into Settings, a `CopyBlock` with `mosquitto_sub -h 127.0.0.1 -t 'tower/#'
  -v`, a topic cheat sheet with the prefix filled in, a link to the MQTT API reference.
- **REST API**: on / off, the URL, the token masked with show / copy / Regenerate, "Allow
  changes", a `curl` example, the OpenAPI link.
- **Home Assistant**: a snippet generator: a node and a property produce `mqtt: sensor:` YAML
  with `availability` on `gateway/status`, or a `switch:` with `command_topic` on `set/{prop}`;
  copy. MQTT discovery (config topics published by the bridge) stays open, as
  [node-red.md](node-red.md) says; the generator is the interim.
- **Node-RED**: a link to Flows; for a Node-RED that runs elsewhere, how to point its mqtt-broker
  node at the app's broker.
- **Webhooks**: one sentence pointing at the Rules page.
- **States**: the API off (the section shows how to turn it on); the broker external (the
  address of the remote target; the login hidden).
- **Uses**: the snapshot's `broker`, `api`, `settings`; `regenerate_token`,
  `open_link`.

### Settings

Every field of `settings.json` (`tower_hub::settings`) as a page of `Section`s of
`Field` rows (the label left, the value right, text fields 230 px; a sticky save-error strip).
Each row saves on change through `save_settings`, which returns the stored `Settings`; a
refused value (the `tower_mqtt::broker::access` policy) shows the CLI's own error text under the row.

- **General**: Language (System + the list), Theme (System / Light / Dark), Date, Time and
  Decimal formats, Open at login (the window opens at login; closing it still quits, see
  *Closing the window*), Check for updates.
- **Gateway**: Radio Dongle (the chosen one's serial number; *The gateway's dongle*), Topic prefix, Reset the
  dongle on attach.
- **Broker**: Mode Embedded / External. Embedded: Listen on Loopback only / Every interface,
  Port, Login, Password, TLS identity file (`pick_file {kind: p12}`) + password, "Allow plain
  text off loopback" with a warning, a status line. External: Host, Port, TLS, User, Password,
  CA (`pem`), Client identity (`p12`).
- **History**: Retention (7 d to 5 y), Data folder with Open, Database size.
- **API**: Enabled, Port, Allow access from the network (with HTTPS, T46: the server has no
  network listener before it), Token with show /
  copy / regenerate, Allow changes.
- **MQTT explorer**: Messages kept (1 000 to 100 000).
- **Notifications**: Gateway lost or back; A node falls silent "longer than 3 x its heartbeat";
  A node joined while pairing; Send test.
- **About**: Version, update status with Check now, third-party notices, links.

General, Gateway and About come with phase 1; Broker, History, API and the explorer size with
phase 6; Open at login with phase 7.

### Manual

Copied from tower-bridge: `marked` rendering, a TOC with scroll spy, a screenshot lightbox,
inlined diagrams, the third-party notices chapter. Source: `docs/gui/manual/<lang>.md`,
imported at build time (Vite `?raw`); the screenshots generated by
`scripts/manual-screenshots.mjs` from the preview with the simulated data, one set per language
and theme. Chapters (the first outline): Getting started (the dongle, flashing, pairing); The
pages, one chapter each; Composing from outside (MQTT, the API, Home Assistant, Node-RED,
webhooks); Troubleshooting (the banners, one entry each); About and notices. The manual of the
selected language, falling back to `en` for a language without one (the parity test fails until
every shipped language has its file). Uses nothing from the back end. Phase 7.

## Dashboard generation

How cards are generated from the property tables with no per-kind code.

### The kinds table in the snapshot

The back end sends the property tables in the snapshot (`kinds`), in the JSON shape a future
`/api/v1/kinds` serves unchanged (the access names are the MQTT API page's: `setting` is the
Rust `Param`, `local_setting` is `LocalParam`):

```ts
interface KindTable { name: string; class: "sleeping" | "listening"; time: boolean; props: Prop[] }
interface Prop { id: number; name: string; group: string | null;   // "temperature/system": group "temperature"
  ty: { kind: "bool" } | { kind: "number"; min: number; max: number; decimals: number; unit: string } | { kind: "enum"; names: string[] };
  access: "state" | "control" | "event" | "setting" | "local_setting"; default: string | null }
```

### The widget table (`props.ts`, `widgetFor(prop)`, pure, unit-tested)

| `ty` | `access` | Widget |
|---|---|---|
| number | state | `PropertyValue`: fixed `decimals`, unit, `ts`; on a card a 24 h sparkline; maximized a `TimeChart`; a gauge between min and max is a later style option; °F later |
| number | control / setting | `NumberControl`: a slider within min..max, step `10^-decimals`, plus a number field with the unit; `color` renders as a swatch + hex field (`HINTS`, the only per-name special case) |
| bool | state | `PropertyValue` pill (labels from the i18n `values` table: `demand` "Heating" / "Idle"; else On / Off) |
| bool | control / setting | `BoolControl`: a `Toggle` |
| enum | state | `PropertyValue` with the name |
| enum | control / setting | `EnumControl`: a `SegmentedControl` up to 4 names, a `select` beyond (`effect` has 18); raw names in mono unless translated |
| any | event | `EventSummary`: the last value and when, `count`, "N today" from history (phase 4) |
| any | local_setting | read-only with "USB console only" |
| unknown type (a future text) | any | the raw value in mono (the default branch keeps the "text properties" question open) |

### `NodeCard`

Header: the kind icon, the name (a link to the detail), the kind label, the health dot with the
relative last uplink, RSSI bars, the queued badge, the class icon; tools: `TopicInfo`, the chart
property select, maximize, the drag handle (rightmost). Body by kind of content, not kind of
node (a new kind needs no card code): state numbers (the first large, 40 px tabular, with its
unit; the rest as value + label pairs with group labels; bools and enums as pills), controls
(two-column `Field` rows), events (one `EventSummary` line each), the chart (a `TimeChart` of
the chosen Number state over the span, 120 px, tall when maximized, in the shared `ChartGroup`;
"Collecting..." before the first bucket). Settings live in the node detail, not on the card.

### Health

`health(node, states, now)` in `props.ts`, used by the sidebar, the table, the card and the
badge: `heartbeat` = the node's `heartbeat` state, else 900 s; `last` = the newest `ts` of any
of its states or events; online within 1.5 x, stale within 3 x, silent beyond, never without a
`ts`.

### Controls and pending

`set_property(addr, prop, value)` validates in the back end (range, settable, kind known;
errors `out_of_range`, `not_settable`, `kind_unknown`, `gateway_down`), publishes `set`,
returns `{queued: true}`. `pending.svelte.ts` records `pending[addr/prop] = {value, since}`;
the widget shows the requested value with a dashed outline and a spinner (tooltip "Waiting for
the node"; sleeping nodes: "at its next report, within {heartbeat}"); the entry clears when a
`node-state` for that property arrives with `ts >= since` (a short "The node reports {value}"
note if it differs); timeout 15 s (listening) or heartbeat + 60 s (sleeping), then "Not
confirmed" with Retry; a newer set replaces the pending one; pending is view state (the state
topics are the truth).

### Layout as data

`dashboard.json`, saved by the back end (`get_dashboard`, `save_dashboard`,
`dashboard-changed`); view state such as maximized, span and zoom stays in localStorage:

```ts
interface Dashboard { version: 1; pages: { id: string; name: string; cards: Card[] }[] }   // one page in phase 4
type Card = { id: string; kind: "node"; addr: string; chart: string | null; hidden_props: string[] }
          | { id: string; kind: "property"; title: string; series: { addr: string; prop: string }[] };   // later
```

`dashboard-layout.svelte.ts` (from tower-bridge's `overview-layout.svelte.ts`) merges on load: a
node without a card gets one appended ("pairing a node creates its card"), a card whose node is
gone is dropped; saved when it differs. Phase 4 customisation: reorder, maximize, the charted
property; later: hidden props, property cards, pages, titles, the gauge style, °F (D33).

## Front-end structure (`gui/src/`)

**Copied verbatim from tower-bridge**: `app.css` (drop the `--map-*` tokens),
`assets/fonts/*.woff2` + the two OFL files, the four logo SVGs, `main.ts`,
`lib/theme.svelte.ts`, `lib/palette.ts` (+ test), `lib/time.ts`, `lib/chart-group.svelte.ts` (+
test), `lib/i18n/{index.svelte.ts, plural.ts, i18n.test.ts}`, `lib/components/Icon.svelte` (+
new Lucide paths: message, link, shell, send, pin, pause, play, trash, edit, flash, usb, clock,
webhook, rule, sleep, signal), `Banner`, `Section`, `Field`, `Toggle`, `SegmentedControl`,
`CopyBlock`, `DragHandle`, `ColorPicker`, `ChartLegend`, `ChartStats`, `ResetView`, `Rich`,
`PrefsSwitcher`, `views/Manual.svelte` + `lib/manual.ts` (+ test), `scripts/{ui-smoke,
svgo.config, manual-screenshots}.mjs` (the structure, rewritten in TypeScript as `.ts`; new
cases; the notices are the root's `tools/notices.py`; the long-dash and version checks are the
repository's, `just style` and `just versions`).

**Adapted**: `App.svelte` (the tabs, the status block, the badges, About), `lib/api.ts` (the
command and event tables below; keep `on()`, `errorCode()`, `errorMessage()`), `lib/types.ts`
(rewritten), `lib/live.svelte.ts` (the fields below; keep `init()`'s fresh-set pattern,
`save()`, `tick`), `lib/format.ts` (`fmtProp`, `fmtAddr`, `fmtRelative`), `TimeChart.svelte` (a
series model `{id, color, name, hidden}` over a `History` keyed by series id; an optional `band
{min?, max?}`), `StatusPill` (input `GatewayState`), `SourceInfo` becomes `TopicInfo`,
`overview-layout` becomes `dashboard-layout`, `Overview` becomes `Dashboard`, `Data` becomes
`History`, `Alerts` (its Notifications section moves into `Rules`), `Settings`, `DeviceBanners`
becomes `GatewayBanners`.

**Dropped**: `GpsCard`, `GpsMap`, `NfcCard`, `RelayCard`, `MetricCard` (replaced by
`NodeCard`), `ThresholdRow`, `lib/{map, source, units, mqtt}.ts`, `assets/map/`,
`scripts/{build-map, cli-screenshot}.mjs`.

**New**: `lib/props.ts` (+ test: `widgetFor`, `groupByAccess`, `health`, `labelOf`, `HINTS`,
`stepOf`), `lib/pending.svelte.ts` (+ test), `lib/mqtt-log.svelte.ts` (+ test: the ring cap, a
sequence gap), `lib/topic-filter.ts` (+ test), `lib/rules.ts` (+ test: the types, `summary`,
`validate`, `TEMPLATES`), `lib/devices.ts`; components `NodeCard`, `NodeHeader`,
`PropertyWidget` dispatching to `PropertyValue` / `NumberControl` / `BoolControl` /
`EnumControl` / `EventSummary`, `PropertyChart`, `Sparkline`, `TopicInfo`, `PairingPanel`,
`CableWizard`, `NodeTable`, `GatewayCard`, `ShellDialog`, `EventLog`, `TopicList`,
`MessageRow`, `PublishForm`, `PinnedStrip`, `RuleList`, `RuleForm`, `TriggerEditor`,
`ConditionEditor`, `ActionEditor`, `PropertyPicker`, `DurationInput`, `DeviceList`,
`FlashWizard`, `Console`, `EmptyState`, `InlineConfirm`, `RelativeTime`, `CountBadge`; views
`Dashboard`, `Nodes`, `NodeDetail`, `Rules`, `History`, `Mqtt`, `Devices`, `Connect`,
`Settings`, `Manual`, `GatewayBanners`; `preview.ts`; `lib/i18n/{en, cs}.ts`.

tower-bridge's front-end rules that apply unchanged: state never changes the font weight; the
drag handle is the rightmost tool; settings rows label left, value right, text fields 230 px;
cards never `overflow: hidden`; status dots `flex-shrink: 0`; product names keep their capitals
(Radio Dongle, Core Module); `$state.raw` for data replaced whole; prettier style at 120 columns
by convention, without the dependency.

## The IPC contract and the front-end state

Conventions: JSON snake_case; durations `_ms`; timestamps in the IPC as Unix milliseconds
(`_ts`; the back end converts the MQTT API's seconds, which REST keeps); addresses as `0x%08x`
strings; enum values snake_case; errors `{code?, message}` (`errorCode()` / `errorMessage()`
in `api.ts`).

### Types (a sketch of `lib/types.ts`)

- `GatewayState`: `off` | `asking {dongles: {port, usb_serial}[]}` | `starting {port, usb_serial}` |
  `running {port, usb_serial, addr}` | `refused {port, why, reason}` | `busy {port, error}` | `lost
  {why, error}`. `why` is the cause as a code, which the window has a text for; the message is for the details.
- `ConsoleState {port, board, link, firmware, mismatch, starting, busy, lost}`; `ConsoleLine {seq, ts_ms,
  kind, ...}`; `FlowsState` (*Flows*); `FlowsLine {seq, ts_ms, level, text}`.
- `GatewayInfo {addr, firmware, firmware_version, session_id, serial_port, band, channel,
  schema, uptime_ms, uplinks, queued, rssi}`.
- `BrokerState`: `embedded {address, tls, login}` | `external {address, connected, error}` |
  `error {port, message}`.
- `ApiState`: `disabled` | `running {address, url}` | `error {port, message}`.
- `Pairing`: `idle` | `open {remaining_ms, until_ts}` | `joined {addr, ts}` | `expired
  {ts}` | `failed {error, ts}`.
- `Node {addr, name, kind, class, last_seen, health, rssi, uplinks, queued, queue}`;
  `PropValue {value, ts}`; `StateUpdate {addr, prop, value | null, ts}`; `EventRecord {addr,
  prop, value, count, counter, ts}`; `MqttMessage {seq, ts, direction, topic, payload, retain,
  qos}`; `UsbDevice {port, product, serial, firmware {name, version, tags_match} | null,
  held_by}`.
- `Snapshot {app, gateway, broker, api, pairing, nodes, states, kinds, dashboard, rules,
  devices, settings, open_at_login, update}`.

### Commands (name: args -> returns)

- App: `get_snapshot`; `save_settings {settings} -> Settings`; `set_open_at_login {enabled}`;
  `send_test_notification -> "sent" | "blocked"`; `check_for_updates`; `open_release`;
  `open_data_folder`; `reveal_file {path}`; `open_link {target}` (an allowlist: docs, forum,
  store, mqtt_api, openapi, node_red, notification_settings); `pick_file {kind: firmware | pem |
  p12}`; `regenerate_token -> string`.
- Nodes: `start_pairing {window_s}`; `cancel_pairing`; `rename_node {addr, name}`;
  `remove_node {addr}`; `renew_node_key {addr}`; `set_property {addr, prop, value} -> {queued}`; `send_shell {addr,
  line, ttl_ms} -> {id}`; `drop_queued {addr, ref?}`; `list_queue {addr?}`; `reveal_key
  {addr}`; `pair_by_cable {port, name?} -> {addr}`; `reboot_gateway`; `get_gateway_log
  {limit}`.
- Dashboard and history: `get_dashboard`; `save_dashboard {dashboard}`; `get_data_range`;
  `get_history {series: {addr, prop}[], from_ts, to_ts, max_points?} -> {from_ts, to_ts,
  bucket_ms, t, series: {addr, prop, avg, min, max}[]}`; `get_events {addr?, prop?, from_ts,
  to_ts, limit, before_ts?}`; `get_event_counts {addr, prop, from_ts, to_ts}`; `export_csv` /
  `export_xlsx {from_ts, to_ts, series?, datetime_format?} -> {path, rows} | null`.
- MQTT: `get_mqtt_log {after_seq?, limit?} -> {messages, first_seq, last_seq}`; `mqtt_publish
  {topic, payload, qos, retain}` (error `retain_forbidden`); `mqtt_watch` / `mqtt_unwatch
  {filter}`; `clear_mqtt_log`; `export_mqtt_log {format}`.
- Rules: `get_rules`; `save_rule {rule} -> Rule`; `delete_rule {id}`; `set_rule_enabled {id,
  enabled}`; `test_rule_actions {actions} -> {results}`; `get_rule_log {limit}`.
- Devices: `list_devices`; `choose_dongle {usb_serial}` (*The gateway's dongle*); `list_bundled_firmware -> {name, size, description_key, fits}[]`;
  `flash_firmware {port, source: {bundled} | {file}, run} -> {bytes, elapsed_ms}`;
  `cancel_flash`; `reset_device {port, bootloader}`.
- Console: `get_console {after?} -> {console, lines}`; `open_console {port}`; `close_console`;
  `console_run {line}` (the answer comes as lines); `console_complete {before, after} -> Completions | null`;
  `console_restart`; `clear_console`.
- Flows: `get_flows_log {after?}`; `flows_address -> string` (the editor's, with the token);
  `open_flows {page: editor | dashboard}` (in the browser); `restart_flows`; `flows_unsaved {unsaved}`.
- The window: `close_window` (although there are changes in Flows).

The Rust side (`gui/src-tauri/src/commands.rs`): the app owns the service
(`tower_hub::Service`, stopped at the exit) and every command calls it through a handle
(`tower_hub::ServiceHandle`), the one way in that any other front end uses too. A request to
the gateway is a `tower_hub::Request`. A call that waits (a request the service answers, an
action on a board) runs off the UI thread through one helper; a command that only reads the
state answers at once.

The window never gets a stored secret: in the settings it sees, a password or the API's token is `true` or
`false` (there is one or not), and sending `true` back keeps it (`window_settings.rs`).

A command fails with `{code?, message, refusal?}`. The code is the service's own
(`tower_hub::Error::code()`): `link_down`, `link_lost`, `timeout`, `refused` (by the gateway, whose own code is
`refusal`, with a text of its own: `refusals.<code>`), `flows_not_running`, `retain_forbidden`, `invalid`, `io`, `stopped`, and a board's (`busy`,
`held_by_gateway`, `unplugged`, `no_bootloader`, `gateway`, `not_a_gateway`, `same_number`, ...),
`pairing` (a change that would stop the gateway while a node is being paired); or the app's `not_started`
when the service did not start (another instance holds the data folder), which every command
that needs the service answers, `get_gateway_log` included. The window translates the codes it
has a text for (`errors.<code>`) and shows the message otherwise.

### Events (name: payload)

`gateway-state: GatewayState`; `broker-state`; `api-state`; `pairing` (every change and every
second while open); `nodes: Node[]` (whole, 16 at most); `node-state: StateUpdate`;
`node-event: EventRecord`; `radio-sample` (only while watched); `mqtt-messages:
MqttMessage[]` (in batches); `rules-changed: Rule[]`; `rule-fired: RuleLogEntry`; `devices-changed:
UsbDevice[]`; `flash-progress {step: connecting | identified | erase | write | verify |
starting, done, total, attempt?, of?, detail?}`; `cable-pairing-progress {step, text, done,
addr?, error?}`; `console {console, lines}` (the state and the new lines, in batches);
`flows-state: FlowsState`; `flows-log: FlowsLine[]`; `download {path, saved}` (the editor's Export); `closing: flashing | flows_unsaved` (why the
window did not close); `dashboard-changed`; `settings-changed`; `update-state`;
`export-progress {done, total}`.

The Rust side (`gui/src-tauri/src/observer.rs`, the `AppObserver`) turns the hub's Observer
calls (`tower_hub::Observer`) into these events and drives the OS notifications. The hub calls
its Observer on its own thread, so a callback only emits (or queues: the MQTT messages go out
in batches) and never calls a request of the service's handle, which would wait for the thread
it runs on.

### `Live` (`lib/live.svelte.ts`)

`$state` for the small objects (`ready`, `app`, `gateway`, `broker`, `api`, `pairing`,
`update`, `openAtLogin`, `saveError`), `nodes` (16 at most), `states: Record<addr,
Record<prop, PropValue>>` (fine-grained: one `node-state` re-renders one widget), `pending`,
`dashboard`, `rules`, `settings`, `flows`, `closing`, `tick`; `$state.raw` for
`events` (newest first, capped at 500), `kinds`, `ruleLog`. What a page or a job of its own needs is a store
of its own, which outlives the page: `boards` (flashes, cable pairings), `console`, `flows`, `mqtt-feed`
(the explorer with its filter and draft), `nav`. The ones fed by numbered lines (the console, the MQTT
messages, Node-RED's log) share `seq-feed`: load once, follow the event, load again after a gap. `init()` keeps tower-bridge's
pattern (subscribe first, remember which keys an event touched, then apply the snapshot only
where no event beat it); `states` merges per property by `ts`; history and the MQTT ring are
loaded by their pages.

## i18n and testing

### Languages

`en` and `cs` from phase 1 (Czech is the maintainer's language and Playground's second language);
`sk`, `de`, `pl` in phase 7 before the first public release (D29, decided 2026-12-10).
tower-bridge's dictionaries seed the common, settings, chart, data, units and manual sections. The
scaffold is tower-bridge's: nested dictionaries typed from `en.ts`, `t()`, `fill()`, `plural()`,
"System" from `app.system_language`; the test checks key, placeholder and plural parity across
`DICTS`.

Adding a language: copy `en.ts`, translate, add it to `Lang`, `LANGUAGES`, `DICTS`, add
`docs/gui/manual/xx.md`, the Rust table in `src-tauri/src/i18n.rs` (the native menu texts), the
smoke test's loop; the tests fail until every step is done.

TOWER dictionaries: `kinds`, `props` (labels for the property names; `labelOf` falls back to the
raw name in mono), `values` (enum and bool labels: `auto`, `manual`, `off`, `demand.true`
"Heating"), `access`, `health`, `pairing`, `shell`, `mqtt`, `rules` (summary fragments),
`devices`, `flash`, `console`, `connect`. Units are the tables' symbols; the decimal separator
follows the setting.

### Unit tests (vitest)

`i18n`,  `props`, `pending`, `dashboard-layout`, `rules`,
`topic-filter`, `mqtt-log`, `format`, `live`, `manual`, `palette`, `chart-group`.

### The browser preview

`preview.html` + `src/preview.ts`: `mockIPC` with `shouldMockEvents`, no Rust needed. Query
parameters: `tab`, `node=<addr>`, `rule=new`, `console=1`, `lang`, `theme`, `date`, `time`,
`decimal`, `gateway` (running | asking | busy | refused | lost | off), `dongles` (0..2: the free ones on USB),
`choose=fail`, `nodes` (all | 0 | 16 | a list; `unknown=1`, `silent=1`),
`pairing` (idle | open | joined | expired | failed; `pair=auto`), `pending=1` (`confirm=1`,
`unconfirmed=1`), `flows` (running | safe | failed | unpacking), `broker` (embedded | external | external_down | port_taken), `api` (off | on |
error), `history` (14d | 0 | gap=<hours>), `events=stream`, `messages=empty | quiet`, `rules` (3 |
0; `removed_node=1`), `devices` (both | none | dongle | core | dfu | mismatch; `flash=running |
done | error`), `update`, `notify`, `simulated`.

### The UI smoke test

`scripts/ui-smoke.ts` in CI (Chrome; WebKit locally and on the Linux job): for every shipped
language x both themes one long walk through every page's interactions (the controls listed per
page above), then one case per banner, device and node-count state and the folded sidebar; the
checks as tower-bridge's: no page or console errors, no visible `undefined` / `NaN` /
`{placeholder}`, no horizontal overflow, round status dots, unique legend names.
`manual-screenshots.mjs` once the manual exists (phase 7).

## Phased delivery

Seven vertical slices, each one a user can run; each ends with the smoke test green, `just
check` green and `TASKS.md` updated. T37 (the extraction) and T38 (the workspace, CI and
the release line) come before phase 1.

| Phase | Pages and features | Back end needed | Deferred | Size |
|---|---|---|---|---|
| 1. Shell and nodes | `gui/` scaffold (the copied shell, tokens, fonts, i18n en + cs, preview, ui-smoke, the `gui` CI job); every nav entry (unbuilt pages show "Coming in a later version"); **Nodes**: pairing panel (OTA, cancel), table, rename, remove, gateway card; the banners (not the API one); **Settings** General, Gateway, About; simulated mode | the gateway library embedded in the app process (embedded broker, RPC, registry mirror, pairing), serial discovery, the schema tag check, the settings file, the update check, the simulator | everything else | M |
| 2. Control and see | **Node detail** (state, controls with pending, settings, live events, remote shell); **Messages**; `TopicInfo` | the property tables in the snapshot, `set_property` validation, the shell surface, the MQTT ring, `mqtt_publish` | charts, history, rules | M |
| 3. Firmware | **Devices**: USB list, flash from the bundled matched set or a file, reset, cable pairing; the `wrong_firmware` / `schema_mismatch` banner actions; the first-run card | `tower-flasher` in the app (UART and DFU), the matched images bundled at build time, port discovery with `Describe`, the gateway pause around flashing its dongle, cable pairing | console | M |
| 4. Dashboard and history | **Dashboard** (generated `NodeCard`s, sparklines, a chart per card, maximize, drag, the stored layout); **History** (series picker, charts, table, events, CSV / XLSX, data range); sidebar node lines with health | SQLite history, `get_history` bucketing, `get_events`, export, `dashboard.json` | property cards, pages, hidden props, °F | L |
| 5. Rules | **Rules** (list, inline editor, examples, test actions, log, OS notifications, webhooks); the "node silent" notification | `tower-rules` and its runner (timers, notify, webhooks), `rules.json`, the rule log, the fuzz target | thresholds drawn in charts | M |
| 6. Connect | **Connect** (broker, REST API with token, Home Assistant generator, an outside Node-RED); Settings Broker (network, login, TLS, external), API, retention, explorer size; "Reveal key" | the REST API (`/api/v1`, OpenAPI, the token on every request, the loopback rules), `/metrics`, the broker modes, retention, `docs/rest-api.md`, the security-model additions | MQTT discovery, `/mcp` | M |
| 7. Finish | **Manual** (`docs/gui/manual/`, screenshots), `sk` / `de` / `pl`, the radio sparkline, dashboard customisation, open at login, notices, release packaging and the signing dry run | radio samples, the notices script, `release.yml` | a phone dashboard, Rust-written rules, `/mcp` | L |

Phases 1 and 2 prove the architecture; phase 3 is early because a fresh user cannot reach phase
4 without flashing a node image. Node-RED (T83) comes after phase 3 and waits for none of the later
phases, nor does the Console (T84): with Node-RED the app replaces Playground for flows, and for dashboards built by hand; phase 4 adds the ready-made
dashboard and history, phase 5 the rules.
