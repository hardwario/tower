# TASKS

The one list of TOWER work: numbered **decisions** waiting for the maintainer and numbered
**tasks**. It replaced `TODO.md` and `firmware/TODO.md` (2026-11-09) and took in `gui/TASKS.md`
(2026-12-15, T48).

Every working session keeps this file current, so the next one can resume from it alone
(AGENTS.md, "Tasks and sessions"):

- **Before work begins**, the task is added here, or an existing one set `in progress`, with its
  plan as a checklist. A question the work needs answered becomes a new decision.
- **During the work**, the checklist is ticked as steps finish.
- **Once resolved**, the task becomes one line in *Done* (number, title, date, commits), and what
  somebody still needs to know of it goes to the page in `docs/` it belongs to; an answered
  decision moves to [docs/decisions.md](docs/decisions.md) with the answer, its date and the reason.
- Numbers are never reused or renumbered: `D5` and `T7` mean the same item forever.
- Every section lists its items by number, highest first; each item carries its own dates.

Task status: `open`, `in progress`, `waiting (Dn)` (blocked on a decision), `done`.

## In progress

### T93. The first release, v1.3.0

Status: in progress (2027-01-02). The maintainer's word of 2027-01-02: "today" (D27 is met). The tag itself waits for the
maintainer's yes to the exact commit, as a tag can't be taken back.

- [x] The version 1.3.0 everywhere, with the three lockfiles; the gates green on it
- [x] Apple's notary and the Node.js in the app (T83): the very binary we ship is notarized already, under its makers'
      signature (`codesign -R=notarized --check-notarization`), so its `get-task-allow` is not in the way
- [x] The `signing` environment as in tower-bridge (`v*` tags only, the maintainer as the reviewer), its variables, the three
      Apple secrets, and the trust of Azure for `repo:hardwario/tower:environment:signing` (2027-01-02, on the maintainer's
      yes). The Developer ID certificate is valid until 2027-11-18
