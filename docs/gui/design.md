# TOWER Playground: design

What TOWER Playground is made of and why: its pages, what holds for all of them, and the contract between
the window and the service behind it. For its users there is [the manual](manual/en.md), which the app shows
too; the service (`crates/hub`) is described by its code and, among the other parts, by
[the architecture](../architecture.md). The decisions behind it are D21 to D26, D29 to D34, D46, D47 and
D49 ([decisions](../decisions.md)); what is not built yet is in [TASKS.md](../../TASKS.md).

## The shape

One window (1060 x 820, 780 x 560 at least) with the menu on the left and a page on the right. It is the
gateway's other half: the app runs the MQTT bridge, a broker, the history, the rules and Node-RED, and the
window shows them. Four things hold everywhere:

- **MQTT is the truth.** Every value on the screen is a retained topic that the service mirrors, and every
  action is a `set` or a `gateway/cmd` request, as any other client would send it. So the Messages page shows
  all that the app does, and what is done elsewhere shows in the app.
- **Nothing is made for one kind of node.** What a node can say and take is in its property table, which it
  sends itself (D41), and the cards, controls, charts, rules and texts are made from it. An application of
  the user's own gets them all.
- **A page says it in a sentence, and offers the next step.** "It waits for firmware. Choose what it should
  be." comes before addresses and states, which are one click away. Nothing asks twice except what loses
  something, and that asks in place: there are no dialogs over the page.
- **The words are the user's.** "Silent", "Commands", "Install the gateway"; the names of files and commands
  are in the documents. All texts are in the dictionaries, one for each language.

## Closing the window

The window is the app, and it behaves the same on macOS, Windows and Linux (D30):

- The window opens at every launch; closing it quits the app, as do Cmd+Q and Ctrl+Q. A second launch while
  it runs brings the window to the front.
- Two things hold it open: a board that is being flashed (it says so, and closes by itself after that), and
  changes in the Flows editor that were not deployed (it asks once).
- There is no tray icon. The habits of the systems differ (macOS keeps an app alive in the Dock after its
  last window closes; Windows and Linux quit unless the program sits in the tray), and on Linux the tray
  belongs to the desktop: stock GNOME shows tray icons only with an extension. A design that needs the tray
  to get back to the window or to quit would strand those users.
- While the app is closed nothing runs: no gateway, no rules, no history. The Rules page and the manual say so,
  and *Open at login* in the Settings opens it with the computer. Unattended automation (a Raspberry Pi, a
  server) is the headless hub of D26.

## The sidebar

The logo; the pages in the order of `PAGES` (`lib/nav.svelte.ts`), Nodes with the number of those that went
silent; the theme and the language; the state of the network in one line (`lib/status.ts`) and the broker's
address; the version, and under it the newer one when there is one. It folds to icons, which is remembered
(`tower-playground.*` in localStorage is the window's own state; everything else is the service's).

| Page | What it is for |
|---|---|
| Dashboard | every node at a glance, with its controls; the way to the first node |
| Nodes | pairing, and a page for each node and for the gateway |
| Rules | when, only if, then: what happens by itself |
| Flows | Node-RED, for what a form cannot say (D46) |
| History | charts and events as far back as they are kept, and an export |
| Messages | every MQTT message, and publishing one |
| Devices | the boards on USB: firmware, pairing by cable |
| Console | the log and the shell of a board on USB |
| Connect | how other programs use the nodes: MQTT, Home Assistant, AI assistants |
| Settings | the gateway and who can connect, notifications, what is kept |
| Manual | how all of this is used |

Each page begins with the same head (`PageHead`): its name as in the menu, one line about what is on it, its
actions, and a question mark that opens its chapter of the manual. The pages open from the keyboard too (`pageFor`
in `lib/nav.svelte.ts`): Command or Ctrl with 1 to 9 in the order of the menu, with a comma the settings, and F1
the chapter about the page that is open.

## Banners

`GatewayBanners` is on the Dashboard and on Nodes: one banner for each thing that keeps the network from
working, in words, with what helps against it as a button where the app can do it. No dongle, several
dongles to choose from, one that runs something else or answers nothing, one that another program holds, a
broker or a gateway that could not start, a gateway from another version, the simulated mode. An error that
nobody asked for (a setting that was not stored) is a strip above the page, whichever it is.

