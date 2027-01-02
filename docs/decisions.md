# Decisions

What the maintainer decided about TOWER, and why, highest number first. A question that waits for an
answer is in [TASKS.md](../TASKS.md), *Decisions*; once answered it moves here with its number and its
date. Numbers are never reused: `D14` in a comment or a commit is the entry here. `T` numbers are tasks,
in TASKS.md. Where a decision shaped the design, the component's own page describes the result; this
page keeps the reason and what was passed over.

## After "production" (D39 to D45)

Answered in one interview on 2027-01-01, with one sentence over all of them: nobody uses TOWER today, so
versions and compatibility are no subject yet, the next release may even be a v1.0.0, and nothing is
carried along for the sake of the past; but the mechanisms are to be ready on the day the maintainer says
"production" (T14).

- **D45. When the promise starts.** On the day the maintainer says "production", not with a version
  number. Until then every release may break anything, and says so. From then on: one `CHANGELOG.md` for
  the whole release, written for users; fixes only in the newest release. 2027-01-01.
- **D44. MQTT, the command line and the files on the computer.** Anything may change, as today; the
  `schema` number in `gateway/status` tells. Passed over: additions only, with removals announced six
  months before a major version. 2027-01-01.
- **D43. What a board has stored, when its firmware is updated.** Pairing, keys and settings stay: from
  "production" on new firmware reads what every earlier release stored and converts it, so that a power
  cut at any moment loses nothing. The habit: a new record gets a new key, an old one keeps its layout.
  Going back to an older firmware is not promised. The test: the EEPROM of every release, started with
  the new firmware in the simulator. Passed over: pairing again after such an update. 2027-01-01.
- **D42. The radio frames, the pairing and the key renewal.** From "production" on they are only added to
  (a new frame type or flag, which older firmware drops). The one exception is a security hole that
  cannot be closed by adding: a new major version, which says so; the frame's 3-bit format marker stays
  free for that day. Passed over: a version both ends agree on (code in every board, and an attacker
  forces the weaker one). 2027-01-01.
- **D41. What nodes report and what they are told.** Nodes describe their properties themselves, before
  the next release (T77). Until then the radio tag covered the table of every node kind, so one new
  property in one app made every node in the field unreadable. Measured first: 1.1 to 1.4 KB of flash, 6
  to 11 uplinks once per firmware, not per node. It also lets anybody's own app show its values in
  `tower`, over MQTT and in Playground. Passed over: tables that only grow, known to the host alone.
  2027-01-01.
- **D40. The cable: `tower` and a board of another release.** The tag stays as it is: the board is
  refused, the program names its version and offers the update, which keeps the pairing (D43). Passed
  over: decoders for older boards. 2027-01-01.
- **D39. What must work with what.** Until "production" only one release, as today. From then on a node
  of an earlier release goes on working with a newer program and its dongle (D41 and D42 make that
  possible); the dongle is updated with the program. The test: the simulator runs boards of an earlier
  release against the new ones. 2027-01-01.

## The radio network and the nodes

- **D52. Which firmware the STEM lessons get first.** All three pieces, in this order (T89, T90, T91): `radio_climate`
  learns the VOC-LP Tag and shows its values on an LCD Module; a new `radio_sensor` for the Sensor Module, where what is
  on a terminal is a setting of the node (pulse counter, contact, flood) and what is on 1-Wire is found by itself (the
  Soil Sensor, DS18B20 thermometers); vibration in `radio_motion`, from the accelerometer every Core Module has. Written
  without the parts on the bench, tried a day or two later. Passed over: an application per lesson, as the previous
  generation had (a door, a flood, a pulse and a soil firmware, alike but for a few lines). 2027-01-02.