- [x] The first dry run on 77d3108: every build green, its CI too
- [x] All five languages (the maintainer's word of 2027-01-02, D29)
- [x] The macOS sign job rehearsed on the maintainer's Mac with the dry run's files (2027-01-02, a keychain of its own):
      Apple accepted the app, the dmg and `tower`, and Gatekeeper the results
- [x] What signing is made of, the steps of a release and the certificate's renewal: `docs/release.md`
- [x] The commit to release: `d7b0752` on `main`, its CI green, its dry run green (run 53290002462), the files looked at: the
      version, the licences, both Mac architectures, the same 14 firmware images the bench runs
- [x] The steps that run only for a tag, tried without one (2027-01-02): the gate's version check takes `v1.3.0` and refuses
      another, the script that collects the files takes exactly the eleven with their checksums, and refuses a missing or a
      stray one. Not tried: signing for Windows from this repository (the account and the steps are tower-bridge's)
- [x] The dry run's firmware on the bench (2027-01-02): `radio_climate` on two r2 boards, one with its sensors, and
      `radio_motion` on the r1 came back with their pairing and settings; `radio_sensor` starts, announces its kind and
      takes its settings without a Sensor Module; the vibration of a board at rest is 0.07 m/s². What only the modules
      themselves can show (T89, T90) the release's notes name as not tried
- [x] The notes: what it is, for whom, and that anything may still change until "production" (D45)
- [ ] The tag `v1.3.0` on `d7b0752` after the maintainer's yes; the environment asks the reviewer twice
- [ ] After it: a download tried on each system; the note on three pages of the documentation goes (T88); the lessons go
      live (T88); the Windows files sent to AVG and Avast (tower-bridge's `docs/release.md`, step 5)

### T91. Vibration in `radio_motion` (D52)

Status: in progress (2027-01-02), written without hardware. Lesson L106 watches a machine or a door by its vibration.
The Core Module's LIS2DH12 already tells a tilt; it can say how strongly something shakes as well, with or without a PIR
Module.

- [x] `tower-modules`: the strength of a vibration out of the accelerometer's samples, host-tested
- [x] `lis2dh12`: samples in a burst through its FIFO, and the motion interrupt that starts it
- [x] `radio_motion`: the property and its settings; without a PIR Module the app is a vibration sensor
- [x] The hosts and the documents: names in `en` + `cs`, Home Assistant, the MQTT tables, the guide, the manual
- [x] On hardware: a board at rest measures 0.07 m/s² (r1, 2027-01-02)
- [ ] On hardware: a washing machine or a fan, the current

### T90. `radio_sensor`: the Sensor Module's terminals and 1-Wire (D52)

Status: in progress (2027-01-02), written without hardware. Lessons L108 (pulse counter) and L109 (Soil Sensor), a door
contact and a flood detector: one application for the Sensor Module. What is on a terminal is a setting of the node;
what is on 1-Wire is found by itself.

- [x] `tower-modules`: 1-Wire (CRC8, CRC16, the ROM search), DS18B20, DS28E17 with the Soil Sensor behind it, the pulse
      counter and the contact with their debouncing; host-tested
- [x] `tower::modules::sensor`: the module (its expander `0x3E`, revision 1.0 and 1.1, pull-ups, supply), a 1-Wire bus
      on a terminal
- [x] `radio_sensor`: kind 6, its settings and properties; counts survive a restart
- [x] `s_apps` or `z_apps`, the RAM budget (r1 too), `tools/bundle.py`, the app's choice of firmware
- [x] The hosts and the documents: names and icons, Home Assistant, the MQTT tables, the guide, the manual, the demo
- [ ] On hardware: each kind of input, both revisions of the module (`sensor status` names it), the Soil Sensor, a
      DS18B20, the current. Look closely at: pulses of a bouncing contact (none lost, none twice, also while the radio
      sends), a count after a restart, a cable plugged in and out while it runs, the flood detector dry and wet

### T89. `radio_climate`: the VOC-LP Tag and the LCD Module (D52)

Status: in progress (2027-01-02), written without hardware. Lesson L105: a room's air with the VOC-LP Tag (Sensirion
SGPC3) and the values on an LCD Module.

- [x] `tower-modules::sgpc3`: the words and their CRC, the absolute humidity for the compensation; host-tested
- [x] `tower::drivers::sgpc3` and `tower::modules::voc`: found by itself, the ultra-low-power mode, one measurement every
      30 s as its baseline needs, the accelerated start
- [x] `radio_climate`: `tvoc`, `tvoc-delta`, `climate status`
- [x] The values on an LCD Module when there is one (Core Module r2), its menu with pairing and the reset
- [x] RAM budget and flash of both images (r2, r1)
- [x] The hosts and the documents: names and icons, Home Assistant, the MQTT tables, the guide, the manual, the demo
- [ ] On hardware: the VOC-LP Tag for a day, the LCD Module, the current. The r2 image has 3.6 KB of flash left: the
      display costs about 24 KB of it

### T88. The documentation site and the STEM site for the new TOWER

Status: in progress (2027-01-02). The maintainer's words of 2027-01-02: first the charts (T87), then docs and stem,
by the rules of website-admin: a branch and a preview first, and nothing goes to `main` (which is the live site)
without the maintainer's word.

**Docs** (docs.hardwario.com, English and Czech; branch `tower-playground`, a worktree in `/private/tmp/tower-docs`):

- [x] A new section *TOWER Playground*, 14 pages in each language, with the manual's pictures, first in the sidebar
- [x] A note on the nine pages of HARDWARIO Playground that leads to the new app and the migration page
- [x] Build, translation and copy checks, a look at the pages (light, dark, a phone)
- [x] Commit on the branch (local)
- [x] Draft pull requests of both sites, with previews (the maintainer said yes, 2027-01-02)
- [x] The rest of the TOWER part (the old SDK, `bcf`, the old MQTT topics, integrations, the server): one page for the
      whole previous generation, with a download, in place of all of them (D51, T15); their addresses lead to it
- [x] Live since 2027-01-02, before the first release, as the maintainer asked; a note on three pages says that the release
      is being prepared
- [ ] On the day of the first release: that note goes (quick start, installation, moving from HARDWARIO Playground)

**STEM** (the lessons, in English and Czech). Almost everything there runs on HARDWARIO Playground and the previous
firmware, with its topics `node/...`:

- [x] L103 (button) as the pilot, on the branch `tower-playground` of the STEM repository (a worktree in
      `/private/tmp/tower-stem`, local): its flow was imported, deployed and watched in the app's own Node-RED
- [x] The app's starter flow brings the dashboard's base and shows the last temperature on it, so a lesson's flow
      names the broker and the dashboard without holding them (the editor stops and asks when it holds one it has)
- [x] The maintainer's word on the pilot: good for now, the others the same way; a large upgrade of the lessons and their
      pictures comes later, then both ways to a flow, pasted and built by the pupils (2027-01-02)
- [ ] The rest of what today's firmware covers: L102, L104 (TOWER Bridge), L107 (LED strip), the mini-course
      1 to 5, the projects with button, climate, CO2, motion, thermostat, relay and LED strip
- [ ] What waits for firmware: L105 (T89), L106 (T91), L108, L109, door and flood (T90)
- [ ] The projects built on Blynk: one by one, whether they stay

### T87. The charts of TOWER Playground as good to work with as tower-bridge's (D50)

Status: in progress (2027-01-02). Before the documentation takes its pictures of these pages.

- [x] One stretch of time for all charts of a page (*History*, a node's page, the Dashboard): drag to move in it,
      Ctrl/Cmd and the wheel or a pinch to zoom, Shift and drag to choose a part, the same with keys; *Now* leads back
- [x] Finer values are read for what is shown, and some beside it, so that a chart that is moved has no holes
- [x] A chart as large as the window
- [x] Lines at the least, the mean and the greatest value, switched with a click on the number
- [x] 90 days and a year, where the history is kept that long
- [x] Unit tests, cases in the smoke test, the random users drag and zoom too; the manual, `docs/gui/design.md`, pictures
- [ ] In the real window, with the boards: the build runs since 2027-01-02, 07:36, with the gateway and its three
      nodes; the gestures were tried in Chrome and WebKit, not yet by hand (the Mac was locked)

### T86. TOWER Playground, page by page

Status: in progress (2027-01-01). The maintainer, after using the app: the menu is right, the pages can be much better,
Devices and Nodes first, then every page and every path through the app. What a page is for, and how, is in
docs/gui/design.md, which now describes what is built; for its users docs/gui/manual/. What the phases T41 to T45 and
T47 had left is built with it; what is still to come of them is in T47.

- [x] One design for all pages: the head of a page with its chapter of the manual, cards, lists, empty pages that say
      what to do, questions in place, times
- [x] *Nodes*: what each node is and says now, without opening anything; its own page with the values, the controls, the
      settings, what it sent, its rules, its shell, and what can be done to it (T42)
- [x] *Devices*: what each board is, what is on it, and the one thing to do next; from a bare board to a paired node in
      one path
- [x] The first start: what to plug in, which firmware, which node, each step seen as done (T41, T43)
- [x] *Dashboard*: a card for every node, made from what the node says about itself; charts (T44)
- [x] *History*: what the nodes said, kept on the computer, shown and exported (T44)
- [x] *Settings* (T41, T46) and *Connect* (T46): the broker, Home Assistant, the AI assistants
- [x] *Messages*, *Console* and *Flows* in the same design
- [x] *Rules* (T45): the engine, the form, ideas made for the nodes there are, the log, notifications; docs/rules.md.
      Webhooks and scripts are left to Flows (D46)
- [x] The rules engine has a fuzz target of its own (`fuzz/fuzz_targets/rules_engine.rs`)
- [x] Random users on the pages, weekly in both browsers (`just gui walk`): found a field that showed what it had not
      taken, which kept a rule from being saved, and a long word that stretched the Rules page. The same for both
      TUIs (`any_key_at_any_time`): nothing found
- [x] *Manual* (T47) in the app and in docs/, `en` + `cs`, with pictures that `just gui pictures` takes (the same
      ones serve the documentation and the website)
- [x] *Settings*: open at login, and whether there is a newer version (once a day, from GitHub; a link, no installer)
- [x] `en` + `cs`, both themes, the smallest window; the smoke test in Chrome and WebKit
- [x] cargo and npm hold T26's seven days themselves (`.cargo/config.toml`, `.npmrc`)
- [x] A firmware file of the user's own, the export of messages, rules and the history for the AI assistants
- [x] The gateway's own dongle is updated from its card while the gateway runs (bench, 2027-01-02: 44 s for 145 KB, the
      gateway back 3 s later with its three nodes)
- [x] The nodes' last values are there from the start, out of the history, until each reports again
      (`crates/hub/src/said.rs`)
- [x] Three reviews by readers who had not seen the code: 52 findings, fixed (a rule for a time of day started nine
      times in its second; a node with the app's own firmware was offered an update; a list in a file that somebody
      edited stopped the start)
- [x] The radio band of the gateway is a choice in the app, in place of a command on the console of each board
      (bench, 2027-01-02: to US 915 and back to EU 868 in 4 to 5 s each)
- [x] The gateway's page shows how well it hears each node, over the noise on the channel; the history keeps both, so a
      node that fell silent can be explained afterwards (`crates/hub/src/radio.rs`)
- [x] Home Assistant finds the nodes by itself (MQTT discovery, by the bridge): the app always tells it,
      `tower gateway` with `--home-assistant`; a thermostat is one `climate`, a strip one `light`. Tried with a real one
      (`just home-assistant`, docs/cli/mqtt-api.md, section 7)
- [x] The licences of what the app brings are shown in *Settings*, with those of its fonts and icons, which the list
      (`THIRD-PARTY-NOTICES.md`) did not have
- [x] The Dashboard in the user's own order, without the cards they do not need, each with the value they chose
- [x] Pairing over the air with one click and three pictures of what the board does
- [x] Every page seen in the real window with the boards on the bench (2027-01-02), and what only real nodes show put
      right: a node shows what it has, not what its table could hold; the charts of the first day; the radio's noise
      out of *Messages*
- [x] A walk by a beginner who did not know the code: 15 things in the way, and what helps against each: a board without
      firmware at pairing, *Install* always in sight, a new rule without a step nobody asked for, Home Assistant on
      another computer, a silent node, the broker's port in use, when a relay was on, the thermostat's program, a
      search of the manual that understands words; and the pages from the keyboard
- [x] *Try the demo*, for who has no board at hand: the app starts again with a small home of simulated nodes and a
      made-up day behind it, in a data folder of its own; *End the demo* brings it back
- [x] The nodes in the order of their names on every page, and what is to be typed set apart in a hint
- [x] A fourth review, of what came last (2027-01-02): Home Assistant was not told of a node that came back from
      another gateway; a gateway that started again lost the nodes' last values; the first steps told to install a
      dongle that was fine, and greeted who had nodes before; two wrong sentences of the manual; 14 small ones
- [x] A gateway that has just started asks each node for all its values after its first word, one node at a time,
      instead of waiting for its heartbeat (up to 15 minutes); tried on the boards (2027-01-02). These questions
      are not counted as changes that wait for a node
- [ ] A rule with a real button, a notification of the system, in the built app
- [x] Tried by the maintainer (2027-01-02)

### T84. The console in TOWER Playground

Status: in progress (2027-01-01; D34). What `tower console` shows in a terminal, as a page of the app.

- [x] The console session (what a line is, which commands wait for an answer, completion, the board's restarts and
      reconnects) out of `cli/src/console/` into `tower_host::console`, without I/O, so that `tower` and the app share
      it; the terminal's tests stay as they are
- [x] The hub: a console on a claimed port, and on the gateway's own dongle while the gateway runs; the output in
      batches through the Observer
- [x] The **Console** page: the board, the log (levels, text filter, pause, clear), the events, the shell with its
      history and Tab completion, Restart; a Console button on every board of the Devices page; `en` + `cs`
- [x] Unit tests, preview mocks, smoke cases
- [x] Tried with the bench's boards, through the hub: the dongle behind the running gateway, an r2 over its cable, an r1
      over its native USB, a board with firmware from another version (the page no longer takes commands for one)
- [x] `docs/gui/design.md`, `docs/architecture.md`

**Done when.** A beginner opens the page, picks a board, reads its log, and runs `help` and a command with Tab, while
the gateway goes on working.

### T83. Node-RED in TOWER Playground

Status: in progress (2027-01-01; D46). The page is called **Flows**, the maintainer's word for it. How it works:
docs/gui/design.md, *Flows*; for its users docs/gui/flows.md; who can open it: docs/security-model.md, 4.4.2.

- [x] **What the app brings**: the official Node.js 24 (one program per system) and one archive for all of them with
      Node-RED 5.0.12, Dashboard 2.0 and our program around it, from a lockfile of their own (`gui/node-red/`,
      `just gui flows`); nothing is downloaded at the first start. 26 MB for the archive, about 50 MB for Node.js
- [x] **The hub runs it** (`tower_hub::flows`): off until it is turned on, then with the app; unpacked once per
      version; a port from 1880 on; started again after a crash, without running the flows after the second one; it
      ends with the app, also when the app is killed
- [x] **Closed to everybody else**: loopback, a token for the editor and its API, a one-time code for the browser, a
      guard in front of it against web pages; the real Node-RED is tested for all of that (`just gui flows-test`)
- [x] **The Flows page**: turn on, the editor and the dashboard in the window or in the browser, the log, restart, what
      went wrong; changes that were not deployed survive a look at another page and are asked about before the
      window closes; `en` + `cs`
- [x] **Wired from the start**: the app's broker with its login, a first flow, three examples in the editor's Import
      menu (each deployed by the test)
- [x] Known vulnerabilities: 54 advisories in Node-RED's tree, those with a fitting fix taken through `overrides`; the
      rest is named in `gui/scripts/flows-audit.ts`, which `just audit` and CI run
- [x] The recipes, CI on all its systems, the release build (the firmware images and Node-RED in each app; on Windows a
      folder in a zip in place of one exe, D49)
- [x] An installer for Windows beside the zip (D49), signed after the app in it; every build of the installers starts
      what it built, on its own system, until Node-RED answers (`gui/scripts/app-smoke.ts`)
- [x] A guide for flows of the previous Playground (docs/gui/flows.md)
- [x] Tried in the built app on the Mac: the editor in the frame, the examples; the dashboard with its chart in a frame
      in WebKit
- [x] The editor's Export in the built app (the page's policy kept it out of WebKit without a word), and closing with
      changes that were not deployed
- [ ] A new window of the editor in the built app (the menu's "Node-RED website"): it belongs in the system's browser
- [x] The installers of every system from a dry run of the release, each started on its own (run 53193815862, commit
      4bb8544): macOS dmg 126 MB, Linux AppImage 153 MB and .deb 80 MB, Windows installer 53 MB; Node-RED answers
      10 to 33 s after the first start there (the runners are slow; the limit is 120 s)
- [x] Apple's notary takes the app with Node.js in it (2027-01-02, the rehearsal of T93)

**Done when.** On a clean computer without Node.js and without the internet, a user installs the app, pairs a node,
opens Flows, and a flow switches a relay when a button is clicked; the flow still runs after a restart of the app;
without its token, neither another program on the computer nor a web page in the browser can read or change it.

### T72. The SDK's own time base and sleep, in place of embassy's

Status: waiting (batteries and a PPK2). Done 2026-12-31: on batteries a wake by a pin (the button, a motion, the
radio) was lost or ran at an eighth of the speed, both in embassy-stm32's low-power support for the STM32L0
(0.6.0). The SDK has a time base, an executor and a power module of its own since (`firmware/src/timebase.rs`,
`executor.rs`, `power.rs`), which also gave 12 KB of flash back in every radio app; a round of `radio_climate`
takes 17 ms awake, not 90. What was measured: docs/firmware/results/2026-12-31.md and 2027-01-01.md.

- [ ] The r1 asleep on batteries (no Battery Module on the bench)
- [ ] The STOP current with the PPK2, together with T11

### T71. Reviews, a stress of the key renewal, polish (the evening of 2026-12-31)

Status: waiting (an LCD Module on the bench). The reviews of the bridge, the host side, the firmware and its
runtime, the stress of the key renewal on the boards and the fixes are done (docs/firmware/results/2026-12-31.md
and 2027-01-01.md).

- [ ] The fixes in the LCD code, on the module: both buttons held, auto-rotation, a turn with its animation

### T56. The PIR Module rev 1.1 has P8 and P9 swapped

Status: waiting (a PIR Module from rev 1.3 on), 2026-12-30. On the Core Module r1 with a PIR
Module rev 1.1 `radio_motion` logged `no detector answers on P9` (first seen 2026-11-10, taken
for a missing module). The module works, but its SERIN is on P9 and its DIRECT LINK on P8; every
published schematic (rev 1.3 on) has them the other way round.

- [x] The cause measured on the board (docs/firmware/results/2026-12-30.md)
- [x] `tower::pir` tries both orders and keeps the one that answers (DIRECT LINK on P8 is EXTI
      line 0); the docs
- [x] `just fw ci`'s gates green
- [x] On the bench: rev 1.1 is found, the detector configured
- [x] Motion events of rev 1.1 on MQTT
- [ ] A module from rev 1.3 on, with the new driver (none on the bench)

### T53. A simulation set by a scenario file and driven at run time

Status: in progress (2026-12-21), issue #36; the simulation in one PR, the MCP tool in the next
once the MCP server (T51) is in `main`. The app's tests over MCP in CI start the app on a
scenario of their own and cause faults while it runs (a node offline above all). **Done when** the app starts on a scenario file (`--simulate=<file>`, `TOWER_SIMULATE`),
JSON or YAML, and the simulation's commands (one `SimCmd` for the file's schedule, the
`ServiceHandle` and the MCP tool) change what the app shows.

Decided with the maintainer: no battery (T4, no firmware); the simulation keeps the real dongle's
limits (`tower_gateway`: 16 nodes, a queue of 4 shared by all, 2 per node); a full queue comes of a node
offline, no mechanism of its own; a node's class follows from its kind; the commands go through
the hub thread (`HubMsg`); the MCP tool comes last, once the MCP server (T51) is in `main`.

- [x] Setup: the branch, this task
- [x] The YAML dependency (`serde-saphyr`), `tower-gateway` in the hub, the notices
- [x] The simulated dongle keeps the real dongle's limits
- [x] A scenario from a file: the nodes, their names, addresses, RSSI, periods, values, offline;
  the app's `--simulate=<file>` and `TOWER_SIMULATE=<file>`, exit 2 on a bad file; the banner
- [x] The commands at run time, the faults and the schedule (`ServiceHandle::simulate`)
- [x] Examples in `gui/simulate/` and the guide `docs/gui/simulate.md`
- [ ] The MCP tool `simulate` (after the MCP server is in `main`)

### T51. MCP server in the hub

Status: in progress (2026-12-17), two PRs: the hub's groundwork (the service handle, the
gateway log, the gateway's requests; merged as #40, 2026-12-21), then the MCP server on it (in
progress); due 2026-12-21. The app
can be driven over MCP, read and control, as a thin layer over `tower-hub` with the UI's checks.
**Done when** pair a node, read its temperature, switch a relay, rename, remove all go through
MCP, in the simulation and on hardware. The app's CI tests build on it and need the tool list
early.