## The first start

Until there is a node, the Dashboard is the way to it (`FirstSteps`): plug in the Radio Dongle and make it
the gateway; plug in a Core Module and choose what it should be; pair it. Each step watches for itself and is
ticked when it is done, in whatever order and on whichever page that happened, and offers the one button
that does it. While a step waits for a board, what may keep one from appearing is a click away
(`devices/BoardMissing.svelte`, as on Devices). There is no wizard to leave or to come back to. Who has no board at
all may look around in the [demo](simulate.md). Who had nodes before (the history knows, `live.hadNodes`) waits for
them and is not shown the way to the first one. A dongle is told to become the gateway only where other firmware
helps (`installHelps` in `lib/status.ts`): whatever else keeps the gateway from starting is the banner's to say.

## The gateway's dongle

One saved choice, `gateway.dongle` (a USB serial number), which only the user changes. The gateway
runs on that Radio Dongle whenever it is plugged in, in any socket, and never picks another one by
itself, not even the only one there is (the supervisor, `tower_hub`).

| State | When | Leaves it |
|---|---|---|
| `asking` | nothing is chosen, or the chosen dongle is not plugged in | the user chooses one, or the chosen one is plugged in |
| `starting` | the gateway starts on the chosen dongle, or resumes on it | it runs, or `refused` / `busy` / `lost` |
| `running` | the gateway runs on the chosen dongle | it is unplugged: `asking`, with its nodes still shown; another one is chosen: it stops, then `starting` |
| `flashing` | the app flashes the gateway's own dongle | the flash ends, well or not: `starting` |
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
- **The broker needs no dongle.** It runs as long as the app does, in every state above, and the app reads it: TOWER
  Bridge, a flow or another program works with it while the gateway still asks for a dongle. A request to the gateway
  is refused at once then (`no_gateway`).


## The pages

### Dashboard

- A card for each node, in the order of their names, in as many columns as fit; a node that is paired has one at
  once. *Arrange* turns the cards into a list (`Arrange.svelte`): their order, by dragging or with the arrows,
  and which of them are there. That and the value clicked in a card are in `dashboard.json`
  (`crates/hub/src/dashboard.rs`), which holds only what was changed: a card it does not know comes last. What
  is on it follows from the property table: a node that measures has its values and the chart of the one that is
  clicked; one where things happen (a button, a motion detector) has the last event and how many there were over
  time; one that does something has its controls. At most four controls: the node's page has all of them.
- How much time the charts show is one choice for the whole app (`lib/view.svelte.ts`). A chart that ends now is no
  longer than the history: on the first day it grows from ten minutes to the whole of it (`soFar`).
- The charts of a page share one stretch of time (`lib/span.svelte.ts`), and it is moved in any of them
  (`lib/moving.ts`): a drag moves, Ctrl or Cmd with the wheel and a pinch zoom, Shift with a drag chooses a part, and
  the keys do the same. Plain scrolling stays the page's. It ends at now and begins where the history does; *Now*
  leads back, and its place is kept, so that nothing moves under the pointer. The lines at the least, the mean and
  the greatest value are one choice for the whole app too.
- What a node has is its table without the sensors and relays that it never said anything of (`fitted` in
  `lib/props.ts`): a climate monitor with the Core Module alone is a thermometer, here and on every other page.
- Below the shortest column: what happened last, at any node.
- A node that is late or silent says since when; it is never hidden by itself.

### Nodes

The list: the gateway first, then the nodes, each with its state, what it says, its signal and what waits for
it; a row opens its page. "Pair a node" opens the gateway for two minutes at once, and the panel
(`PairingPanel`) above the list: three pictures of the pairing hold of
[docs/firmware/taf.md](../firmware/taf.md) (`PairingGuide`: held, flashing, lit), a countdown, what to do when
the LED does not flash (a new board has no firmware yet), and the node that joined with a field for its name. It
goes on while the user looks at another page (`lib/pairing.svelte.ts`). A node that is registered already and
asks to join is offered to be removed in place, as the gateway does not take it otherwise.