- **D37. Should a stolen node key open the traffic recorded before (forward secrecy)?** No: the key is
  renewed (T67). Node and gateway run the pairing's X25519 exchange again under their present key, on
  request and every month or so, and keep the new key, the old one mixed in. The drawbacks were weighed:
  more code in the most sensitive place; a copy of a key made before a renewal is useless after it (also
  for a replacement gateway); and who has the present key can still renew in the node's name and lock the
  node out. Passed over: leaving it; a ratchet, each end replacing the key by a one-way function of itself
  (it does not lock out a thief who has the present key); EDHOC
  ([RFC 9528](https://www.rfc-editor.org/rfc/rfc9528)), whose Rust library
  ([lakers](https://docs.rs/crate/lakers/latest)) documents one cipher suite, P-256, so a second curve
  next to ours, and whose pre-shared key method is still a
  [draft](https://datatracker.ietf.org/doc/draft-ietf-lake-edhoc-psk/). 2026-12-31, after an outside
  review of the protocol.
- **D36. The 6-digit code of the pairing.** Dropped. Comparing a code needs a display on both ends; a node
  has a button and a LED, so nobody compared it, and a check nobody makes protects nobody. Pairing over
  the air is an unauthenticated key agreement: a listener learns nothing from it, an active attacker
  during the open window is not detected. Where that matters, the node is added over the cable (a random
  key from the PC to both ends; [security model](security-model.md)). 2026-12-30, after an outside review
  of the protocol.
- **D35. How a node starts pairing** (revises D12). One hold of 5 s, at any time, on a node that is not
  paired or whose gateway does not answer; pairing starts at 5 s, however long the button is held after
  that. A node paired with a gateway that answers keeps the power-up gesture (D12), so its button stays
  the app's. Passed over: 3 s; a window to release the button in. 2026-12-30.
- **D19. A climate node publishes every thermometer it has, always.** The setting `temperature-sources` is
  gone: what it saved a battery node was small (the SHT20's second conversion, 36 mC a day at a 60 s
  round, against about 440 mC a day for a bare Core Module asleep, and one more uplink per heartbeat,
  which a report of ten values made unnecessary). 2026-11-11.
- **D17. Which thermometer a climate node reports.** Every one, each under its own name, and none as the
  plain `temperature`: the thermometers are the group `temperature/` on MQTT with a level per source
  (`temperature/system`, the Core Module's, in every kind; `temperature/climate`, `/hygrometer`,
  `/barometer`, `/co2`). One temperature per node would have been the Core Module's, which on a USB
  powered board reads 0.5 °C above the Climate Module's; a plain `temperature` beside the named ones was
  always a copy of one of them, and which one changed when a module was plugged in. A level per source
  lets a client take `nodes/+/state/temperature/+`; the price is that a property is no longer exactly one
  topic level. Passed over: flat names (`temperature-system`, ...). 2026-11-10.
- **D16. The Relay Module is a control of its own.** A node with both modules switches two loads:
  `power-relay` is the Power Module's, `signal-relay` the Relay Module's. Both follow `relay-boot`, and a
  click of the Core button switches both. Passed over: one `relay` property driving both relays.
  2026-11-10.
- **D13. A node's own button actions.** Kept on top of the reported `button` events (the relay node's
  click and hold). 2026-11-09.
- **D12. The power-up gesture and the BOOT button.** The sequence starts right after power-up: the LED
  blinks once, the button pressed within 3 s and held runs the stages (pairing, factory reset).
  2026-11-09; pairing a node without a gateway has been simpler since D35.
- **D5. Where the bridge remembers node kinds across its own restart.** In the gateway's registry, read
  with the node list at start. 2026-11-09; since D41 the registry holds the fingerprint of the node's
  property table.
- **D4. Listening nodes on US 915.** Later; done the day after (T3). 2026-11-09.

## The firmware's images

- **D20. Integer sub-seconds in embassy-stm32's RTC read.** Not proposed upstream. (embassy-stm32 0.6.0
  computes them in `f32` at every wake from STOP, 1.5 KB of soft-float routines.) 2026-12-08; the SDK has
  had a time base of its own since T72.
- **D15. `radio_climate` at opt-level "z".** The module drivers and the app cost 14 KB at "s", which left
  the r1 build 2.4 KB of flash; at "z" 28 KB (r2) and 14 KB (r1) were free. The app drives no LED strip,
  so D14's objection does not apply. Passed over: keeping "s" and slimming the sensors task (9.2 KB of it
  is one poll function). 2026-11-10.
- **D14. Flash for the LCD thermostat.** "z" for `radio_thermostat` only (cargo profile `release-z`, the
  justfile's `z_apps`), every other app at "s". The whole SDK at "z" came first and failed on the bench:
  LED strip effects up to 2.2 times slower, 1 to 3 underruns per sweep of the 18 effects (none at "s"),
  and keeping `tower-strip` at "s" does not help under fat LTO. Passed over: "z" for every app despite the
  strip; parking the screen. 2026-11-09.
- **D6. The embassy-stm32 EEPROM error-flag bug.** Check first whether upstream still has it; if so, an
  issue with the fix. Upstream had fixed it already (T24; [storage](firmware/storage.md)). 2026-11-09.
- **D3. The new node apps in the release's firmware download.** Yes. 2026-11-09.
- **D1. The LCD thermostat in 20 KB of RAM.** A page-mode LCD driver, which draws the screen band by band
  (T2). 2026-11-09.

## TOWER Playground and the host side

D29 to D34 were GD1 to GD6 in the GUI's own list until 2026-12-15 (T48).

- **D50. The charts of TOWER Playground and those of tower-bridge.** tower-bridge's could be dragged, zoomed and made
  large, Playground's could not. They learn it (T87), as they are: SVG of our own, which already draws many nodes, a
  relay's steps and what happened. Passed over: leaving them; tower-bridge's chart with the library it is drawn with
  (uPlot), a second way to draw the same. 2027-01-02.
- **D49. TOWER Playground on Windows: an installer, and a folder in a zip beside it.** Until Node-RED came it was one
  exe to copy anywhere; Node.js, Node-RED and the firmware images lie beside the program now. The installer (NSIS,
  Tauri's own) is the one file most users want: for the user alone, so without an administrator, with an entry in the
  Start menu and an uninstaller that keeps the data unless told otherwise. The zip stays for computers where nothing
  may be installed. Passed over: everything in one portable exe. It would have to write Node.js to the disk at its
  first start and run it from there, which is how malware behaves, and virus scanners stop it. 2027-01-01.
- **D47. The embedded broker.** rmqtt ([rmqtt/rmqtt](https://github.com/rmqtt/rmqtt)) in place of rumqttd, as
  a library inside the program. It lets a client that subscribes at QoS 0 have all retained messages,
  speaks MQTT 5 besides 3.1.1, and ends when it is told to, so a stopped bridge frees its ports; rumqttd
  did none of this, and had to be worked around. What a broker for a site has too
  much of, and what it does not check, is set in `crates/mqtt/src/broker/server.rs`. Passed over: staying;
  Mosquitto beside the program (another thing to install). 2027-01-01.
- **D46. Node-RED is a key component of TOWER Playground (revises D21).** The maintainer: Node-RED
  belongs in the app. Its form is the sidecar that D21 passed over, taken further: Node-RED and its
  dashboard ship with every copy of the app, the Flows page opens the editor, and it runs with the app
  once the user has turned it on there. What D21 says about the core stays: the generated dashboard, the rules and the
  history work without Node-RED, and an outside Node-RED or Home Assistant connects as before. The
  price: roughly 75 MB more per installer (about 100 MB together; the macOS installer of HARDWARIO
  Playground 1.6.0 has 114 MB), a second process to run, and a release of the app for every security
  release of Node.js or Node-RED. The work is T83. 2027-01-01.
- **D34. The console in the GUI** (GD6). Now, as a page of its own in the menu (T84): what `tower console`
  does in a terminal, in the app. Passed over: a sub-view of the Devices page; leaving it to the last
  phase, as the terminal has it. 2027-01-01.
- **D33. Dashboard cards per node or per property** (GD5). One card per node in phase 4 (pairing creates
  it; every kind works without configuration); property cards (several nodes in one chart) added by the
  user in phase 7. The stored model has both card kinds from the start. Passed over: property cards only,
  the user composing every one. 2026-12-10.
- **D32. `/mcp`** (GD4). Now, in the hub, ahead of the GUI's phases (T51). 2026-12-17.
- **D31. Where rules and the dashboard layout live** (GD3). JSON files next to `settings.json`
  (`rules.json`, `dashboard.json`; atomic saves, 0600): an editor, git and a headless runner can read
  them, and the REST API writes the same file. The database keeps measured data and the log only. Passed
  over: a `documents` table in `history.db`. 2026-12-10.
- **D30. What closing the window does** (GD2). It quits the app, on every OS: one behaviour, and no
  dependence on a tray, which stock GNOME shows only with an extension. No tray icon at all; Cmd+Q and
  Ctrl+Q quit too; a second launch focuses the window; "Open at login" stays. While the app is closed
  nothing runs; unattended automation is the headless hub of D26. Passed over: a window with a tray; tray
  first, as in TOWER Bridge. 2026-12-10.
- **D29. Languages** (GD1). English and Czech first; Slovak, German and Polish at the first public release,
  once the strings have stopped moving, as every new string costs five translations. 2026-12-10; all five are
  there since 2027-01-02, for v1.3.0.
- **D27. When the first `v*` release.** Not until the app has something to click and explore, for example
  working with devices (T41 and on). Until then no `v*` tag, the workspace version stays 1.2.0 and
  `release.yml` runs only as a dry run. 2026-12-11.
- **D26. `tower gateway --service` running the full hub (store, rules, API) headless, for a Raspberry
  Pi.** Later, once the hub is proven in the GUI; `tower gateway` with its broker on the Pi and the GUI
  attached remotely works already. It is also the path for unattended automation (D30). 2026-12-10.
- **D25. One `[profile.release]` at the workspace root.** `lto = true`, `codegen-units = 1`, `strip =
  true`, `opt-level = "s"` for every host binary: a smaller CLI too, slower release builds, CI's dev
  builds unaffected. Passed over: a named profile only the app's release build selects. 2026-12-10.
- **D24. Product name and identifier.** **TOWER Playground**: continuity with HARDWARIO Playground, a
  sibling of TOWER Bridge. Bundle identifier `com.hardwario.tower`; the data folder
  `dirs::data_local_dir()/com.hardwario.tower`, shared with the CLI; package and binary `tower-gui`,
  directory `gui/`. Passed over: TOWER Studio, TOWER Desktop. 2026-12-09.
- **D23. One release line.** One tag, `vX.Y.Z`, and one version for the CLI, the app and the firmware,
  continuing the CLI's line: the firmware zip is the matched image set for both programs. Passed over: a
  `gui-v*` line of its own, with its own firmware zip or pointing at a CLI release of the same commit.
  2026-12-09; the SDK's own version joined the line on 2027-01-01 (T82; `tools/version.py` checks).
- **D22. Names of the shared host crates.** `crates/host`, `crates/mqtt`, `crates/rules`, `crates/hub`.
  Passed over: `console` and `link` for the first two, `automation` for `rules`. `tower-service`,
  `tower-layer` and `tower-http` are taken by axum's dependency tree, so the service crate could not be
  `service`. 2026-12-09.
- **D21. Does the GUI bundle Node-RED?** Revised by D46: it does. First no: the core works on its own
  (dashboards made from the property tables, general rules, notifications, webhooks, history), and
  integrations and custom logic compose from outside (an external Node-RED or Home Assistant over the
  MQTT API, history over a local REST API), with a guide and example flows. Passed over: a Node-RED
  sidecar; Node-RED bundled, as the old Playground did. The survey and the reasons:
  [Node-RED](gui/node-red.md). 2026-12-09.

## The repository

- **D53. Where the previous TOWER generation is kept.** In one new public repository, `tower-legacy`, read-only once it
  is complete: every old repository is a folder there, so its code can be read online, and a release holds the ZIP with
  the whole histories and the released firmware, and HARDWARIO Playground 1.6.0. The modules' hardware files
  (`twr-hardware`, `twr-enclosures`) go there too. All 66 repositories go, also what has no successor yet: the new
  generation takes over, LoRaWAN follows (T92). Passed over: the storage behind the company's web; keeping the hardware
  repositories. 2027-01-02.
- **D51. What becomes of the previous TOWER generation.** Its repositories are deleted from the company's GitHub
  (T15), and its part of the documentation becomes one page with a download of everything (T88). The maintainer: nobody
  who starts with TOWER today is to be confused, and the old repositories are most of the mess on the company's GitHub.
  What it breaks is accepted: old firmware projects take the SDK as a Git submodule from there, and the old Playground
  and `bcf` install from the files of those repositories' releases. Passed over: archiving them read-only, which keeps
  the links and the builds but also every search result; the old pages kept folded away as an "earlier generation".
  2027-01-02 (in place of "archive, don't delete", 2026-10-17).
- **D11. The layout of `docs/`.** By component, mirroring the code, with an index. 2026-11-09.
- **D10. Component READMEs.** A short one per component (what it is, how to build or run it, links);
  everything else is in `docs/`. 2026-11-09.
- **D9. Nested `AGENTS.md`.** Kept, trimmed to the rules for working in that component; knowledge lives in
  `docs/`. 2026-11-09; the `CLAUDE.md` stubs beside them are gone since T79.

## Answered and done

Questions of one day, kept for their numbers.

- **D18. Push the night's work of 2026-11-10.** As it was (27 commits), with T34 and T35 on top.
  2026-11-14.
- **D8. The replay check of the 2026-10-17 batch.** Add a reboot command to the bridge (T21), then run the
  check (T9). 2026-11-09.
- **D7. The next CLI release.** `cli-v1.2.0`, before the round of new dependency versions (T26).
  2026-11-09.
- **D2. Push the overnight taf work.** Yes, with the morning's follow-ups. 2026-11-09.