Scope (the maintainer): MCP now (D32); HTTP `POST /mcp` on 127.0.0.1 only, the token on every
request (2026-12-22, after the review: it was required only with `allow_lan`, which is gone until
the server has HTTPS, T46), no stdio forwarder for Claude Desktop yet; two tool groups, read (always listed)
and control (listed and callable only with `api.allow_control`; a hidden tool answers like an
unknown one); the app's settings over MCP, every one but access (`api`, the broker, the remote
broker's login and TLS); no simulation tools and no `SimHandle` seam; no battery firmware yet;
axum 0.7 on tokio (already in `Cargo.lock` through rumqttd), tool calls in `spawn_blocking`;
turned on through `settings.json` and `docs/mcp.md`, no Settings UI.

- [x] A cloneable handle to the running service, which every front end calls through (the device
  operations too); the gateway's log kept in the hub, the same for every front end
- [x] D32 cleaned (MCP now; the older plan's "after phase 7" is gone); T46 and T47 no longer
  defer `/mcp`
- [x] The gateway's requests as one typed call in the hub, for the app's commands and the MCP
  tools alike: each request knows its parameters and its answer time, the pairing window keeps
  the bridge's bounds (one source), cable pairing waits as long as every request; every request
  tested, against the simulation too
- [x] The groundwork after its review (2026-12-21), still in the first PR. The review found the
  hub's surface not uniform yet: two ways to ask the gateway (`rpc` and `gateway`), four error
  shapes and four answers of a stopped service, the handle's methods in two files, `Service`
  and its handle overlapping, and module cycles (`state` and `devices`; `hub` with `service`,
  `link` and `supervisor`). It ends with two rules, which go into the hub's rules for agents:
  **one path** (a front end reaches the running service only through `ServiceHandle`; every call
  that needs the hub thread goes through one private `ask`; the gateway is asked only with a
  `GatewayOp`), **one error** (`tower_hub::Error` with `code()`, the result of every call of the
  handle). The modules were tidied: the new `ports`, `msg`, `gateway_op` and `error`, `devices`
  with the boards only, `service` with `Service` and every method of `ServiceHandle`.

  The owners: `Service` is the one owner of the run (the hub thread's join handle; `start`,
  `handle`, `shutdown`, drop), not `Clone` and without `Deref`. `ServiceHandle` is `Clone` and
  holds the state and the sender to the hub thread, so it keeps nothing running and holds no
  lock: its reads give the last state for as long as it lives, its requests answer
  `Error::Stopped` once the hub thread ended. The hub thread is the state's only writer and owns
  the data folder's lock (the folder is held exactly as long as something may write into it),
  the link and the pending answers (each answered once: the answer, the timeout, the lost link,
  the stop). The supervisor and the link hold a sender and a stop flag, never the state. One stop
  flag, in the state, set when the hub thread ends (by a guard, so after a panic too): it ends
  the supervisor and makes a device action refuse; an action already running finishes. The
  observer is called on the hub thread, so a callback must return soon and must not call a
  request of the handle (it would wait for the thread it runs on).

  - [x] 1. The modules tidied, as moves only (no behaviour changes): `ports`, `msg`, `gateway_op`,
    `Applied` into `settings`; `devices` keeps the boards only (the two serial halves of cable
    pairing become its functions: probe the node, install the credentials), the handle's device
    methods move to `service`
  - [x] 2. One error: `Error` (`Stopped`, `LinkDown`, `LinkLost`, `Timeout`, `Refused(text)` for
    the gateway's own error, `RetainForbidden`, `Invalid(text)`, `Io(text)`, `Device(DeviceError)`)
    with `code()`, the codes the window knows unchanged (`failed` for `Refused`, the device's own
    for `Device`); `RpcError` and `PublishError` go, `save_settings` no longer answers a string;
    the app maps it in one place
  - [x] 3. One path: the private `ask` (the reply channel, the send, the answer or `Stopped`)
    under every call that needs the hub thread, `clear_mqtt_log` too (it answers when the feed is
    empty); `HubMsg` carries the `GatewayOp`, the raw `rpc` goes; `GatewayOp` gets `Describe` and
    `AddNode` (its key never in `Debug`), so cable pairing asks three times the same way;
    `params()` is the one place a request takes its wire form (the trimmed names), the caller
    trims nothing; the call is `ask_gateway` (`gateway` already names the state and the
    observer's notice); the tests ask with ops only (a refused op stands for the unknown one)
  - [x] 4. The owners as above: `Deref` gone, `state()` gives `&ServiceState`, the lock into the
    hub thread, the one stop flag with its guard, device actions (`claim`, the list) refused once
    stopped, a failed start leaves no supervisor running, the observer's rule in its docs and a
    debug assertion in `ask`. Tests: a handle that outlives its service (every kind of call
    answers `Stopped` after `shutdown` and after the drop, the state still reads), the folder free
    after `shutdown` while a handle of the first service is still held, the pending answers of a
    stop
  - [x] 5. The device calls alike: `list_devices`, `describe_device`, `reset_device`,
    `flash_device`, `pair_by_cable`; `devices::list` no longer public next to the handle's; a
    flash's log lines written by the hub, not by the app; the gateway's port read from
    `state.gateway()`, not from a whole snapshot
  - [x] 6. The app: `AppState` holds the `Service` (no `Arc`), a command takes a handle; one
    helper runs a blocking call off the UI thread for every command that needs it;
    `get_gateway_log` answers `not_started` as `get_mqtt_log` does
  - [x] 7. The crate's docs (the diagram, the owners), the hub's rules for agents (the two
    rules), `docs/gui/design.md` where it names what changed; the host gates and the app's clippy
    and tests (2026-12-21: `just check-host`, the hub's rustdoc, clippy and tests of `tower-hub`
    and `tower-gui`; `docs/test-strategy.md` names the new tests)
  - [x] 8. On the bench (a Radio Dongle and two Core Modules), through the `ServiceHandle` from a
    program kept out of the repository: the gateway comes up and logs, the boards are listed
    and described, the dongle's port is refused (`held_by_gateway`), `describe` reaches the
    gateway, a node paired by cable shows up in the registry and takes a rename, a node is
    flashed with its own app, and the stop answers `stopped` and frees the folder. 2026-12-21:
    all of it passed. The dongle ran a test image (plain text lines, no frames): refused as
    silent, flashed with `radio_gateway` through the hub (92 s), and the supervisor started the
    gateway about 2 s after the flash ended (`0x83cf4df4`, an empty registry). The
    `radio_climate` board paired by cable in 1.0 s (the name sent trimmed), stayed in the
    dongle's registry across restarts, took a rename (`kuchyň`), and 3.5 s after a
    `reset_device` reported its kind and `temperature/system` over the radio. Flashed with its
    own app (106 s), it stayed paired. The `radio_button` board was only described (still
    paired to another gateway).

  As built, where the plan left a detail open (2026-12-21): the hub thread itself starts the
  supervisor or the remote link as its first act, so a hub thread that cannot be spawned started
  nothing, every Observer call is on the hub thread, and a supervisor thread that cannot be
  spawned shows as a `Lost` gateway instead of failing the start; a link stops when it is
  dropped (replaced, or the hub thread ended), with no separate stop call; a reply channel
  dropped unanswered is the stop, so the hub thread's end (a panic too) answers what was queued
  or waiting without sending anything; `shutdown` keeps the join handle until it saw the thread
  end, so a call after one that timed out still waits; the handle knows the hub thread's id
  for the debug assertion; `Error::Io` has the new code `io` (a settings file that cannot be
  written), which the window shows by its message; in a cable pairing a stopped service stays
  `Stopped`, every other failure of the gateway's side stays the board's `gateway` error; a
  key travels as `NodeKey`, whose `Debug` hides it; `flash_device` takes a `LoadedImage`
  (`devices::load_image`), which carries the image's name for the hub's log lines; `RpcError`
  and `PublishError` waited one step in `error` (step 1 only moves).

  Left out on purpose: typed answers (with the next item, the shell's), sequence numbers for
  the gateway log (with the tool that polls it), a flash's progress through the observer, the
  CLI's own cable pairing and pairing wait (`crates/mqtt/src/pair.rs`,
  `cli/src/client/pair_cable.rs`), and a `node_add` that times out without a rollback (to decide:
  whether `node_add` replaces a node the gateway already knows, as a rollback would then remove
  it). Found while reviewing and left as it was: a request waiting for the gateway when the link
  is replaced (new remote settings) is not answered `link_lost`; it gets the answer if the
  gateway's reaches the new link, its timeout otherwise (answered `link_lost` since the MCP
  server's commit 1). Found on the bench, in the bridge: it
  publishes `gateway/status` and answers requests about 0.1 s before it has read its registry
  from the dongle, so a rename asked at once after the start is refused `unknown node`
  (a front end, an MCP tool too, should wait for the registry, or the bridge for the dongle).
- [ ] The MCP server on the hub, three commits. A review of the first round (2026-12-21) found
  the hub thread taking on too much: the waits of a shell line and a set now run on the caller's
  thread, so the hub thread owes nothing new (no generic pending answers), and the fixes below
  go in with them:
  - [x] 1. The service's new calls: the remote shell (`node_shell`, `ShellAnswer`, `ShellResult`)
    and a property set (`set_property`, `SetOutcome`, `settable`) as calls of the handle, which
    publish through it and then watch the MQTT feed on the caller's thread for the answer (the
    `shell/rsp` chunks with the line's id) or the node's live report of the value; the set
    checked against the property table with the protocol's own parser (`Type::parse`: hex too,
    the range after rounding), refused while the serial link is down; what can be set, one rule
    on `props::Access` for the bridge and the hub; a wait clamped in the handle (an unbounded one
    would have panicked the hub thread); the running prefix in the snapshot; the firmware folder
    in the service's config (`list_firmware` needs the service); a save of the settings over a
    base that changed meanwhile refused (`settings_changed`); a request to the gateway answered
    `link_lost` when the link is replaced
  - [x] 2. The MCP server: `api/` (the server, the access policy, `api::Host` following the
    settings, owned by the hub thread), `mcp/` (both protocol eras), `mcp/tools/` (10 read
    tools, 12 control tools listed only with `allow_control`); `update_settings` without
    `remote.host` and `remote.port` (with them a client could send the stored remote login to a
    host of its choosing), over a fresh base; `tests/mcp.rs`
  - [x] 3. The docs: `docs/mcp.md` and its row in the index, `docs/security-model.md` (4.4.1,
    residual risk 13), the hub's rules for agents, the crate's docs, `docs/test-strategy.md`, the
    hub's row in the layout
- [x] `just check` in full (2026-12-21, on commit 3)
- [x] After the review of the MCP server (2026-12-22), which found that a request on loopback
  needed no token, so any local process could call every tool:
  - [x] 1. The token on every request (`Authorization: Bearer`, a 401 with `WWW-Authenticate`
    without it), on loopback too. The `Host` and `Origin` rules stay beside it, now on every
    request and before the token, so a leaked token is not enough for a web page (a request
    across origins, DNS rebinding). `docs/mcp.md` (the client's header, replacing the token),
    `docs/security-model.md` 4.4.1; the tests of `api::security` and `tests/mcp.rs` (a changed
    token applies at the next request)
  - [x] 2. Loopback only: `allow_lan` removed until the server has HTTPS (T46), as plain HTTP on
    a network lets the token and every answer be read and changed on the path (residual risk
    13); from another computer, an SSH tunnel to the loopback port
- [ ] By hand in the simulation (`TOWER_SIMULATE=1`, `api.enabled` and `allow_control` in
  `simulated/settings.json`): an MCP inspector's tool list, Claude Code as the client, the
  scenario
- [ ] On hardware: a Radio Dongle with `radio_gateway`, a Core Module with `radio_actuator` (a
  Power Module to hear the relay), the scenario through Claude Code (2026-12-18, with the
  earlier round's build: radio pairing tried, the joined node's name came; every read tool, then
  the control tools with the gateway's serial link down: they refuse cleanly, except as below)
  - [x] `set_property` answers "Queued" while the gateway's serial link is down, and the bridge
    refuses the set (gateway log: "refusing set led ...: gateway serial link is down"); it should
    refuse like `node_shell` and the gateway's requests do (commit 1: refused with `serial_down`
    while `gateway/status` says `serial_up` false; not tried on the bench yet)
  - [ ] `flash_firmware` outlives Claude Code's request timeout (the call failed with "The
    operation timed out", the flash went on and succeeded); options: progress notifications, or
    an answer at once and the board's state read with `describe_device`
  - [x] A dongle re-enumerated on another port is not followed with `gateway.port` "auto" (the
    serial thread reopens the old name only); `get_app_status` says gateway `running` while its
    status says `degraded`, `serial_up` false (2026-12-22: the serial thread follows the dongle by
    its USB serial number and never takes another device under the old name; the app's state
    names the new port; not tried on the bench yet)

Open: identify (the maintainer asks; options: a common settable property `identify`, a wire
change, or a shell command; firmware either way, flash headroom T32). To agree on, what the
task asks and the hub cannot do yet: battery (T4, no firmware now), a node's firmware version (the
registry has its kind only), switching the simulation at run time (a restart; #36). Who builds
the simulation tools with #36, and whether `get_app_status` then turns `simulated` into a
`simulation` object. The CI tests' "node offline" scenario needs a fault from #36. Answered
2026-12-21: T53 builds the simulation's commands and their MCP tool `simulate`; `simulated`
stays a `bool`. Turning MCP
on without the window (a `tower` settings command, or the headless hub, D26).

### T50. The app's installers every night, and in PRs that change their build

Status: in progress (2026-12-16). TOWER Playground to try, unsigned and kept 7 days: the
AppImage, the portable exe and an unsigned dmg. The build is the release's own: `release.yml`'s
`build-gui` job moves into `.github/workflows/build-gui.yml`, so a change that breaks the
release's build fails before a tag (tags are immutable). In review (PR #37, 2026-12-17) the
installers moved out of `ci.yml`, which keeps only the fast gates: `nightly.yml` builds them at
03:30 Prague time when `main` moved since the last successful night, and `build-gui.yml` itself
runs on a pull request that changes the build's files. One cron entry with `timezone:
Europe/Prague`: two UTC entries with an hour check would skip every winter night (the
off-hour run succeeds on the same commit and the gate then sees nothing new). Signing and the
release stay out of scope, and so does starting the installers by hand on Ubuntu, macOS and
Windows: this task ends when they can be downloaded. The installers hold no firmware images
yet (T43's open item: the matched images bundled at build time), so their Devices page shows
the "no images" hint. Also agreed in review (2026-12-18): no fuzzing in the nightly, the weekly
`fuzz.yml` runs 10 minutes per target instead of 60 s; and outside a tag the files carry the
workspace's version and the commit (`tower-gui-1.2.0-c4eb3a7-...`, the dry run's CLI and
firmware files too), a tag keeps `v1.3.0`.

- [x] `build-gui.yml`: the job's matrix and steps as they were, its own `RUST_TOOLCHAIN`, the
      unsigned dmg next to the zipped app `sign-macos` takes; artifact names unchanged
- [x] `--locked` for the app's build too: `tauri build` calls cargo without it, so the workflow
      passes it through (`npx tauri build <args> -- --locked`; tried on macOS, the universal
      build)
- [x] `release.yml`: `build-gui` calls it (its `needs` and `if` kept); `ci.yml`: `gui-installers`
- [x] `AGENTS.md`: the CI jobs, the release's build file, the dry run on a branch, how to open
      the unsigned installers
- [x] Verified locally (2026-12-16): `actionlint` 1.7.12 clean on the three workflows,
      `just check`
- [x] On GitHub: the release dry run on the branch (2026-12-16, run 49787290818 on `49555ae`):
      green in 16 minutes; `App / macos`, `App / linux` and `App / windows` built through
      `build-gui.yml` with `--locked`, the sign and publish jobs skipped; the artifacts hold the
      AppImage with its checksum, the portable exe, the zipped app and the unsigned dmg
- [x] The PR's `gui-installers` green on the three runners with the three artifacts (run
      49799548305)
- [x] `nightly.yml`: the cron at 03:30 Europe/Prague, `workflow_dispatch`, a `gate` job (`actions:
      read` for it alone) that skips a scheduled run when `main` has not moved since the last
      successful one, then `build-gui.yml`
- [x] `ci.yml` without `gui-installers` (as on `main` again); `build-gui.yml` on `pull_request`
      with a `paths:` filter (the workflow, the Tauri config, build script and icons, the
      crate's manifest, `gui/package*.json`, the root `Cargo.toml` and `Cargo.lock`,
      `rust-toolchain.toml`)
- [x] `release.yml`'s comment, `AGENTS.md` (the CI jobs, where the installers come from)
- [x] Verified locally (2026-12-17): `actionlint` 1.7.12 clean on the five workflows (it knows
      `timezone:`), every workflow pins `RUST_TOOLCHAIN`, `just check`
- [x] `fuzz.yml`: 10 minutes per target (the default of the weekly run and of a dispatched one),
      `docs/fuzzing.md`
- [x] File names outside a tag: `<version>-<commit>` in `build-gui.yml` (a pull request: its
      head commit) and in `release.yml`'s CLI archives and firmware zip; the tag-only jobs (sign,
      sign-macos, publish) keep the tag
- [x] Verified locally (2026-12-18): `actionlint` 1.7.12 clean on the five workflows, the
      naming step tried for a tag, a branch and a pull request, `just check`
- [x] Before the merge, on GitHub: the release dry run on the branch, and the PR's own
      `build-gui.yml` run (this PR changes the workflow), both green with the new file names
      (2026-12-18: dry run 50251748928 in 20 minutes, the sign and publish jobs skipped; the
      PR's build 50251749867 in 7 minutes, started by its `paths` filter; the PR's CI
      50251749665 without `gui-installers`; `tower-gui-1.2.0-e3bf194-...`,
      `tower-cli-1.2.0-e3bf194-...`, `tower-firmware-1.2.0-e3bf194.zip`)
- [ ] After the merge: `gh workflow run nightly.yml --ref main` at once (the build and the gate);
      the next morning, the first scheduled run started at 03:30 Prague time (`timezone` works)

### T43. Phase 3: firmware (GT4)

Status: in progress. The Devices page flashes both kinds of Core Module and the Radio Dongle from the set built with
the app, and pairs a node by cable; how: docs/gui/design.md, *Devices*. The hub's `devices` module, `tower_host::dfu`
(shared with `tower`) and the r1's images in the firmware set came with it (2026-12-14 to 2027-01-01). The gateway
steps aside while its dongle is flashed.

- [x] On the bench's r1 (2027-01-01): flashed from its bootloader and again while it ran, 52 s each, by the service as
      the app calls it (`crates/hub/tests/boards.rs`); it kept its pairing
- [x] The same by clicks in the app's window (2027-01-02, 55 s); its card keeps its place in the list meanwhile
- [x] A `.bin` of one's own
- [ ] An r1 on Windows (the WinUSB driver from Zadig) and on Linux (the udev rule)

### T36. Graphical interface

Status: in progress (2026-12-08). The GUI's work, T37 to T49 and T83 to T86; its decisions are D21 to D26, D29 to D34
and D46 to D49. What it is: docs/gui/design.md; what the previous generation's Node-RED flows did:
docs/gui/node-red.md. Left: T38, T43, T46, T47, T83 to T86.

### T15. Retire the previous TOWER generation

Status: in progress (2027-01-02). The repositories are deleted, not archived (D51, 2027-01-02, in place of what was
decided 2026-10-17).

**Why.** The new generation (this repository) replaces the C SDK's TOWER line, which still lives in more than 60 public
repositories of the organization: `twr-*`, `bch-*`, `bcf-*`, `hardwario-playground`, `hardwario-code`,
`hardwario-blockly`, `hardwario-tower-vscode-extension`. They confuse who starts with TOWER today.

**What it takes**, in this order, as a deletion can't be taken back:

- [x] The list: 66 repositories. No other repository of the organization on GitHub is built on them; 74 pages of the
      documentation and 16 of STEM link to them
- [x] The backup: each repository with its whole history, issues and releases' files (none has a wiki), restored once
      as a test. Of HARDWARIO Code and HARDWARIO Playground only the last installers (1.2.2, 1.6.0): all are 73 GB
- [x] The ZIP (350 MB): every repository with its history, the released firmware and the former documentation. Three old firmwares were built
      from it alone, without a network
- [x] The repository `tower-legacy` (D53, 2027-01-02): every old repository as a folder that can be read online, a release
      with the ZIP and HARDWARIO Playground 1.6.0; archived. Out of a fresh clone all 54 applications build without a
      network, and the files of the release match their checksums
- [x] The one page in the documentation (English and Czech), in place of 73: what it was, what replaces it, the
      download, the security notice of HARDWARIO Playground, the old topics; the addresses of the old pages lead to it.
      On the local branch `tower-legacy` of the documentation's repository, on top of the draft of T88
- [x] The page grown into a handbook (2027-01-02, the maintainer's wish): what still works, all 54 old applications with
      their last version, alias and successor, a server without the app, Home Assistant, LoRa, repairing the link to the
      SDK, a table of faults. Its recipes were run (server, flow, Home Assistant, builds). Corrected against the old
      documentation: the battery voltage is `battery/-/voltage`, and a Radio Dongle holds 31 nodes, not 32
- [ ] On hardware, as it is written from the code only: back from the new firmware to the old one with
      `bcf flash --erase-eeprom` and pairing again; the LED of a full Radio Dongle; the calibration of CO₂
- [x] The page is live (2027-01-02, the maintainer's word: at once, not with the first release)
- [x] The security notice (HWIO-SA-2027-01, `src/lib/security.ts` of the company's web) sends people to HARDWARIO Playground
      1.6.0 at `tower-legacy` (live before the old repository went)
- [ ] The STEM pages that lead into the old documentation or to an old repository, rewritten (T88)
- [x] STEM: the 36 pages that linked to the deleted repositories lead to `tower-legacy` (live 2027-01-02)
- [x] The list at firmware.hardwario.com/tower/api/v1/list (the old Playground, `bcf`, the VS Code extension) names files that
      exist again (2027-01-02, the maintainer's word): a fixed list of 64 firmwares in 280 versions, all in
      `tower-legacy/binaries`, in place of one built from GitHub at every start. Left out: `twr-gps-ice` and
      `twr-radio-burglar-alarm`, whose repositories had been gone before. Code: `cloud/firmware/tower-api` on the company's
      GitLab; it runs on the server `spine` in `/srv/tower-api`, where the former image (`tower-api:before-2027-01-02`) and
      compose file are kept. Installed from it: `bcf pull` works
- [ ] The maintainer: the GitHub token that stood in that repository and still stands in its history is to be revoked
- [ ] The handbook's rows about the list (what still works, the faults): the page still says it is broken
- [x] `twr-hardware` and `twr-enclosures` go too (D53): the schematics' links on the modules' pages lead to `tower-legacy`
      (on the same local branch)
- [x] The 66 repositories are deleted (2027-01-02, the maintainer's yes to the list), each compared with its backup right
      before. The backup stays on the maintainer's Mac, `~/hardwario/tower-legacy-backup`

## Decisions

- **D48. Who may open the dashboard of the flows** (T83, 2027-01-01). Built: every program and user of this computer,
  without a login, as the broker on loopback (residual risk 5); no web page, and nobody on the network. Options:
  (a) as built; (b) a switch that serves the dashboard on the network, for a phone, with a login and HTTPS.
  Recommendation: (a) now, (b) together with HTTPS for the app's API (T46).
- **D38. Binary log messages with a catalog on the host, to save flash.** The maintainer's idea
  (2026-12-31): not to be done now. The device would send a message's number and its values, and
  `tower`, TOWER Playground and the bench would hold the texts. Measured with a throwaway prototype
  (a macro in place of `log`'s, the format string's hash as the number; size only, never run on a
  board), images at 61a6970:

  | App | Text logs (now) | Binary | No logs at all | Free now |
  |---|---|---|---|---|
  | `radio_thermostat` | 194,104 B | 189,280 B | 182,256 B | 2.5 KB |
  | `radio_control` | 188,040 B | 182,976 B | 175,504 B | 8.6 KB |
  | `radio_climate` | 171,308 B | 166,188 B | 159,524 B | 25.3 KB |
  | `radio_gateway` | 150,600 B | 146,920 B | 142,040 B | 46.0 KB |

  So 3.7 to 5.1 KB: the texts are only about 3.5 KB, the calls still collect their values, and the
  shell keeps `core::fmt`. It would also shorten a line in the 1.5 KB console queue. The price: a
  message missing from the host's catalog (older or custom firmware) shows as a number, plain text
  logs have to stay for other people's firmware, and every reader of log lines changes (`tower`,
  Playground, the HIL bench). Options: (a) wait until an app runs out of flash; (b) do it for the
  SDK's and our apps' messages, with text logs still allowed beside them. Recommendation: (a), and
  (b) when something no longer fits, most likely in `radio_thermostat`. (T72 gave every one of these
  apps about 12 KB back the same day, so that is far off.)
- **D28. What keeps the dependencies current now that Dependabot is gone (T26).** The maintainer
  removed `.github/dependabot.yml` (ea3eab6, 2026-12-12): the organization turns Dependabot off,
  "dependency updates move to Renovate or a similar tool". What it did: weekly minor and patch
  PRs for the three Cargo lockfiles, `gui/`'s npm and the pinned Actions, with a 7-day cooldown,
  the TypeScript majors held for svelte-check; `rust-toolchain.toml` PRs that needed the
  workflow lines added by hand. Options: (a) Renovate (the GitHub app; `renovate.json` with the
  cargo, npm and github-actions managers, `minimumReleaseAge: "7 days"` for the cooldown, digest
  pins with the version comment for the Actions, `rust-toolchain.toml` (since T82 the one place of
  Rust's version but `rust-version`), groups as before, postcard held); (b) by hand: a T26 round every month or before a release (`cargo update` honouring
  the cooldown, `npm outdated`, the Actions), with `cargo audit` and `npm audit` in CI catching
  advisories in between; (c) the organization's tool, whatever it picks. Recommendation: (a), the
  setup the organization is moving to; (b) until it is in place. Also to settle: whether
  Dependabot's *security* updates and alerts (a repository setting, not the deleted file;
  `docs/security-model.md` §4.7 says they are on) stay on; the API does not show it to a
  non-admin token.

## Tasks

### T92. The LoRa Module

Status: open. The previous generation has twelve firmwares for LoRaWAN and goes away with T15; the maintainer wants its
support in this generation to follow (2027-01-02). The module has a CMWX1ZZABZ-078 with AT commands over a UART; the
company's own modem firmware for it is `hardwario/lora-modem`.

- [ ] A design first: which applications send over LoRaWAN, in place of the sub-GHz radio or beside it; the payload,
      taken from the kinds' property tables; where the keys are set; what Playground does for it
- [ ] `tower-modules`: the modem's AT commands and answers, host-tested; `tower::modules::lora` over its UART
- [ ] The applications, the hosts, the documents
- [ ] On hardware: joining a network, uplinks, downlinks, the current

### T47. Finish (GT8)

Status: open. What is left of the app's phases, none of it in the way of trying it.

- [x] `sk`, `de`, `pl`: the dictionaries, the manual with its pictures, the first flow, the installer (D29, 2027-01-02)
- [ ] *Messages*: topics outside the prefix on a remote broker
- [ ] *Dashboard*: several nodes in one chart (D33; the order and what is hidden came with T86, History has the
      charts of several nodes)
- [x] The release dry run; the signing environment and its secrets (T93, `docs/release.md`)

### T46. Phase 6: connect (GT7)

Status: open. The Connect page (the broker, a node's topics, Home Assistant, the AI assistants) and the broker's
settings (the network with a login and TLS, a remote one) came with T86.

- [ ] HTTPS for the API server, and with it the switch to listen on the network (`allow_lan`, removed in T51 while the
      server spoke plain HTTP; residual risk 13); the dashboard of the flows on a phone (D48)
- [ ] A REST API (`crates/hub/src/api/`, beside the MCP endpoint on its server and access policy: OpenAPI, `/metrics`,
      `docs/rest-api.md`, the contract test), when something needs it that neither MQTT nor MCP gives: nothing does yet

### T38. `gui/` in the workspace, CI and the one release line

Status: waiting for the first release, which waits for an app worth exploring (D27). The build side is done
(2026-12-11): the app is a member of the workspace, CI checks it, `release.yml` builds and signs everything under
one tag (D23), and `tools/notices.py` writes the licences.

- [x] The release dry run on `main`, and the `signing` environment with its secrets and variables (T93, `docs/release.md`)

### T32. Flash headroom of `radio_actuator`

Status: waiting (the Radio Dongle and both boards for a day). The app had 1.0 KB of flash left on the r2; shorter
paths in the image, less inlining and the SDK's own time base (T72) gave back more than the 4 KB that were asked
for. How it was done and what was tried without success: docs/firmware/taf.md, firmware/AGENTS.md.

- [ ] A soak over MQTT with the Radio Dongle and two nodes (`tower gateway`, `mosquitto_sub` recording,
      `tools/soak.py`)

### T31. The Climate, CO2 and Relay Modules: what the bench left open

Status: open (needs a PPK2, a second-revision Climate Module, a person at the bench)

T5, T6 and T29 are done on the console, over the radio and in the HIL group
(docs/firmware/results/2026-11-10.md). Not checked:

- [ ] **Currents** (a PPK2; with T4): the idle floor with each module fitted (datasheet sum:
      about 2.5 µA for the Climate Module's parts, 30 µA at most for the CO2 Module's sleeping
      UART bridge, 1 µA for each expander), the charge of a sampling round and of a CO2
      measurement with its 5 s top-up, and whether the top-up can be shorter.
- [ ] **The SHT30** of a second-revision Climate Module (`tower::sht30`: from the datasheet,
      host-tested, never on hardware).
- [ ] **The relay's contacts**: which one closes for `on` (the driver follows the legacy SDK's
      `true`), and that every pulse moves them, with a meter; the pulse on a battery supply.
- [ ] **Unplugging a module while the app runs**: the value leaves the reports (`taf::forget`),
      the module is found again when it comes back (the CO2 Module after a full charge).
- [ ] **A baseline correction of the LP8**: asked for after 8 days of uptime.
- [ ] **T3 with a strip** (`hil/tests/listening.rs` on `us915` passed on 2027-01-01 with a second
      Core Module as the gateway, docs/firmware/results/2027-01-01.md): `radio_control` on the hop
      schedule with a real LED strip running an effect (the strip task rendered throughout the
      bench runs, with no strip attached: its refill interrupt and the beacon windows were not
      seen together).
- [ ] **The LP8's state across a reset**: it is kept in RAM, so a reboot starts the sensor's
      filter over (as the legacy SDK did). Keeping it in EEPROM would cost a 23-byte record per
      measurement; once a day, or before a planned reboot, would do.

### T26. Every component at its latest production version

Status: waiting (a PPK2, the LED strip). The last round was T58 (2026-12-30). Until D28 names a successor of
Dependabot, which the organization switched off on 2026-12-12, the rounds are by hand.

**Rule.** Released, stable versions only: no pre-releases, no git revisions; at least 7 days old, unless it is the
only fix of a hole. Since 2027-01-01 cargo and npm refuse a younger one (`.cargo/config.toml`, `.npmrc`). A version
that cannot be taken is listed here with the reason.

- [ ] cortex-m 0.7.10 on the bench (an `isb` after every critical section): the STOP floor (a PPK2), and the
      strip's timing over the sweep of its effects. All else passed, 2026-11-10 and 2026-12-31

**Taken younger, as the only fix.** zbus 5.19.3 and 6.12.0 with zvariant 5.15.2 and their helpers (the app's
D-Bus on Linux), tar 8.2.2 (Node-RED's installer of blocks): 2027-01-01.

**Not taken, and why.**
- openssl-src 400 (OpenSSL 4): openssl-sys 0.9.118, the newest, requires `^300.2.0`.
- bare-metal 1.0.0: cortex-m 0.7.10, the newest, requires `^0.2.4` (0.2.5, unmaintained, RUSTSEC-2026-0110).
- cms and pkcs12 at a stable release: every p12-keystore since 0.3.0 requires their pre-releases; test-only, not in
  the `tower` binary.
- generic-array 0.14.9: crypto-common 0.1.7 pins `=0.14.7`.
- embassy-usb-synopsys-otg 0.4.0: embassy-stm32 0.6.0 requires 0.3.
- postcard 1.2.0 (and postcard-schema 0.2.6, postcard-derive 0.2.3): 0.6 to 1.9 KB more flash in every app, for
  nothing the firmware uses; 1.1.3 has no advisory. Look again at the next release, or when a fix needs one. Held in
  the manifests too since 2027-01-01 (`~1.1.3`): an update of the lockfiles had moved it that day, unseen.
- Node 26: nothing in the app's tree needs it, and 24 is supported to 2028-04.

### T22. The LCD thermostat: what the bench left open

Status: waiting (a PPK2)

- [ ] The idle floor with the module attached, a VCOM toggle, a page-mode show (its drawing runs sixteen times per
      show; estimated a few ms of CPU at 16 MHz)

### T14. Compatibility gate (before "production")

Status: open; the rules are decided (D39 to D45, 2027-01-01), the work waits for the maintainer's word

**Why.** Until TOWER has users, AGENTS.md says "no backward compatibility anywhere": formats and
protocols change freely and stale peers are only *detected* (schema tags), never supported. That
is right for development and wrong for a fleet in the field: sleeping nodes update slowly, a
gateway and its nodes will run different firmware during a rollout, and integrations read the
MQTT payloads. Decided 2026-10-17: keep compatibility out until then, and gate the first users on
this checklist.

**When.** Ready on the day the maintainer says "production" (D45). Releases before that day break what they
like and say so.

**What it takes** (the first two are free only until that day, as they change what is on the air):
- [ ] A frame with a flag the firmware does not know is dropped. Today a `DATA` frame's unknown flag is
      ignored and its payload goes to the app as an ordinary message, so no flag can ever be added (D42)
- [ ] A test that holds the form of the messages (`RADIO_TAG` covers nothing else since T77), and the bridge
      answers a node in the form it speaks (D39, D41)
- [ ] A layout number in the records that have none (the node's pairing, the apps' records), and the
      conversion's first case, power cuts included (D43)
- [ ] The simulator runs `sim-device` of another checkout for some of the boards (D39), and starts one on a
      stored EEPROM (D43)
- [ ] The dongle's update offered by `tower gateway` and by TOWER Playground (D40)
- [ ] `CHANGELOG.md` and the update guide (D45)
- [ ] The numbers that count an unpublished past start again at 1: the pairing's (v4), the EEPROM store's
      (`TKV2`), MQTT's `schema`, the release's if the maintainer wants a v1.0.0.
      Last, as each moves the pinned test vectors
- [ ] The rustdoc gate stops allowing a public doc's link to a private item (drop
      `-A rustdoc::private-intra-doc-links` from the `doc` recipe and the host CI job, allowed during T37's
      extraction, 2026-12-10); every such link in `tower-host` and `tower-mqtt` is rewritten to a public item or
      to plain text, so the released docs have no dead links
- [ ] AGENTS.md: the section "Compatibility: none" and the matching "Don't" line replaced by the promise

**Done when.** Each of D39 to D45 is written in the docs it concerns, with the implementation or the test that
backs it, and AGENTS.md states the promise instead of its absence.

### T13. Provisioned ATSHA204A as a secure element (manufacturing)

Status: open

**Why.** Every Core Module carries an ATSHA204A (I2C 0x64), which the SDK today only puts to
sleep (`board::atsha_sleep`, the `AtshaGuard` bus wrapper). Provisioned in production, it would
give the radio network two things the MCU alone can't:
- **Device attestation**: during the keyed join (E4, docs/firmware/radio.md), the gateway sends a
  random challenge and the node answers with the ATSHA's HMAC-SHA256 over it under a secret slot
  key that never leaves the chip, so the host knows it is talking to a genuine, provisioned
  board and not to a clone holding a copied link key.
- **Keys at rest**: the link keys (today plain records in the data EEPROM, protected only by the
  flash readout protection) stored in, or wrapped by, an ATSHA slot, so an EEPROM dump no longer
  yields them.

**What's needed.**
- A manufacturing step that writes a per-device secret into a slot (random per device, or
  diversified from a factory master key and the device identity) and records it host-side for
  the attestation check, then **locks the config zone and the data zone** (one-time, irreversible:
  slot policies must be final before the first production run).
- An SDK driver: wake / command / sleep over the shared I2C2 bus (the wake and sleep handling in
  `board.rs` already exists), the HMAC and nonce commands, CRC-16 framing.
- A keyed-join extension carrying the challenge and the HMAC answer, a host-side verifier, and a
  policy for unprovisioned boards (development kits).
- A power check on the PPK2: every ATSHA command wakes the chip (hundreds of µA while awake).

**Decided (2026-10-17).** The ATSHA204A's 72-bit serial number is **not** used as an identity:
anyone with the board can read it and it proves nothing without a provisioned secret. The device
identity is the MCU's factory unique ID (`board::unique_id`, shown as `uid:` in `system resource
print`).

**Done when.** A provisioned board keyed-joins with a verified attestation and an unprovisioned
or cloned one is refused (logged), the link keys survive a reboot without being readable from
the EEPROM, and the manufacturing procedure (provision, lock, record) is documented.

### T12. Test layers to add

Status: open; what needs no hardware is done (mutation tests of eleven crates, the MQTT page held against the bridge,
snapshots of both terminal screens, the bridge against a real Mosquitto, `tower nodes` end to end, the simulated
network). What each layer is for: [docs/test-strategy.md](docs/test-strategy.md), whose numbers these are.

- [ ] 1, nightly HIL: a self-hosted runner on the bench machine, the bench left cabled
- [ ] 2, a long soak: the gateway and two or more nodes for 24 to 72 h, an MQTT recorder (T32)
- [ ] 3, power loss and brown-out: a USB hub with per-port power switching, later the PPK2 in source mode
- [ ] 4, energy per event: PPK2 and J-Link
- [ ] 7, latency budgets: a bench GPIO on the button line
- [ ] 8, USB plug cycling: the power-switching hub
- [ ] 9, radio pre-compliance and range: SDR, step attenuators, a jammer board
- [ ] 10, environment: a temperature chamber, ESD
- [ ] 11, end-of-line test: a fixture, a reference dongle
- [ ] 12, release qualification: the bench, on release artifacts

### T11. STOP-mode regulator bits after every wake (power)

Status: waiting (a PPK2; the main bench has one). Solved in the firmware by T72, 2026-12-31: the SDK's own
executor sets `PWR_CR.LPSDSR` (the low-power regulator), `ULP` and `FWU` (VREFINT off) before every STOP,
and clears `LPSDSR` after it, so a plain Sleep at 16 MHz always runs on the main regulator (RM0367,
PWR_CR). embassy cleared the bits at every wake and the SDK put them back every 500 ms only.
`examples/stop_wake.rs` checks the regulator after every wake.

**Done when.** PPK2: a node with an LED background pattern and a 1 s timer task idles at the same floor as
`lowpower` (5.1 µA at 1.8 V on 2026-07-12, on embassy's executor), and `lowpower` itself still does.

### T10. FHSS in the product apps (US 915): remaining verification

Status: open (needs the PPK2 and a lab, not the code)

**Done 2026-10-18.** `radio_gateway` and `radio_button` hop on `us915` (FCC §15.247): the gateway
is the hop master, the node follows the schedule with every send, pairs on the rendezvous carrier
at low power (§15.249) and re-acquires after a sleep by prediction on the crystal clock
(`clock::now_ms`; embassy's `Instant` runs on HSI16, ±1 %). docs/firmware/radio.md
(*Spectrum-access modes*, "In the product apps") and docs/firmware/gateway.md (*US 915*) describe
it. Bench (Radio Dongle + two Core Modules, `us915`): OTA pairing of both nodes at low power;
clicks delivered within one slot; remote shell downlink in the uplink's slot, the reply one chunk
per slot; both nodes booting at once (a collision, then the random retry backoff); the gateway
beaconing every slot (all 80 channels, even per-channel airtime in `gateway status`).

**Still to verify:**
- The receive cost of re-acquisition (a predicted beacon catch after a sleep, the 15 min resync,
  the 24-48 s rescan after pairing or a reboot) and the STOP floor with the RTC sub-second counter
  at 1024 Hz (`board::init`; the asynchronous prescaler dropped from 127 to 31).
- The EIRP of `config::PA_INDEX_LOW` (about -6 dBm estimated from the PA ramp) against §15.249,
  with the product antenna.
- The §15.247 numbers (channel count, dwell, bandwidth) against the current FCC KDB, with an
  accredited lab, before any product claim. Until then: no US deployment claims.

**2026-11-10: asked for, not done.** Each of the three needs an instrument the bench does not
have: the first a PPK2 (a current, and the STOP floor), the second a calibrated receiver or a
spectrum analyser with the product antenna, the third an accredited lab. Nothing in the code is
open. The first item's *times* (how long the receiver is on for a predicted catch, a resync, a
rescan) can be read from the log without a PPK2 and would turn into charge with the SPIRIT1's
datasheet current; that is an estimate, not the verification this task asks for.

### T9. Two-board verification of the 2026-10-17 batch

Status: waiting (a PPK2). Pairing, lost confirmations, replays, moved keys and the backoff passed on the bench,
last on 2026-11-09 (docs/firmware/results/2026-11-09.md); the HIL groups repeat them.

- [ ] The idle floor of a node with the watchdog's pet interval (about 7.4 s)

### T8. Root cause of the first failed EEPROM program

Status: open (waiting for the bench to catch one)

**Why.** 8a24fe5 clears stale flash error flags before each EEPROM program and retries once, so
one failure no longer wedges storage (see D6). What made the first program fail on the bench is
unknown.

**What it takes.** Watch for `storage: EEPROM program at ... failed: ... (SR ...)`; the logged
`FLASH_SR` names the error (write protection, alignment, size), then find its source.

**Done when.** The cause is known and fixed, or shown harmless and documented in
docs/firmware/storage.md.

### T4. Battery Module: battery voltage, power numbers, a long soak

Status: open

**Why.** The taf apps have run on USB power only. The sleeping apps are meant for batteries.

**What it takes.** A Battery Module driver and the battery voltage as a common property of every
sleeping app (then also the simulation's battery fault, T53); the PPK2 power numbers of each sleeping app (idle floor, energy per report and per
event); a long soak on batteries.

**Done when.** Every sleeping app reports its battery voltage over MQTT, docs/firmware/taf.md
lists the measured power per app, and a soak of a day or more on batteries passes.

## Done

One line each, highest number first; the commits have the rest. What was decided on the way is in
[docs/decisions.md](docs/decisions.md), what was measured on the boards in
[docs/firmware/results/](docs/firmware/results/).

- **T94.** The app's broker runs without a Radio Dongle: TOWER Bridge (the lesson L104), flows and other programs
  need none. 2027-01-02 (the commit that says T94)
- **T85.** TOWER Playground reviewed and brought up to date; *MQTT* is *Messages*. 2027-01-02 (7405a67, the rest with T86)
- **T82.** The whole project reviewed: architecture, names, protocols, workflows; rmqtt as the embedded broker
  (D47). 2027-01-01 (de66a15)
- **T81.** The Radio Dongle on the new firmware, all HIL groups with it. 2027-01-01 (with T82)
- **T80.** The licences of what the firmware download contains. 2027-01-01 (7905856)
- **T79.** No `CLAUDE.md` any more: `AGENTS.md` alone. 2027-01-01 (76a1418)
- **T78.** What was still carried along for the sake of the past: next to nothing. 2027-01-01 (d89e6b0)
- **T77.** Nodes describe themselves (D41). 2027-01-01 (b5f3e62)
- **T76.** The gateway hears its nodes while a pairing window is open. 2027-01-01 (d89e6b0)
- **T75.** Before the first release: a fault soak, a fresh review, the guide as a newcomer reads it. 2027-01-01 (0b8a7a2)
- **T74.** The node and the gateway simulated on the computer (`crates/sim`). 2027-01-01 (34b628a)
- **T73.** The hub: every retained value of a large network, a failed cable pairing, the waiting times. 2027-01-01 (with T82)
- **T70.** A command right after a listening node's start. 2026-12-31 (2741643)
- **T69.** A faster X25519: a pairing in under 2 s. 2026-12-31 (8a2db4f)
- **T68.** RAM headroom of the radio nodes. 2026-12-31 (b9c9263)
- **T67.** The node keys are renewed (D37). 2026-12-31 (e2a9895, eafa843)
- **T66.** Flashing over the USB bridge in half the time. 2026-12-31 (61a6970)
- **T65.** A page for somebody who just got a kit. 2026-12-31 (f5a6406, ef63e64)
- **T64.** A node's values from the command line. 2026-12-31 (4b252c6, 6e492ed, ef63e64)
- **T63.** An attacker on the bench. 2026-12-31 (511060d, 456d2ab, ef63e64)
- **T62.** The network's security kernels under a fuzzer. 2026-12-30 (456d2ab)
- **T61.** The radio tests on two Core Modules, before and after. 2026-12-31 (c0cd5e9, 6e9037f, 456d2ab, 7e3e3aa, ef63e64)
- **T60.** The terminal screens, clearer and better looking. 2026-12-31 (6e9037f, 456d2ab, 6e492ed, 3f634db)
- **T59.** The pairing without the code (D36). 2026-12-31 (c0cd5e9, 456d2ab)
- **T58.** Every package at its latest version, the round of 2026-12-30 (T26). 2026-12-30 (5b37ae8)
- **T57.** Pairing with one 5 s hold of the button (D35). 2026-12-30 (3fcb725)
- **T55.** A .deb package of TOWER Playground next to the AppImage (issue #43). 2026-12-30 (751a92f)
- **T54.** Switch the gateway's Radio Dongle while the app runs (issues #32, #33, #35). Tried with two dongles on
  macOS and Windows; on Linux with the simulated one only. 2027-01-01 (#46, #47)
- **T52.** A generated API token is saved (issue #34). 2026-12-18 (605b804)
- **T49.** `just gui <recipe>`: the app's recipes in `gui/justfile`. 2026-12-16 (efcf133)
- **T48.** One task list; the standalone GUI plan retired. 2026-12-15 (eb9cc29)
- **T45.** Rules: the engine, the page, the notifications (GT6). 2027-01-01 (with T86)
- **T44.** The dashboard and the history (GT5). 2027-01-01 (with T86)
- **T42.** A node's page and the Messages page (GT3). 2027-01-01 (with T86)
- **T41.** The shell of the app, the Nodes page, Settings, the first start, the simulated mode (GT2). 2027-01-01 (with T86)
- **T40.** The service skeleton (GT1): `crates/hub`. 2026-12-14 (eb9cc29)
- **T39.** `node status` right after a reset said "not paired". 2026-12-30 (456d2ab)
- **T37.** The host bridge as libraries: `crates/host`, `crates/mqtt`, `crates/rules`. 2026-12-10 (da7ef45, 2131db7, f6e2ee1)
- **T35.** Every thermometer of a climate node on MQTT (D17, D19). 2026-12-30 (cb3b25c, 37f6420, 1a95d1d)
- **T34.** The relays by their kind: `power-relay` and `signal-relay` (D16). 2026-11-10 (5bc0220)
- **T33.** A board that was the gateway lost its node pairing. 2026-12-30 (5f9076a)
- **T30.** Sets beyond the gateway's queue were dropped without a word. 2026-11-10 (f3c0ee9)
- **T29.** The CO2 Module for `radio_climate`. 2026-11-10 (190eb75)
- **T28.** `tower` 1.2.0 (D7). 2026-11-09 (ac96077)
- **T27.** One spelling for a bool setting. 2026-11-09 (692b1b5)
- **T25.** Dry run of the CLI release (D7). 2026-11-09 (9b310ca)
- **T24.** The embassy-stm32 EEPROM error-flag bug: upstream has fixed it (D6). 2026-11-09 (9b310ca)
- **T23.** The bridge knows node kinds across its own restart (D5). 2026-11-09 (0ec5ca8)
- **T21.** A reboot command for the gateway (D8). 2026-11-09 (56a20ae)
- **T20.** The Core button the same in every node app; pairing and factory reset at power-up (D12, D13). 2026-11-09 (f16a7b7)
- **T19.** A lost `Info` was resent only with the next heartbeat. 2026-11-09 (1346d62)
- **T18.** Flash headroom: 5.7 KB back in every app. 2026-11-09 (78b6ad7)
- **T17.** Thermometer and accelerometer in the taf runtime. 2026-11-09 (4d976ed, de28dba)
- **T16.** The documentation into `docs/` (D9, D10, D11). 2026-11-09 (102ff61, 8eb59e5)
- **T7.** HIL: OTA pairing of a taf node and a sleeping node's `set`. 2026-11-09 (d618cd5)
- **T6.** The Relay Module for the relay node (D16). 2026-11-10 (190eb75, 2195cb2)
- **T5.** The Climate Module's sensors for `radio_climate` (D15, D17). 2026-11-10 (190eb75, 2195cb2)
- **T3.** A listening node on US 915. 2026-11-10 (fe6c530, faa4107, 33d73d8, 81bdb99, 35a3677)
- **T2.** The LCD thermostat (D1, D14). 2026-11-09 (4504f6a)
- **T1.** One list of work: TODO.md and firmware/TODO.md merged into TASKS.md. 2026-11-09 (2a5bfa1)