### The page of a node

Its name (changed in place, 16 bytes as the gateway stores it), how it is in a sentence, what helps when it is
silent, and four parts:

- **Overview**: its values as tiles, the chart of the chosen one; its controls, and when they were on; what
  happened; the rules it has a part in, and a new one about it; other thermometers it has (a module measures its
  own warmth too).
- **Settings**: what the node keeps in its memory, grouped by what it concerns, with a way back to the default.
  What can be set on the cable only says so.
- **Commands**: the node's shell over the radio, as a conversation. A line waits for a sleeping node, and can
  be taken back.
- **About**: addresses, the radio, its topic; how strong it was heard over the hours or days; a new key; its
  history deleted; the node removed.

### The gateway's page

What it runs on, for how long, what it has heard; how well it hears each node, over the noise on the channel
(`nodes/Reach.svelte`), which helps to find a place for a node; that noise over the hours or days, which says
when something else was on the air; a restart; the radio band; its log.

The band is a setting of the dongle (`system settings set band=us915`), so a change is one line in its shell,
sent beside a console that may be open on it, and a restart (`ServiceHandle::set_gateway_band`; 5 s on the
bench). The nodes paired so far stay on the old band, which the question before it says: each has to be paired
again, over its cable, as that gives a node the band too (a board comes set for Europe). The first steps offer
the change where the computer's time zone is one of the United States or Canada.

### Values and controls

- `lib/props.ts` says what a property is to a person: its name, its icon, its colour, its values as text, and
  which of several readings of one quantity is the main one. A name that no dictionary has is shown in plain
  words (`sample-period`: "Sample period").
- A control follows from the type (`ValueInput`): a switch, a choice of up to four as buttons and of more as a
  list, a number as a slider with a field, a colour as eight of them and any other. Rules use the same.
- **A value that was set and is not confirmed** is shown at once, marked as on its way
  (`lib/pending.svelte.ts`): the node confirms it by reporting it, at once or, if it sleeps, after its next
  report, and the page says which. A value that the node or the gateway refused goes back to what it was, with
  the reason.
- **After a start** the values are those that the history has, in grey and with their age, until the node reports
  again (`crates/hub/src/said.rs`): a sleeping node says everything only with its heartbeat, 15 minutes at the
  latest. What a node has not repeated in two heartbeats goes: the module is not there any more.

### Rules

What most of the old flows did, as a form. The engine is `crates/rules`, the service runs it, and
[Rules](../rules.md) says exactly what each part means.

- **A card for each rule**: a switch, the rule in words (`lib/rules.ts` makes the sentence from its parts),
  when it ran last; run it now, edit, duplicate, delete. One whose node is gone says so.
- **The form**: when, only if, then, each a card. What can be chosen follows from the property tables, and
  what most rules do not need is under "More precisely". A rule without a name is called by what it does. A new one
  begins with a trigger, never with something to do: only on the page of a relay is it plain what that would be.
- **Ideas**: while there is no rule, those that the user's nodes can do are offered, filled in with them.
- **What the rules did**: every run, with the condition that stopped it, and what could not be set and why.
- Webhooks, scripts and everything with more than one path belong to Flows (D46).

### History

One choice of the nodes and of the time holds for the whole page. **Values**: a chart for each quantity with a
line for each node, its colour the same wherever it is, the lowest, mean, highest and last value in a table;
what is switched on and off as stretches of time; and how strong the gateway heard each node. **Events**: how
many over time, and the list. Time is moved in the charts, or step by step with the arrows; the export is a CSV of what is shown, or of
everything.

### Messages

Every message in both directions (on the app's own broker everything on it, on a remote one what is under the
prefix). Found by words, by an MQTT filter, by a node, by the direction; a row opens into its payload; a topic
can be pinned above the list, where its latest message stays. Publishing has the topics seen so far to choose
from, and says beforehand what the gateway would refuse. What is shown can be written into a file, a line of
JSON for each message. The noise on the channel, which the gateway measures twice a second, is in the list only
when it is asked for, and the ring keeps the last minute of it: everything else would drown in it. Secrets are
blanked in the service (`crates/hub/src/mqtt_log.rs`) before the window gets them.

