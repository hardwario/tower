# TASKS: the GUI

The one list of work on TOWER Playground, the desktop app (`gui/`, the service in `crates/hub`,
the rules engine in `crates/rules`): numbered **decisions** waiting for the maintainer and
numbered **tasks**. Items are numbered `GT` (tasks) and `GD` (decisions) so references stay
unambiguous next to the root [TASKS.md](../TASKS.md)'s `T` and `D`; the root's T36 points here,
and the monorepo-wide parts (the crate split, the workspace, CI, the release line) are the root's
T37 and T38. The design: [docs/architecture.md](../docs/architecture.md) (the host crates, the
service, build and release) and [docs/gui/design.md](../docs/gui/design.md) (the product and the
front end).

The rules are the root file's (AGENTS.md, "Tasks and sessions"): the task is added or set `in
progress` before the work, its checklist ticked as steps finish, marked `done` with the date and
its commits once resolved; a question for the maintainer becomes a decision with the options and
a recommendation; numbers are never reused or renumbered; every section lists its items by
number, highest first.

Task status: `open`, `in progress`, `waiting (GDn)` (blocked on a decision), `done`.

## In progress

(None.)

## Decisions

- **GD6. The Console in the GUI.** Options: (a) phase 7 (the CLI's `tower console` covers it;
  the GUI's value for beginners is flashing and pairing); (b) phase 3 with the Devices page.
  Recommendation: (a).

Design choices the documents state as the design, not as decisions (each with its alternative
in one line there): the API port 8181; REST timestamps in seconds, IPC timestamps in
milliseconds; enum values stored as text names; timers after sleep fire late in due order and
schedules are skipped beyond a 10 min grace; the broker's PKCS#12 password as a settings field;
the Rules editor inline on the page rather than a side panel; the MQTT explorer ring in the hub;
the service as an MQTT client of the bridge.

## Tasks

### GT8. Phase 7: finish

Status: open (after GT7; GD6)

- [ ] The Manual (`docs/gui/manual/<lang>.md`, `manual-screenshots.mjs`)
- [ ] `sk`, `de`, `pl` (GD1)
- [ ] The Console sub-view on Devices (GD6); the radio RSSI sparkline on the gateway card
- [ ] Dashboard customisation (hidden props, property cards, titles; GD5)
- [ ] Open at login (the window opens at login; closing it quits, GD2)
- [ ] The About page's notices (`THIRD-PARTY-NOTICES.md`, written by `tools/notices.py` since
      T38); the fonts and icons the shell brings added to its list
- [ ] The release dry run (`release.yml` by `workflow_dispatch` on `main`); the signing
      environment and its secrets (the maintainer's step, listed in the architecture)

**Done when.** A signed `.dmg`, an AppImage and a portable `.exe` come out of one dry run; the
manual opens in every shipped language. Deferred: a phone dashboard, Rust-written rules in the
app, `/mcp`.

### GT7. Phase 6: connect

Status: open (after GT6)

- [ ] The REST API (`crates/hub/src/api/`: the server and policy lifted from tower-bridge, the
      `ROUTES` table, OpenAPI, `/metrics`; the server tests and the contract test over
      `docs/rest-api.md`)
- [ ] `docs/rest-api.md` and its row in `docs/README.md`; the `docs/security-model.md` additions
      listed in the architecture
- [ ] The Connect page (broker, REST API with the token, the Home Assistant generator, the
      Node-RED probe and the bundled example flows under `gui/examples/node-red/`)
- [ ] Settings Broker (embedded on the network with login and TLS; external), API, History
      retention, the explorer size; "Reveal key" in the detail

**Done when.** `curl` with the token reads a node's history over the LAN; a Node-RED on the same
machine imports an example flow and shows events; `tower nodes list` works against the app's
broker. Deferred: MQTT discovery, `/mcp` (GD4).

### GT6. Phase 5: rules

Status: open (after GT5)

- [ ] `tower-rules`: the data, the engine, the semantics and the scripted and invariant tests of
      the architecture; the fuzz target and its row in `docs/fuzzing.md`
- [ ] The runner in the hub (timers, `Tick`, notify through the Observer, the webhooks thread
      with its limits, templates, `rules.json`, the `rule_log` table)
- [ ] The Rules page: the list, `RuleForm` with its editors, the examples (`gui/examples/
      rules.json`), "Test actions", Notifications, Recent
- [ ] The built-in notifications (gateway lost or back, a node silent beyond 3 x its heartbeat,
      a node joined while pairing) and the OS notification path (macOS inside the signed bundle)
- [ ] `docs/rules.md` (the user-facing guide) and its row in `docs/README.md`

**Done when.** The eleven base examples load against the simulated nodes; the hall light and the
triple click work on real boards; a webhook reaches a test endpoint. Deferred: thresholds drawn
in charts.

### GT5. Phase 4: the dashboard and the history

Status: open (after GT4)

- [ ] The history store (`crates/hub/src/store/`: schema, writes in batches, hourly, retention,
      history ladder and gap rule, events, export CSV / XLSX; the tests of the architecture)
- [ ] `get_history`, `get_events`, `get_event_counts`, `get_data_range`, `export_csv`,
      `export_xlsx`, `export-progress`
- [ ] The Dashboard: `NodeCard` (header, body by content, sparkline, chart, maximize, drag),
      `dashboard.json` with `dashboard-layout.svelte.ts`, the span control
- [ ] The History page: the series picker, `PropertyChart`, the table, Events, export
- [ ] The sidebar node lines with health; "N today" in `EventSummary`; "Load older" in the detail

**Done when.** After a night of running, the dashboard shows every node's card with a chart and
the History page exports a CSV of it. Deferred: property cards, pages, hidden props, °F.

### GT4. Phase 3: firmware

Status: open (after GT3)

- [ ] `tower-flasher` in the app (UART and DFU), `target.rs` moved to `tower-host`
- [ ] The Devices page: the USB list with `Describe` when free, `FlashWizard` (the bundled
      matched set or a file, confirm, progress, done or error with hints), Reset, Pair by cable
- [ ] The matched images bundled at build time (the `firmware` CI job's artifacts as Tauri
      resources; a dev build downloads the release's `tower-firmware-v<version>.zip`)
- [ ] The gateway pause while its dongle is flashed; the `wrong_firmware` / `schema_mismatch`
      banner actions
- [ ] The first-run card's "flash `radio_gateway`" step wired to the wizard

**Done when.** A fresh Core Module becomes a `radio_climate` node from the app alone and is
paired by cable; a dongle on another schema is reflashed from the banner. Deferred: the console.

### GT3. Phase 2: control and see

Status: open (after GT2)

- [ ] The node detail (State with `TopicInfo`, Controls with pending, Settings, live Events, the
      Remote shell, Danger)
- [ ] The property tables in the snapshot (`kinds`), `props.ts` (`widgetFor`, `health`,
      `groupByAccess`, `labelOf`), `PropertyWidget` and its five widgets, `pending.svelte.ts`
- [ ] `set_property` validation in the back end (range, settable, kind known, gateway down)
- [ ] The shell surface (`send_shell`, `drop_queued`, `list_queue`, `shell-response`,
      `shell-pending`)
- [ ] The MQTT page (the ring, filters, pins, the publish form, `mqtt_watch` on an external
      broker, export)
- [ ] Preview and smoke cases for every state of the phase

**Done when.** A relay is switched from the detail with the pending state clearing on the node's
report; a remote shell line runs; the MQTT page shows the `set` the GUI sent. Deferred: charts,
history, rules.

### GT2. Phase 1: the shell and the Nodes page

Status: open (after T38 and GT1)

- [ ] The copied shell and style (`app.css`, fonts, logos, `App.svelte`, the sidebar, the status
      block, badges, About); i18n `en` + `cs`; `src/preview.ts` mocking the phase's commands;
      `scripts/ui-smoke.ts` with the phase's cases (T38 left a placeholder page, a preview
      that mocks only the version, one smoke case and `src/repo.test.ts`)
- [ ] The app's own icon (`gui/src-tauri/icons`: T38 copied tower-bridge's as a placeholder)
- [ ] The `gui` CI job green (T38)
- [ ] The Tauri shell: the window (`main`, 1060 x 820, min 780 x 560), `logging.rs`, single
      instance, update notices, `AppObserver` turning Observer calls into events, the commands
      of the phase
- [ ] The Nodes page: the pairing panel (OTA window, SAS, cancel, errors with hints), the table
      (rename, remove with inline confirm), the gateway card
- [ ] The banners (every row but the API one) and the first-run card
- [ ] Settings General / Gateway / About
- [ ] Simulated mode (`--simulate`, "Try the demo")
- [ ] `gui/AGENTS.md` + `CLAUDE.md`, `gui/README.md`

**Done when.** A user with a dongle pairs a node, names it and sees it in the table; the same
flow runs in simulated mode in CI; every nav entry exists ("Coming in a later version" on the
unbuilt pages).

### GT1. The service skeleton (`crates/hub`)

Status: open (after T37)

- [ ] `paths` in `tower-host` (the data folder `com.hardwario.tower`, `--data-dir`,
      `TOWER_DATA_DIR`, the portable mode, `simulated/`)
- [ ] `lock` (`tower.lock`, `File::try_lock`, the holder's program and pid)
- [ ] `settings` (the file of the architecture; tests: atomic save, unknown keys kept, an
      unknown version loads field by field; `broker_access` validation on save)
- [ ] `state` (`ServiceState`), `Observer` + `Silent`, `Service::start` / `shutdown` (tests with
      tempfile data dirs)
- [ ] The supervisor (local mode: `Gateway::start`, refusals, restart on loss, device log lines)
- [ ] The link (the rumqttc consumer of `{prefix}#`, `classify_published`, the payload parsers
      shared with the engine, the topic-coverage contract test over `docs/cli/mqtt-api.md`)