### Devices

- **A card for each board**: what it is, where it stands in a sentence, and the one step that comes next
  (`standing` and `next` in `lib/devices.ts`): choose firmware, update it, pair it, open its node. The rest
  (other firmware, the console, a restart, pairing again) is in a menu.
- **Firmware** is the set built with the app, from the same commit, as what the board will be ("Climate
  monitor"); only images made for the board are offered. A file of the user's own (`.bin`, for what they write with
  the SDK) goes onto any board once it is seen to be an image. Flashing goes on while another page is open
  (`lib/boards.svelte.ts`).
- **The gateway's own dongle** is updated like any other board, from its card: the gateway stops (`flashing`), every
  page says why, and it goes on by itself with its nodes still paired. Only a node that is being paired holds it up.
- **The Core Module r1** has no USB bridge: its chip has a bootloader on USB (DFU). The app restarts it into
  the bootloader by itself when it runs TOWER firmware, flashes it, and finds it again on the port that the
  new firmware opens. One without our firmware is put into the bootloader by hand (BOOT and RESET), and the
  page says how under "A board is not here?".
- **Pairing by cable** hands the node the gateway's key over the cable; a running gateway registers it at once.
- In the simulated mode the boards on USB are left alone: a real node paired with the simulated gateway would
  lose its real pairing.

### Console

- What `tower console` shows in a terminal (D34), for a beginner too: what the firmware logs, its events, and
  its shell. Both programs run the same session (`tower_host::console::Session`: which line is the answer to
  which command, completion, restarts and reconnects), which does no I/O of its own.
- **One console at a time**, on any board of the Devices page. On the gateway's dongle it shares the cable: the
  bridge hands it what the dongle says and sends its lines, so the gateway goes on. On another board it takes
  the port (`busy` when another program has it). It stays open while another page is shown, steps aside while
  the board is flashed or paired by cable, and comes back.
- **Log**: levels, a filter, a pause; scrolled up, it stays there and counts what is new below (`FollowList`).
  **Shell**: Tab completes from what the board offers, the arrow up brings back what was sent, the results are in
  words. A board built from another version says so, as its frames cannot be read.

### Flows

- Node-RED inside the app (D46): wiring flows by hand, integrations, a dashboard of one's own design. For its
  user: [Flows](flows.md).
- **Off until the user turns it on**: what Node-RED is, and one button. From then on it runs with the app,
  whichever page is open (`settings.flows.enabled`). Closing the app ends it, like the rules.
- The editor or the dashboard of its flows is in a frame, which stays, hidden, once it was opened, because the
  editor keeps what was not deployed. Turning Flows off and closing the window ask when there are such changes
  (the editor says so to the window, `node-red/src/editor.ts`).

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

What an outside program needs, ready to copy, with the values of this installation in it:

- **The broker**: its address, whether it needs a login, who can reach it, and a line for a terminal.
- **The topics of a node**: the user chooses one of theirs and sees where each value comes and goes.
- **Home Assistant** finds the nodes by itself ([mqtt-api.md](../cli/mqtt-api.md), section 7): the app's own gateway
  always tells it, so the page says only how to connect it to the broker: that it has to be open to the network
  first, and then at which address this computer is (`network_address`).
- **AI assistants** ([MCP](../mcp.md)): a switch to let them in, another to let them change things, and what to
  tell Claude Code or another client, with a few questions to begin with. The token is copied and never shown.

### Settings

`settings.json` (`tower_hub::settings`) as the questions a user has: where the gateway runs, who can connect to
the broker, what to be told about, how long the history is kept. A switch is stored at once. What restarts the
gateway (`settings/Connection.svelte`) is a form of its own: it is checked as it is written, stored with one
button, says that the gateway starts again, and stays open with the reason when it does not. What is on
another page (Flows, the assistants) is a link there. *Software by others* shows the licences that the app ships
(`THIRD-PARTY-NOTICES.md`).

*Open at login* is the system's own list, not a setting of ours (`src-tauri/src/login.rs`), so the switch shows
what the user has changed there too. *Look for a newer version* asks GitHub for the newest release at the start and
once a day (`lib/update.svelte.ts`); the app shows a link to it and never installs anything by itself.

### Notifications

`lib/notices.svelte.ts` tells four things without being asked: what a rule says, a node that went silent, a
gateway that stopped, a node that joined. A button without room for a reason (copy, a switch in the menu) says
there why it failed. While the user looks at the window it is a note in its corner, which leads to what it is
about; otherwise the system's notification too. The last three can be turned off.

### Manual

`docs/gui/manual/en.md` and `cs.md`, built into the app: thirteen chapters in the same order, those about a page
named as the menu names it. `marked` reads the Markdown and the app draws it with its own elements, so there is
no HTML in it and a link to a heading opens that chapter. The search (`search` in `lib/manual.ts`) takes the
words one by one, in any order and with any ending, and lists the chapters that have the most of them. The tests
compare the languages, the names of the buttons with the dictionaries, and the links; `tower-cli`'s test of
the manuals reads them too, as they are ordinary documents.

Its pictures (`docs/gui/manual/img/<name>.<lang>[.dark].webp`) are of the browser preview, taken by
`just gui pictures` in every language and both themes; the app shows the one in its own theme. Run it after a page has
changed its looks: of a page that did not change it makes the same file.

## The front end (`gui/src/`)

Svelte 5 and TypeScript, no other framework, and no router: `lib/nav.svelte.ts` says which page is open.

- `views/`: a file for each page and a folder for its parts. `lib/components/`: what more than one page uses.
- `lib/*.ts` without `.svelte`: the thinking, pure and unit-tested (what a property is to a person, where a board
  stands, what a rule says, what a filter matches).
- `lib/*.svelte.ts`: the state. `live` mirrors the service; what has to outlive its page is a store of its own
  (`boards`, `console`, `flows`, `rules`, `mqtt-feed`, `pending`, `notices`).
- **Live state** (`live`): it subscribes to the events first, remembers which parts an event has touched, and
  takes the rest from the snapshot, so nothing is lost between the two. Settings are changed one after another,
  each on what is stored by then, and one that is refused goes back alone.
- **Numbered lines** (the console, the messages, the logs of Node-RED and of the rules) share `seq-feed`: load
  once, follow the event, load again after a gap.
- **Charts** (`TimeChart`, `ActivityChart`, `Sparkline`) are SVG of ours: one axis, the colour belongs to the node
  or to the quantity, the same values by mouse and by keyboard, and a gap where a node was silent. More of the
  history is read than a chart shows (`reading` in `lib/chart.ts`), so one that is moved has its values at once, and
  few moves ask again. `Enlarge` shows the same chart over the whole window.

State never changes the weight of a font; colours of status come with a word; cards never cut what is in them.

## The IPC contract

JSON in snake_case; durations are `_ms`, times in Unix seconds as the MQTT API has them (`_ts`) except where a
log needs more (`ts_ms`). The types are the service's own serde types; `lib/types.ts` repeats them, and
`lib/api.ts` has every command and event with its type.

### Commands

`commands.rs` calls the service through its handle (`tower_hub::ServiceHandle`), the one way in that any other
front end uses too, and adds nothing of its own. A call that waits runs off the UI thread; one that only reads
the state answers at once.

| For | Commands |
|---|---|
| the start | `get_snapshot` |
| nodes | `start_pairing`, `cancel_pairing`, `rename_node`, `remove_node`, `renew_node_key`, `set_property`, `drop_queued`, `node_shell`, `get_node_shell` |
| the gateway | `reboot_gateway`, `get_gateway_network`, `set_gateway_band`, `get_gateway_log`, `choose_dongle` |
| the history | `get_history`, `get_activity`, `get_events`, `get_history_info`, `forget_history`, `export_history` |
| rules | `save_rule`, `delete_rule`, `run_rule`, `get_rule_log` |
| messages | `get_mqtt_log`, `export_messages`, `mqtt_publish`, `clear_mqtt_log` |
| boards | `list_devices`, `describe_device`, `reset_device`, `list_firmware`, `flash_firmware`, `pair_by_cable` |
| the console | `get_console`, `open_console`, `close_console`, `console_run`, `console_complete`, `console_restart`, `clear_console` |
| Flows | `flows_address`, `open_flows`, `restart_flows`, `get_flows_log`, `flows_unsaved` |
| the app | `save_settings`, `save_cards`, `network_address`, `get_open_at_login`, `set_open_at_login`, `get_api_token`, `get_notices` (the licences), `open_folder`, `notify`, `close_window`, `simulate` |