- [ ] RPC over `gateway/cmd` / `gateway/rsp/{id}` with minted ids and timeouts
- [ ] The MQTT ring with sequence numbers, both directions, secrets redacted
- [ ] `simulate` (the fake dongle driving the real engine and broker)
- [ ] `crates/hub/AGENTS.md` + `CLAUDE.md`; rows in the layout tables and `docs/README.md`;
      `docs/test-strategy.md` (the topic-coverage test)

**Done when.** `Service::start` with `Silent` runs the simulated gateway end to end (registry,
states, events, pairing, RPC) in a test with a tempfile data dir; `just check` green.

## Decided

- **GD5. Dashboard cards per node or per property.** Options: (a) one card per node in phase 4
  (pairing creates it; every kind works without configuration), property cards (several nodes
  in one chart) added by the user in phase 7; (b) per property only (the user composes every
  card). (a) (the maintainer): the stored model has both card kinds from the start. 2026-12-10.
- **GD4. `/mcp`.** Options: (a) after phase 7, once the REST surface has settled (tower-bridge's
  `mcp.rs` and `stdio.rs` lift in a day); (b) with phase 6; (c) never. (a) (the maintainer).
  2026-12-10.
- **GD3. Where rules and the dashboard layout live.** Options: (a) JSON files next to
  `settings.json` (`rules.json`, `dashboard.json`; atomic saves, 0600; hackable with an editor
  and git; readable by a headless runner; the REST API writes the same file); (b) a `documents`
  table in `history.db` (one file, atomic with the log, but a DB browser to edit). (a) (the
  maintainer): the database keeps measured data and the log only. 2026-12-10.
- **GD2. What closing the window does.** Options: (a) window first with a tray: closing the
  window keeps the gateway, the rules and the history running behind a tray icon; (b) the
  window is the app: closing it quits, on every OS; (c) tray first, as tower-bridge (the window
  opened from the tray menu, a Dock icon on macOS only while it is open). (b) (the maintainer):
  one behaviour on every OS, and no dependence on a tray, which stock GNOME shows only with an
  extension. No tray icon at all; Cmd+Q / Ctrl+Q quit too; a second launch focuses the window;
  "Open at login" stays. While the app is closed nothing runs (no gateway, rules, history or
  API); unattended automation is the headless hub of the root's D26. 2026-12-10.
- **GD1. Languages.** Options: (a) `en` + `cs` now; `sk`, `de`, `pl` (tower-bridge's set) at
  the first public release, once the strings have stopped moving; (b) five from the start. (a)
  (the maintainer): Czech is the maintainer's language and Playground's second; every new
  string costs five translations while the UI still moves. 2026-12-10.

## Done

(Highest number first; one line each.)