The window never gets a stored password: in the settings it sees, one is `true` or `false` (there is one or
not), and sending `true` back keeps it (`window_settings.rs`). The token of the assistants' endpoint is given on
request alone, to be copied.

A command fails with `{code?, message, refusal?}`. The code is the service's own (`tower_hub::Error::code()`);
`refused` is the gateway's or a node's no, whose own code is `refusal`. The window has a text for each code
(`errors.<code>`, `refusals.<code>`), a test reads the codes from the Rust sources and compares, and the message is
what is left for the details. `not_started` is the app's: the service did not start, as another instance
holds the data folder.

### Events

`observer.rs` turns the calls of the hub's `Observer` into events: `gateway-state`, `link-state`, `broker-state`,
`api-state`, `gateway-status`, `nodes` (the whole registry), `node-state`, `node-event`, `node-table`,
`node-shell`, `set-rejected`, `pairing`, `gateway-log`, `settings-changed`, `rules`, `rule-log`, `mqtt-messages`,
`console`, `flows-state`, `flows-log`; the app adds `flash-progress`, `closing` and `download`. Lines and messages
go out in batches. The Observer is called on the hub's thread: it only emits, and never asks the service's
handle, which would wait for the thread it runs on.

## Languages

English, Czech, Slovak, German and Polish (D29). Dictionaries are
nested objects typed from `en.ts` (`t()`, `fill()`, `plural()`); the names of properties and values are in
`en-props.ts`. To add one: copy the two files, translate, add it to `Lang`, `LANGUAGES` and `DICTS`, to
`Language` in `crates/hub/src/settings.rs`, to the first flow (`gui/node-red/src/starter.ts`, `main.ts`) and to the
Windows installer (`tauri.windows.conf.json`; a file in `gui/src-tauri/windows/` when Tauri has no texts for it), write
`docs/gui/manual/<lang>.md` and take its pictures. The tests fail until keys, placeholders, plurals and the chapters
agree. A new text takes five translations.

The words come from TOWER Bridge, which speaks the same five (*Nástenka*, *Knoten*, *bramka*). Node-RED's editor follows
the system's language instead: it has German of its own, so the German texts say "Beispiele" and "Übernahme (deploy)".

## Testing

- **Unit tests** (`npm test`): the pure files, and what has to agree with something else (the dictionaries, the
  error codes, the manual).
- **The browser preview** (`npm run dev`, then `/preview.html`): the whole front end on made-up nodes without
  Rust or hardware; the query sets the situation (the head of `src/preview.ts` lists them).
- **The smoke test** (`npm run test:ui`, `test:ui:webkit`): `scripts/ui-cases.ts` has what a user does on each page,
  each banner and state, and every page in every language in the smallest window; `scripts/ui-smoke.ts` runs them
  side by side in Chrome or WebKit. Each case fails on an error in the page or the console, on a text that is
  `undefined` or has a placeholder left, and on anything that does not fit the width. `--only=<text>` runs some.
- **Random users** (`just gui walk`): `scripts/ui-walk.ts` clicks, chooses and types anything in a random situation,
  for what nobody thought of a case for. A walk that fails is named by its number, which takes the same steps again.
- **The built app** (`scripts/app-smoke.ts`): that it starts, and stops with nothing left running.
- **The service** has its own tests (`crates/hub/tests/`), on a simulated gateway ([simulate.md](simulate.md)), with
  the real Node-RED (`just gui flows-test`) and, asked for by hand, with a board on USB (`tests/boards.rs`).
