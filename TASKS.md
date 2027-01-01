# TASKS

The one list of TOWER work: numbered **decisions** waiting for the maintainer and numbered
**tasks**. It replaced `TODO.md` and `firmware/TODO.md` (2026-11-09) and took in `gui/TASKS.md`
(2026-12-15, T48).

Every working session keeps this file current, so the next one can resume from it alone
(AGENTS.md, "Tasks and sessions"):

- **Before work begins**, the task is added here, or an existing one set `in progress`, with its
  plan as a checklist. A question the work needs answered becomes a new decision.
- **During the work**, the checklist is ticked as steps finish.
- **Once resolved**, the task is marked `done` with the date and its commits and moves to *Done*;
  an answered decision gets the answer and its date and moves to *Decided*.
- Numbers are never reused or renumbered: `D5` and `T7` mean the same item forever.
- Every section lists its items by number, highest first; each item carries its own dates.

Task status: `open`, `in progress`, `waiting (Dn)` (blocked on a decision), `done`.

## In progress

### T72. The SDK's own time base and sleep, in place of embassy's

Status: in progress (2026-12-31). Found by T71: on batteries, a wake by a pin (the button, a motion, the
radio) was lost or ran at an eighth of the speed, both in embassy-stm32's low-power support for the
STM32L0 (0.6.0). A first fix around it cost flash that `radio_thermostat` no longer had, and embassy's
time through a STOP costs 4 KB of date arithmetic and floating point in every app.

- [x] `firmware/src/timebase.rs`: the `embassy-time` driver on the LSE crystal, TIM22 awake and the RTC in
      a STOP; `src/executor.rs`: the main loop with the STOP; `src/power.rs`: what holds STOP off.
      embassy-stm32 without `low-power` and `time-driver-any`, so without chrono: 12 KB of flash back in
      every radio app (`radio_thermostat` 12.2 KB free, `radio_control` 17.6 KB)
- [x] `examples/stop_wake.rs` checks the sleep with the cable in; the feature `bench-unplug` puts any app to
      sleep on a cabled board (`system unplug <s>`)
- [x] Found on the board: the RTC's wake-up timer goes on through a reset, and a board reset in a STOP hung
      at its next sleep, until its power was cut. Switched off at every boot
- [x] Two independent reviews of the new code, their findings fixed
- [x] Stress: key renewals and sets, the node asleep between frames, 181 random resets, an attacker: 178
      rounds, two of them jammed by the attacker, the rest right (docs/firmware/results/2026-12-31.md)
- [x] What a node is awake for, measured: the settings in RAM, a faster CRC-32, the thermometer and the look
      for the cable. A round of `radio_climate` takes 17 ms awake, not 90
- [x] The r1 board: `radio_motion` runs, its USB console answers, and the maintainer walking past it is a motion
      event at the host (2027-01-01)
- [ ] Its sleep on batteries (no Battery Module on the bench)
- [x] US 915 on the new time base, a node asleep in STOP (`bench-unplug`): 21 uplinks in a row, none lost,
      its clock 1 ms off after 81 s (docs/firmware/results/2027-01-01.md)
- [x] And with a listening node (the HIL group `listening`): 24 sets in a row, the slowest 0.91 s
- [ ] The STOP current with the PPK2, together with T11

### T71. Reviews, a stress of the key renewal, polish (the evening of 2026-12-31)

Status: in progress (2026-12-31, until 23:00). TOWER Playground and the hub are left to their
maintainer (T41 to T47); two findings in the hub are T73.

- [x] Fresh reviews, read-only, each finding checked before it is fixed: the MQTT bridge
      (`crates/mqtt`); the host side (`crates/host`, `crates/flasher`, `cli/`); the firmware's storage,
      console, power and drivers (`firmware/src`, `crates/kv`); the node runtime and the gateway
      app (`firmware/src/taf`, `firmware/apps`, `crates/gateway`, `crates/taf`). A second round over the
      fixes
- [x] Stress on the boards: key renewals in a loop while either end is reset at random moments, sets
      and reports going on meanwhile; the two must understand each other after every one, without
      pairing again (94 rounds awake; asleep: T72)
- [x] The docs against the code: commands, numbers, links
- [x] What the reviews and the stress find: fixed, with a test. The bridge also has one that plays random
      faults (`crates/mqtt/src/engine/tests/chaos.rs`); the bench two more, `stop_wake` and `edge_i2c_stuck`
- [x] The full HIL run on the last firmware (docs/firmware/results/2027-01-01.md): all 24 tests passed, one of
      them, `listening`, after a correction of the test (it did not expect a command to arrive before the
      node's first uplink). The first run had passed 22; the other two found:
- [x] The gateway's stack was at its limit (8.4 KB at the peak, the test allows 8 KB): the main loop's frame
      held what the start and the management requests need for a moment. They have frames of their own now
      (`firmware/src/outlined.rs`), and the radio state is made in place: 5.8 KB at the peak
- [x] A setting of one app was read by another as its own: `radio_motion`'s `sensitivity` and
      `radio_control`'s `relay-boot` had one storage key, so a board flashed with the other app could switch
      its relay on at the boot. Each app's settings have their own keys now (`props::setting_key`)
- [x] The boards back to `radio_gateway`, `radio_climate` (paired, its settings as before) and, on the r1,
      `radio_motion`, all with the last firmware
- [x] Two more reviews by a fresh pair of eyes, each finding checked, then fixed: the LCD, HMI and strip code
      (a screen that stayed old after a failed transfer, the second button held for long, a turn read half
      way, an event lost with the queue full, a menu past 255 entries); the radio driver and the hop schedule
      (the first anchor of the schedule, a bulk transfer while hopping or past a damaged frame, the state
      after hopping is switched off, three examples over the 1 % duty cycle). Before them, by their author: a
      kind with more than 32 settings, a compile error now
- [ ] On the bench, for those: the LCD Module (both buttons held, auto-rotation, a turn with its animation)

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
- [ ] On hardware: a Radio Dongle with `radio_gateway`, a Core Module with `radio_control` (a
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

Status: in progress (2026-12-14), the Devices page first (flash and pair by cable from the app,
asked for after a board without TOWER firmware could not be paired); like the MQTT page it rests
on the device protocol and the flasher, not on the menu, so the official plan is unlikely to
change it. The images of a development build come from the checkout (`just gui firmware`).

- [ ] `tower-flasher` in the app (UART and DFU), `target.rs` moved to `tower-host`
  - [x] The hub's `devices` module: the TOWER boards on USB (the gateway's port marked), `Describe`
        of a free port, reset, flash with progress (UART), cable pairing through the service's RPC
        (describe, `node_add`, `Provision`, the rollback); ports claimed so the supervisor keeps off
        them, and a nudge that retries a refused dongle after a flash; tests
  - [ ] DFU (the Core Module r1) and the DFU device list; `target.rs` into `tower-host`
- [ ] The Devices page: the USB list with `Describe` when free, `FlashWizard` (the bundled
      matched set or a file, confirm, progress, done or error with hints), Reset, Pair by cable
  - [x] Commands `list_devices`, `describe_device`, `reset_device`, `list_firmware`,
        `flash_firmware` (the `flash-progress` event), `pair_by_cable`
  - [x] The page: cards per board, the wizard (the set filtered to the board, "Show all"),
        progress, done ("Next: pair it") or the error with hints; pair by cable with a name;
        `en` + `cs`
  - [x] Unit tests, preview mocks, smoke cases
  - [x] A node's pairing from both records, the board's (`Describe`) and the gateway's registry:
        paired here, orphan (the gateway removed it), lost key (the board was wiped), elsewhere,
        or only the board's side while no gateway is online; the two broken ones in amber
  - [x] Tried with a board (2026-12-15, by the maintainer: `radio_gateway` flashed onto the
        Radio Dongle from the page, two boards paired, the pairing line now tells the states
        apart); Reset not reported yet
  - [ ] Later: Browse for a `.bin` (needs a file dialog plugin)
- [ ] The matched images bundled at build time (the `firmware` CI job's artifacts as Tauri
      resources; a dev build downloads the release's `tower-firmware-v<version>.zip`)
  - [x] Development builds: `just gui firmware` builds the release's set into
        `gui/src-tauri/firmware/` (not committed), which a debug build reads
- [ ] The gateway pause while its dongle is flashed (the started engine cannot stop: its serial
      thread has to let the port go); the `wrong_firmware` / `schema_mismatch` banner actions
- [ ] The first-run card's "flash `radio_gateway`" step wired to the wizard

**Done when.** A fresh Core Module becomes a `radio_climate` node from the app alone and is
paired by cable; a dongle on another schema is reflashed from the banner. Deferred: the console.

### T42. Phase 2: control and see (GT3)

Status: in progress (2026-12-14), the MQTT ring and page first: they rest on the MQTT API,
not on the GUI's plan, so they are unlikely to change while the official plan is pending; the
rest of the phase after T41.

- [ ] The node detail (State with `TopicInfo`, Controls with pending, Settings, live Events, the
      Remote shell, Danger)
- [ ] The property tables in the snapshot (`kinds`), `props.ts` (`widgetFor`, `health`,
      `groupByAccess`, `labelOf`), `PropertyWidget` and its five widgets, `pending.svelte.ts`
- [ ] `set_property` validation in the back end (range, settable, kind known, gateway down)
- [ ] The shell surface (`send_shell`, `drop_queued`, `list_queue`, `shell-response`,
      `shell-pending`)
- [x] The MQTT message ring in the hub (sequence numbers, both directions, secrets redacted;
      moved here from T40, 2026-12-14; done 2026-12-14)
  - [x] The ring (`mqtt_log_size`), `#` on the embedded broker, `Observer::mqtt_message`
  - [x] Publishing through the hub (the bridge's retain refusals), clear; tests on the
        simulated dongle
- [ ] The MQTT page (the ring, filters, pins, the publish form, `mqtt_watch` on an external
      broker, export)
  - [x] The commands and the batched `mqtt-messages` event
  - [x] The page: head, toolbar (filter with wildcards, node, direction, retained,
        auto-scroll), pinned topics, the list, the publish form; `en` + `cs`
  - [x] Unit tests (topic filter, ring), preview mocks, smoke cases
  - [x] Tried with the dongle (2026-12-14: sets published from the page reached a node and its
        `state` confirmations came back; the hidden-row bug it found is fixed)
  - [ ] Later: export (needs a save dialog plugin), `mqtt_watch` (needs remote mode)
- [ ] Preview and smoke cases for every state of the phase

**Done when.** A relay is switched from the detail with the pending state clearing on the node's
report; a remote shell line runs; the MQTT page shows the `set` the GUI sent. Deferred: charts,
history, rules.

### T41. Phase 1: the shell and the Nodes page (GT2)

Status: in progress (2026-12-14). Order: the Tauri side on the hub service and the Nodes page
first, so the maintainer can try it with a Radio Dongle; then simulated mode, Settings, the
banners and the rest of the shell.

- [x] Milestone 1 built (2026-12-14): the Tauri side (the service in the app, `AppObserver`,
      the phase's commands, `logging.rs`, single instance, `--simulate`), the copied shell and
      style with the sidebar and every nav entry, the Nodes page (pairing, table, rename,
      remove, gateway card, banners), `en` + `cs` (a node is "uzel" in Czech); the preview's
      mocks and 16 smoke cases (Chrome and WebKit), unit tests of `status.ts` and `format.ts`;
      `tower-hub`: `NodeState.heard_ts`, `Service::shutdown(&self)`
- [x] Milestone 1 tried (2026-12-14), by the maintainer with a Radio Dongle (`radio_gateway`),
      a `radio_button` and a `radio_climate` board, all flashed from the checkout: **pairing
      over the air works** (the Climate Module board paired twice from the app, the SAS logged
      by the dongle; a window that ran out without the gesture logged as such), removing and
      cable pairing (`tower nodes add --port`, the app running) work, "Last heard" follows a
      tilt of either board
- [x] From that test: rumqttd off in the app's default log filter (as in the CLI: it logged the
      broker's start-up probe and the service's link at exit as errors); the log file without
      ANSI codes (`PlainFields`); the dongle's log lines in the log file, and a pairing window
      that closed without a join
- [ ] `docs/gui/design.md` follows what the phase built: the IPC carries the hub's serde
      shapes (`GatewayState` / `LinkState` / `BrokerState` tagged by `state`) and Unix seconds,
      not the design's milliseconds; health from `heard_ts` and the node's `heartbeat`

- [ ] The copied shell and style (`app.css`, fonts, logos, `App.svelte`, the sidebar, the status
      block, badges, About); i18n `en` + `cs`; `src/preview.ts` mocking the phase's commands;
      `scripts/ui-smoke.ts` with the phase's cases (T38 left a placeholder page, a preview
      that mocks only the version, one smoke case and `src/repo.test.ts`)
- [ ] The app's own icon (`gui/src-tauri/icons`: T38 copied tower-bridge's as a placeholder)
- [x] The `gui` CI job green (T38): green since 2026-12-15 on Ubuntu 22.04 and 24.04, macOS
      and Windows
- [ ] The Tauri shell: the window (`main`, 1060 x 820, min 780 x 560), `logging.rs`, single
      instance, update notices, `AppObserver` turning Observer calls into events, the commands
      of the phase
- [ ] The Nodes page: the pairing panel (OTA window, SAS, cancel, errors with hints), the table
      (rename, remove with inline confirm), the gateway card
- [ ] The banners (every row but the API one) and the first-run card
- [ ] Settings General / Gateway / About
- [ ] Simulated mode (`--simulate`, "Try the demo")
- [ ] `gui/AGENTS.md`, `gui/README.md`

**Done when.** A user with a dongle pairs a node, names it and sees it in the table; the same
flow runs in simulated mode in CI; every nav entry exists ("Coming in a later version" on the
unbuilt pages).

### T36. Graphical interface

Status: in progress (2026-12-08). The GUI's phases are T40 to T47 and its decisions D29 to
D34 (until 2026-12-15 GT1 to GT8 and GD1 to GD6 in `gui/TASKS.md`, T48); the monorepo-wide
parts (the crate split, the workspace, CI and the release line) are T37 and T38.
Since 2026-12-15 the GUI's work comes as tasks from Hynek.

- [x] Survey of the current tools and the neighbouring projects (tower-bridge, HARDWARIO
      Playground) (2026-12-08)
- [x] What the previous generation's Node-RED flows did and what the GUI needs instead:
      `docs/gui/node-red.md` (2026-12-09)
- [x] D21: no bundled Node-RED; a core that works on its own, composable and hackable from
      outside (2026-12-09). The first half is revised by D46: Node-RED is part of the app (T83)
- [x] The design: `docs/architecture.md` (the crates, the service, the rules engine, the
      store, the REST API, build and release; removed 2026-12-15, T48) and `docs/gui/design.md`
      (the pages, the dashboard generation, the IPC contract, the phases); D22 to D24 answered
      (2026-12-09)
- [ ] T37 (done 2026-12-10), T38 (its build side), then T40 to T47: T40 done 2026-12-14 (the
      service, `crates/hub`), T41 to T43 in progress

## Decisions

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
- **D34. The Console in the GUI (GD6).** Options: (a) phase 7 (the CLI's `tower console`
  covers it; the GUI's value for beginners is flashing and pairing); (b) phase 3 with the
  Devices page. Recommendation: (a).
- **D28. What keeps the dependencies current now that Dependabot is gone (T26).** The maintainer
  removed `.github/dependabot.yml` (ea3eab6, 2026-12-12): the organization turns Dependabot off,
  "dependency updates move to Renovate or a similar tool". What it did: weekly minor and patch
  PRs for the three Cargo lockfiles, `gui/`'s npm and the pinned Actions, with a 7-day cooldown,
  the TypeScript majors held for svelte-check; `rust-toolchain.toml` PRs that needed the
  workflow lines added by hand. Options: (a) Renovate (the GitHub app; `renovate.json` with the
  cargo, npm and github-actions managers, `minimumReleaseAge: "7 days"` for the cooldown, digest
  pins with the version comment for the Actions, a regex manager that moves `rust-toolchain.toml`
  and every workflow's `RUST_TOOLCHAIN` in one PR, groups as before, postcard and the TypeScript
  majors held); (b) by hand: a T26 round every month or before a release (`cargo update` honouring
  the cooldown, `npm outdated`, the Actions), with `cargo audit` and `npm audit` in CI catching
  advisories in between; (c) the organization's tool, whatever it picks. Recommendation: (a), the
  setup the organization is moving to, configured to keep what Dependabot did plus the toolchain
  in one PR (which Dependabot could not); (b) until it is in place. Also to settle: whether
  Dependabot's *security* updates and alerts (a repository setting, not the deleted file;
  `docs/security-model.md` §4.7 says they are on) stay on; the API does not show it to a
  non-admin token.

## Tasks

### T83. Node-RED in TOWER Playground

Status: open (D46). After T43; it waits neither for the dashboard and the history (T44) nor for the rules (T45).

**Why.** Node-RED is a key component of Playground (D46): the lessons build on it, and a beginner gets a visual
editor without installing anything. The survey is [docs/gui/node-red.md](docs/gui/node-red.md).

- [ ] **The runtime.** Node.js (the LTS line Node-RED supports; 5.0.12 wants 22.9 or newer) as a sidecar of the
      bundle (`externalBin`, one binary per target triple), Node-RED and Dashboard 2.0
      (`@flowfuse/node-red-dashboard`) as resources, with exact versions and a lockfile of their own. It works
      offline: nothing is downloaded at the first start (classrooms)
- [ ] **The process, run by the hub.** It starts when the Functions page is first opened, and with the app from then
      on, because flows have to run without the page; a switch in Settings turns it off. It ends with the app, also
      after a crash. A free port is found when 1880 is taken; a log and the last error are shown on the page
- [ ] **The Functions page**: the editor inside the app and in the browser, the link to the dashboard, the state,
      Restart. The CSP gets a `frame-src` for this one address
- [ ] **Closed to everybody else.** `uiHost` is `127.0.0.1` (Node-RED's own default is every interface), and
      the editor and its admin API take only a token the app makes (`adminAuth` with `tokens`; the page opens with
      `?access_token=`), on loopback too: a flow can run any program (the `exec` node). The dashboard and the
      `http in` nodes get a decision of their own (`httpNodeAuth`). A test asks for the flows without the token and
      with a foreign `Origin` and is refused. `docs/security-model.md` gets the boundary and the residual risk
- [ ] **Wired from the start.** The broker node is set to the app's broker (address, and the login when it has
      one); the starter flow shows events in the debug pane; example flows under `gui/examples/node-red/` (a
      thermometer chart, a relay switch, a webhook), written once the names of the MQTT topics have settled
- [ ] **The user's work is safe.** Flows and added palettes live in the data folder, survive an update of the app,
      and are exported and imported as a file
- [ ] **Old flows.** A guide from the topics of HARDWARIO Playground (`node/climate-monitor:0/...`) to the new ones;
      flows from the old `node-red-dashboard` need their widgets set up again in Dashboard 2.0
- [ ] **Build and upkeep.** The sidecar and its native module signed and notarised on macOS and signed on Windows;
      `npm audit` and the notices cover the new tree; the size of every installer measured. A security release of
      Node.js or Node-RED means a release of the app
- [ ] `docs/gui/design.md`, `docs/gui/node-red.md`, the manual

**Done when.** On a clean computer without Node.js and without the internet, a user installs the app, pairs a node,
opens Functions, and a flow switches a relay when a button is clicked; the flow still runs after a restart of the app;
without its token, neither another program on the computer nor a web page in the browser can read or change it.

### T73. Three findings in the hub, for TOWER Playground's maintainer

Status: open. Found by the reviews of T71 (2026-12-31), left alone there: the hub is worked on in T41 to T47.

- [ ] **A network of more than about six nodes is read in part.** The hub subscribes to `<prefix>#` with
      QoS 1 (`crates/hub/src/link.rs`, `subscribe`), and the embedded broker hands out 100 retained
      messages at most to a connection at QoS 1 (`MAX_INFLIGHT` of rumqttd 0.20, not a setting; seen: 100
      of 400). The rest
      never comes: nodes or values missing after a start, until each one reports again. `tower` had the
      same mistake; QoS 0 has a limit of 1000 and loses nothing more over one TCP connection
      (docs/cli/mqtt-api.md, "Subscribe to a whole tree with QoS 0"; the test
      `embedded_broker_hands_out_every_retained_topic` in `crates/mqtt/src/mqtt.rs`)
- [ ] **A failed cable pairing removes a node that was registered before.** `node_add` answers
      `{"replaced": true}` for such a node since T71, and `tower_mqtt::pair::undo` decides by it whether to
      take the registration back and what to tell the user; `crates/hub/src/service.rs` removes the node
      always
- [ ] **The assistant is told an old waiting time.** A listening node on US 915 finds the hop schedule within
      24 s, no longer 24 to 48 s (T74): `crates/hub/src/mcp/tools/mod.rs` (two places), `tools/views.rs`,
      docs/mcp.md (two places)

### T47. Phase 7: finish (GT8)

Status: open (after T46; D34)

- [ ] The Manual (`docs/gui/manual/<lang>.md`, `manual-screenshots.mjs`)
- [ ] `sk`, `de`, `pl` (D29)
- [ ] The Console sub-view on Devices (D34); the radio RSSI sparkline on the gateway card
- [ ] Dashboard customisation (hidden props, property cards, titles; D33)
- [ ] Open at login (the window opens at login; closing it quits, D30)
- [ ] The About page's notices (`THIRD-PARTY-NOTICES.md`, written by `tools/notices.py` since
      T38); the fonts and icons the shell brings added to its list
- [ ] The release dry run (`release.yml` by `workflow_dispatch` on `main`); the signing
      environment and its secrets (the maintainer's step, listed in `release.yml`'s header)

**Done when.** A signed `.dmg`, an AppImage and a portable `.exe` come out of one dry run; the
manual opens in every shipped language. Deferred: a phone dashboard, Rust-written rules in the
app.

### T46. Phase 6: connect (GT7)

Status: open (after T45)

- [ ] The REST API (`crates/hub/src/api/`, beside the MCP endpoint on the server and access
      policy T51 brought: the `ROUTES` table, OpenAPI, `/metrics`; the server tests and the
      contract test over `docs/rest-api.md`)
- [ ] HTTPS for the API server, and with it the switch to listen on the network (`allow_lan`,
      removed in T51 while the server spoke plain HTTP; residual risk 13)
- [ ] `docs/rest-api.md` and its row in `docs/README.md`; the API's additions to
      `docs/security-model.md`
- [ ] The Connect page (broker, REST API with the token, the Home Assistant generator, how an
      outside Node-RED connects; the one in the app is T83)
- [ ] Settings Broker (embedded on the network with login and TLS; external), API, History
      retention, the explorer size; "Reveal key" in the detail

**Done when.** `curl` with the token reads a node's history over the LAN; a Node-RED outside
the app shows events; `tower nodes list` works against the app's
broker. Deferred: MQTT discovery.

### T45. Phase 5: rules (GT6)

Status: open (after T44)

- [ ] `tower-rules`: the data, the engine, the semantics, their scripted and invariant tests;
      the fuzz target and its row in `docs/fuzzing.md`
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

### T44. Phase 4: the dashboard and the history (GT5)

Status: open (after T43)

- [ ] The history store (`crates/hub/src/store/`: schema, writes in batches, hourly, retention,
      history ladder and gap rule, events, export CSV / XLSX; their tests)
- [ ] `get_history`, `get_events`, `get_event_counts`, `get_data_range`, `export_csv`,
      `export_xlsx`, `export-progress`
- [ ] The Dashboard: `NodeCard` (header, body by content, sparkline, chart, maximize, drag),
      `dashboard.json` with `dashboard-layout.svelte.ts`, the span control
- [ ] The History page: the series picker, `PropertyChart`, the table, Events, export
- [ ] The sidebar node lines with health; "N today" in `EventSummary`; "Load older" in the detail

**Done when.** After a night of running, the dashboard shows every node's card with a chart and
the History page exports a CSV of it. Deferred: property cards, pages, hidden props, °F.

### T38. `gui/` in the workspace, CI and the one release line

Status: in progress (2026-12-10); the build side is done (2026-12-11), what is left waits for the
first release, which waits for an app worth exploring (D27)

**Why.** The app's crate joins the host workspace, its front end needs Node in CI, and the GUI
and the CLI release together under one tag (D23). The design was `docs/architecture.md`,
"Build and release" (removed 2026-12-15, T48); what it built is in the workflows and the
justfile.

- [x] Root `Cargo.toml`: `[workspace.package] version` (1.2.0 until the first `v*` release
      bumps it to 1.3.0) inherited by `tower-cli` (and `tower-gui` when it exists); the release
      gate and AGENTS.md read it from there; the third-party crates two members share (anyhow,
      serde_json, tracing, tracing-subscriber, chrono, rumqttc, uuid, getrandom) and
      `tower-rules` as workspace dependencies (rusqlite, crossbeam-channel, parking_lot,
      tempfile and `tower-hub` come with the hub, T40); `[profile.release]` (D25), its effect
      on the CLI measured; `unsafe_code = "deny"` on host, mqtt, rules. (`gui/src-tauri` joins
      `members` with the crate, item 4.) The `tower` binary went from 8.9 to 4.0 MB (macOS
      arm64; a clean release build 50 s instead of 34 s) and ran on the bench; `Cargo.lock`
      unchanged; `just check` green (2026-12-10)
- [x] justfile: `gui-install`, `gui-check`, `gui-dev`, `gui-build`, `notices` (with the
      notices); `check-host`, `test` and `doc` exclude `tower-gui`; `check` runs
      `gui-check`; `audit` runs `npm audit`; `.gitignore`; CI's `host` job excludes `tower-gui`
      and `host-os` tests the host libraries (2026-12-11)
- [x] CI: the `gui` job (setup-node pinned by SHA, the WebKit packages on ubuntu-22.04, npm
      check / test / test:ui in Chrome and WebKit / notices on Linux, the bundle, clippy and test
      of `tower-gui` on all three), `audit` adds `npm audit`; Dependabot `npm` (gone with
      Dependabot, ea3eab6). The WebKit smoke
      run passes locally too (2026-12-11; CI sees it at the next push)
- [x] The npm project (`gui/package.json` with tower-bridge's versions, the Vite and Svelte
      configs, `preview.html`, `src/repo.test.ts`, a first `scripts/ui-smoke.ts`) and
      `gui/src-tauri` (`Cargo.toml`, `tauri.conf.json`, `capabilities/default.json`, icons;
      no `Info.plist`: D30 needs no `LSUIElement`), joined to `members`; a placeholder page
      that shows the version through the IPC. Tauri adds 248 crates to `Cargo.lock`, none of
      the existing ones moved (2026-12-11)
- [x] `release.yml` replacing `release-cli.yml`: verify, checks, build-cli, build-gui, firmware,
      sign, sign-macos, publish; the asset names; the macOS CLI one universal binary; the docs
      that named `cli-v*` (AGENTS.md "Tags and releases", README, `docs/cli/cli.md`, SECURITY.md,
      the security model). A local `tauri build --bundles app` gave the bundle the workflow
      expects (2026-12-11)
- [ ] The release dry run on `main` (`gh workflow run release.yml --ref main`) after the push;
      it publishes nothing, but its value is highest right before the first tag (D27)
- [x] `tools/notices.py` and `THIRD-PARTY-NOTICES.md`: tower-gui and tower-cli on the
      six release targets (550 crates) plus the bundle's npm packages; the vendored OpenSSL
      (a build dependency whose code is linked) is listed; the Boost license is recognised as
      one license (`clipboard-win` and `error-code`, rustyline's on Windows, need its text);
      `--check` in `just check` (2026-12-11). First written in JavaScript in `gui/scripts/`
      (tower-bridge's layout, where the npm project is the repository root); moved to the root
      in Python, with the same output, by the maintainer's rule: Python for tooling, TypeScript
      with strict types for the app (`ui-smoke.ts`, `svelte.config.ts`, all type-checked), no
      third language (AGENTS.md, "Languages besides Rust") (2026-12-11)
- [x] AGENTS.md (Commands, CI, "Tags and releases", the diagram), README.md, the `/bootstrap`
      Node check (and `/build`'s `gui` part), `docs/README.md` (2026-12-11)
- [ ] The maintainer: the `signing` environment with its secrets and variables (listed in the
      design), before the first `v*` tag (D27)

### T32. Flash headroom of `radio_control`

Status: waiting (a Radio Dongle for the HIL groups and an MQTT soak, the end of phase C): phases A to
C done 2026-12-08, phase D (below), which makes the room for T67, 2026-12-31. With it the two ideas at
the end of phase C are not needed. The RAM goes on in T68

**2026-12-31, phase D: inline less.** LLVM copies a function into its
callers up to a threshold: 50 at "s", 5 at "z". `-C llvm-args=-inline-threshold=13` in
`firmware/.cargo/config.toml` instead, for both profiles, and `#[inline(always)]` on the six small
helpers the strip's effects call for every pixel (`quarter_sine`, `half_sine`, `Rng::next_u32`,
`Rng::below`, `Palette::color`, `Gamma::light`), which are in place today. Flash free, before and after:

| App | r2 | r1 |
|---|---|---|
| `radio_control` | 3296 -> 12232 | (a stub) |
| `radio_thermostat` ("z") | 4256 -> 7024 | 17984 -> 20652 |
| `radio_motion` | 24492 -> 32316 | 11872 -> 19624 |
| `radio_button` | 29864 -> 37072 | 17268 -> 24604 |
| `radio_climate` ("z") | 27212 -> 29772 | 13388 -> 15816 |
| `radio_gateway` | 51448 -> 55908 | 38700 -> 43240 |

RAM: at most 16 B more. The strip (what ruled "z" out, D14), as instructions per frame on an emulated
Cortex-M0 (QEMU, `-icount`): 14 of the 17 effects within 4 % of today's, `wipe` 5 %, `rainbow` 7 %,
`running` 20 % more (about 0.2 ms of a 12 ms frame), the output of the frame 1 % less; without the
marks the output takes 21 % more, and at "z" the same count gives `twinkle` 2.2 times, `plasma` 2.8
times, which is what the bench had shown. The refill interrupt's working path is the same; X25519 is
the same. Other thresholds: 5 to 10 and 15 to 25 leave less or as much. Also measured: identical code
folding in the linker (`--icf=all`), 0.4 KB more in `radio_control` and 1 KB in the thermostat, kept
back; `opt-level = "z"` for the dependencies alone, 4 KB worse; no jump tables, 0.7 KB worse;
the `log` crate's compile-time level, nothing. Known and left: 1.8 KB of the chip library's texts for
clocks that are off, 1.4 KB of soft-float (D20).

- [x] The setting and the marks; `just check` green
- [x] On an r2 board, today's `radio_control` and the new one after each other: `strip status` of all
      18 effects the same to 0.1 ms, 0 underruns in both; then pairing over the air (4.6 s in both),
      three sets at once during `fire`, `twinkle` and `plasma`, remote `strip status` and `help`: no
      underrun, no crash. The stack's peak 6712 B (6888 B before), both from the pairing
- [x] `crypto_x25519_kat`: all checks PASS, 1178 ms a scalar multiplication (1175 ms before)

**2026-12-31:** 5180 B free and 144 B above the RAM floor after T58 (Rust 1.101, the packages),
T59 (the pairing without the commitment round and the code) and T61's retry spread, past the 4 KB
the task asked for; 3344 B after the rest of the night (`help` on every board, the review's fixes, the
key trial). postcard 1.2.0 would take about 1.75 KB of it.

**2026-12-07:** 1032 B left on `main` after T35, 1116 B with T26's 2026-12-07 round (heapless
0.9.4 gave 80 B back). postcard 1.2.0 would cost about 1.75 KB; held at 1.1.3 (phase B below,
T26, "Not taken"). Measure in this checkout, not in a worktree
elsewhere: the panic locations carry the source paths, so a longer checkout path costs flash
(about 600 B more in a scratch worktree under `/private/tmp/...`).

**2026-12-08, measured** (`radio_control`, r2, this checkout): 1116 B of flash free, 32 B above
the RAM floor. The image holds 66 source paths (panic locations), 4226 B: 31 start with the
66-character `~/.cargo/registry/src/index.crates.io-<hash>/`, 8 with the checkout's absolute
path. Built with `--remap-path-prefix` of those two to nothing: 2184 B smaller, about 3.3 KB
free. The panic handler cuts every location to its tail anyway (`console::short_path`), so the
record loses nothing. Cargo's `trim-paths`, the tidy way to say this, is unstable on 1.100.1.
Soft-float is 1448 B, `memmove` + `memcpy` 1824 B, and `u64_div_rem` 892 B (caller unknown).
RAM: the main task's future 2712 B, the strip task's 1448 B, the shell's 1072 B.

**The plan (2026-12-08).** Cheapest and safest first; each phase stands on its own.

*A. Shorter paths in the image (no code change, no timing change).*
- [x] How to pass the flags: `CARGO_TARGET_THUMBV6M_NONE_EABI_RUSTFLAGS` is appended to
      `.cargo/config.toml`'s rustflags (cargo merges the lists; `cargo build -v` shows the sha2
      cfg and the remap on every MCU rustc call), so one exported variable covers every recipe
- [x] The justfile exports it (`_registry`: `${CARGO_HOME:-~/.cargo}/registry/src/
      index.crates.io-1949cf8c6b5b557f/`, the same directory name on macOS and CI's Linux;
      `_root`: the repository root; both to nothing; a path with a space is left alone, cargo
      splits the variable at spaces). The justfile stays one-program-per-line (Windows)
- [x] `tools/check_ram_budget.py` fails a bin whose flash holds an absolute registry or checkout
      path (checked on the images of before: every one fails), so a renamed index directory or a
      bare cargo build cannot pass silently
- [x] `release-cli.yml`'s firmware bundle exports the same flags (checked equal to the
      justfile's) and runs the budget check on its images
- [x] Every app's flash before and after, both boards: 2144 to 3112 B more free in each, RAM
      unchanged. r2: `radio_control` 1116 -> 3436 B, `radio_thermostat` 2000 -> 5024 B (both out
      of the 2 KB warning), `radio_climate` 25412 -> 28220 B; r1: 2208 to 3112 B each
- [x] Written down: firmware/AGENTS.md (measure through `just`), docs/firmware/sdk.md ("Build /
      flash / logs"), docs/firmware/taf.md (the free flash, the lesson)
- [x] `just check` green (1089 tests)
- [x] Bench 2026-12-08, the two r2 boards (the strip box on `usbserial-14110`, the other as the
      gateway): `console_panic` as test plan C2 (`panic: deliberate panic-path test @
      examples/console_panic.rs:23`, and the same from the breadcrumb after the reset);
      `radio_gateway` + `radio_control`, OTA pairing twice (SAS equal on both ends: the X25519 of
      curve25519-dalek 5.1.0), sets of `strip`, `effect`, `brightness`, `speed` over MQTT taken
      and reported on `state/...`, bursts of three in under a second, the strip 0 underruns.
      Seen once, not reproduced: right after the first pairing, the node's first report got no
      ACK (the gateway had it). Corrected the same day: "the first three sets were not applied"
      was the test's own error (its waits were `timeout N true`, which returns at once, so the
      strip was read before the sets arrived; the gateway had them all delivered)

*B. postcard 1.2.0 (T26) in the room A gives: tried, not taken (the maintainer, 2026-12-08).*
- [x] Bumped postcard 1.2.0, postcard-schema 0.2.6 and postcard-derive 0.2.3 in the three
      workspaces (nothing else moved; all three of 2026-11-21, past the cooldown). The schema
      tags did not move (console 0x2c25, radio 0x0e89); `just check` passed
- [x] Sizes: every app 556 to 1872 B larger (r2 `radio_control` 3436 -> 1712 B free, under the
      warning again; `radio_gateway` -1872 B; the z apps about -600 B). For nothing we use: the
      varint fast path is speed, the stricter `char` decoding meets no `char` in the protocol,
      the heapless 0.9 helpers are unused, and 1.1.3 has no advisory. Reverted; T26 lists why

*C. Towards the 4 KB and the 100 B of RAM (each needs the strip or the module on the bench).*
- [x] The phase's first commit: this file's record of A's bench and of B (0e0a3bb), then the
      phase's own changes
- [x] The strip's timing on `radio_control`, the baseline for every change below (2026-12-08,
      r2, the 144-pixel RGBW strip; `strip status` 3 s into each effect; frame / effect ms):
      rainbow 12.3 / 0.7, palette 12.3 / 1.3, fire 13.8 / 1.3, twinkle 19.1 / 3.1, candle
      13.4 / 2.5, plasma 13.1 / 2.1, scanner 12.6 / 1.6, balls 11.5 / 0.5, meteor 11.4 / 0.4,
      sparkle 11.6 / 0.6, running 11.9 / 0.9, chase 11.1 / 0.2, wipe 11.3 / 0.3, curtain
      11.2 / 0.2, breathe, solid, sunrise 11.1 / 0.1, clock 11.5 / 0.5; 0 underruns in all
- [x] The soft-float is not the strip's: tower-strip is fixed-point already (`f32` / `f64`
      only in its tests and in the `const fn` that builds the sine table at compile time). The
      only callers in the image are embassy-stm32 0.6.0's `RtcTimeProvider::now` (the RTC's
      sub-seconds as `((prediv - ss) as f32 / (prediv + 1.0) * 1e6).min(999_999.0)`) and the
      `fminimum_numf` that `.min` brings: 1.5 KB. The low-power time driver calls it at every
      wake from STOP (`Rtc::stop_wakeup_alarm`, through chrono's `NaiveDateTime`: also why the
      unmaintained chrono, RUSTSEC-2026-0543, is in the firmware lockfile). Only a change in
      embassy-stm32 removes it; not proposed upstream (D20, the maintainer, 2026-12-08)
- [x] `u64_div_rem` (892 B) has about 60 callers, our own (the FHSS tick, the strip task, taf's
      clock, `radio_send`): no single change removes it. Dropped
- [x] Dropped (the maintainer, 2026-12-08): our own `memcpy` / `memmove`. Non-standard code
      under everything that copies, for 1.5 KB; not worth the risk
- [x] RAM, measured with nightly's `-Zprint-type-sizes` (in a scratch target dir; its sizes
      equal 1.99.1's, the main pool 2712 B in both): `run`'s future is the node (856 B) plus its
      largest path, `sleep_loop` -> `serve_downlinks` -> `downlink_window` -> `on_downlink` ->
      `remote_shell` -> `stream_line`, a remote shell command arriving by radio. Over it,
      `downlink_window` and `listen` kept the received frame (`rx`, 92 B) whose payload they had
      already copied out: in scope until after the await. A `drop(rx)` changes nothing (a future
      keeps a local's bytes until its scope ends); a scope that ends before the await does.
      Every taf app 96 B less RAM on both boards (`radio_control` on the r2: 32 -> 128 B above
      the floor), 16 to 296 B more flash (`radio_control` 3436 -> 3300 B free)
- [x] Bench for the RAM change, 2026-12-08 (strip box on `usbserial-14110`, the gateway as
      in A): `radio_control` (listening) took a burst of three sets in under 0.5 s and answered
      remote shell commands over the radio (`strip status`, `system resource print`, the same
      text as on the console); stack 8320 B, peak 5424 B. `radio_button` (sleeping, the same
      board): four rounds of a queued `led` set, a `button simulate 100`, each delivered in the
      window after that click and applied; a queued remote `system stack print` answered after a
      click (stack 10464 B, peak 5456 B). `radio_control` back on the strip box afterwards
- [ ] The relay driver that only switches, and `strip_player`'s `status` (ideas below), each
      measured, the strip's timing checked against the baseline above
- [ ] Later, with a Radio Dongle (the maintainer, 2026-12-08): the HIL groups `listening` and
      `sleeping` (`cargo test --test <group> -- --ignored --test-threads=1` in `hil/`, after
      `hil/hil.toml` names this bench's boards; `just hil bench` would also run `modules`, which
      needs the Climate, CO2 and Relay Modules), then an MQTT soak of both boards as nodes
      (`tower gateway` on the Dongle, `mosquitto_sub` recording, `firmware/tools/hwtest/soak.py`).
      2026-12-31: both groups passed three times with a second Core Module as the gateway (T61,
      docs/firmware/results/2026-12-31.md), and again on 2027-01-01, `listening` on US 915 too. The
      soak with the Dongle is left

**Why.** `radio_control` on the r2 has 1.0 KB of flash left (under the 2 KB warning line of
`tools/check_ram_budget.py`: `just fw ci` warns, and passes) and 32 B above the RAM floor
(T35's smaller report slots gave 24 B back and its report of ten values took 16;
`radio_thermostat` on the r2 went 44 B under the warning line with T35, 2004 B). It
cannot be built at "z" (its LED strip, D14). It had 5.4 KB before the night of 2026-11-10: the
Relay Module took 2.6 KB (T6), cortex-m 0.7.10 0.7 KB (T26), the listening loop on the hop
schedule 0.8 KB (T3), the hop-clock fix 0.2 KB. `radio_thermostat` on the r2 is at 2.0 KB (the
last three of those). What goes into the taf runtime next lands on these two first.

**Where the bytes are** (`cargo nm --size-sort`, 2026-11-10): the runtime's main task 18.6 KB,
pairing 6.9 KB + X25519 about 6 KB, the strip task 6.3 KB, the console manager and the shell's
receive task 6.1 KB each, the downlink handler 6.0 KB, the control task 3.6 KB (1.5 KB before
the module).

**Ideas, cheapest first.**
- Dropped 2026-12-08 (the maintainer): `compiler_builtins`' `memmove` is 1.3 KB and its
  `memcpy` 0.5 KB (built for speed); small ones of our own would give about 1.5 KB back, but
  they would sit under every copy in every app.
- Soft-float: `__divsf3`, `__addsf3` and `__mulsf3` are 1.4 KB together in `radio_control`.
  Corrected 2026-12-08: not from the strip (fixed-point already) but from embassy-stm32's RTC
  read on every wake from STOP (phase C above, D20).
- The Relay Module's driver is async for a 20 ms pulse and a 3 ms ATSHA wait; a version that
  only switches, with the caller timing the pulse, would be smaller.
- `strip_player`'s `status` command (0.8 KB) and its 18 effects.
- Tried 2026-11-10, not worth it: the runtime loop of the app's class picked at compile time
  (a `taf_run!` macro over `run_sleeping` / `run_listening`). The two loops share nearly all
  their code: 160 B back in `radio_control`, 256 B lost in the thermostat (it starts the
  runtime from two places).
- If none is enough: leave cortex-m at 0.7.9 for this app's sake (0.7 KB), listed under T26.

**Done when.** `radio_control` on the r2 leaves 4 KB of flash and 100 B above the RAM floor,
with the strip's timing unchanged on the bench.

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

Status: waiting: the 2026-12-30 round is T58, done (TypeScript 7 and serde 1.0.230 taken there, so the
notes on both below are history); from the first round, the strip's timing and the STOP floor (a PPK2) still
wait. Dependabot is gone (the maintainer, ea3eab6, 2026-12-12): until D28 names its successor, the rounds
are by hand

**The 2026-12-11 round.** Seven Dependabot PRs open, five red (#12, #20, #21, #22, #24 failing;
#23, #25, #26 green). The maintainer's answers, 2026-12-11:

- [x] sha2 0.11.1 -> 0.11.3 on `main` in the host and firmware lockfiles (the fuzz one has no
      sha2), postcard held: only sha2's version and checksum moved; postcard, postcard-schema,
      postcard-derive and serde untouched, so the schema tags did not move; `just notices`
      (ece5182)
- [x] postcard 1.2.0 (#22 for the fuzz harness; #20 and #21, which Dependabot replaced after the
      sha2 bump by #27 (firmware) and #28 (host), postcard alone) stays visible: no Dependabot
      ignore, the PRs stay open; the maintainer revisits the RAM and flash limits soon
- [x] TypeScript 7 (#24): `svelte-check` 4.7.9, the newest, accepts TypeScript `^5.0.0 ||
      ^6.0.0` only, so `npm ci` fails (ERESOLVE). `.github/dependabot.yml` ignores TypeScript's
      majors in `/gui` until a svelte-check release accepts 7; #24 closed with the reason
      (7a441ea)
- [x] Rust 1.100.1 (#12): `rust-toolchain.toml`, `RUST_TOOLCHAIN` in the four workflows (ci,
      release, fuzz, mutants), `rust-version` in both workspaces, the docs that name the version
      (`trim-paths` is still unstable on 1.100.1). New lints: clippy's `duplicated_attributes`
      on a repeated `#[error]` argument (`tower-flasher`, now a named one) and
      `needless_range_loop` in `tower-hmi`'s `draw_turned` and the WS2812 driver's half fill;
      cargo's new `unused_workspace_dependencies` on `tower-rules` (no member uses it yet: the
      entry goes, and comes back with `tower-hub`, T40). Firmware on 1.100.1 against 1.99.1,
      same tree: RAM unchanged, flash 8 to 112 B smaller on the r2 (`radio_control` 3376 B free,
      `radio_thermostat` 5168 B), -20 to +80 B on the r1 (33062e4; CI green on it, every job;
      Dependabot closed #12)
- [x] Node 26 (#26, `@types/node` 26), looked at and not taken: Node 24 ("Krypton") is still a
      supported LTS line (to 2028-04), 26 ("Lithium") the active one; nothing in the app's tree
      needs 26 (vitest accepts 24 or 26, Vite 22.12 or later), and `@types/node` follows the floor
      (types for 26 would let a script use an API 24 lacks). The floor stays at 24; #26 closed
      with the reason, no ignore (the maintainer, 2026-12-11)
- [x] `just check` green on the round (1096 tests, `cargo audit` and `npm audit` clean)
- [x] Bench 2026-12-11, the HIL sleeping-node group (`hil/tests/sleeping.rs`, the roster pointed
      at the boards of the day for the run only): the Radio Dongle on `radio_gateway` and a Core
      Module on `radio_button`, both built on 1.100.1 with sha2 0.11.3; OTA pairing in 4.5 s, one
      SAS on both ends, a queued `set` delivered on the node's next uplink. Pass
- [x] serde 1.0.229, in all three lockfiles, was yanked; 1.0.230 (2026-12-08) is inside the
      cooldown until 2026-12-15, 1.0.228 the newest older one. `cargo audit` only warns. The
      maintainer chose to wait for Dependabot to offer 1.0.230 (2026-12-11); with Dependabot
      gone, take it by hand in all three after 2026-12-15 (the schema tags must not move:
      serde is under postcard's derive). Taken with T58, 2026-12-30; the tags did not move
- [x] Dependabot removed by the maintainer (ea3eab6, 2026-12-12; the organization turns it off):
      GitHub closed its open PRs the same day (#22, #25, #27, #28, #29); postcard 1.2.0 stays on
      the "Not taken" list below. Its successor is D28

**The 2026-12-07 round.** `cargo audit` failed on `main` (new advisories since the last green
run, 2026-11-14) and every Dependabot cargo PR (#16, #17, #18) was red: each moves one lockfile
while `crates/protocol`'s exact pins are shared by all three, and #17 overflows `radio_control`'s
flash by 648 B.

- [x] Measured on `radio_control` (r2, 1032 B free on `main`): heapless 0.9.4 gives 80 B back,
      zeroize 1.9.2 costs 8 B, postcard 1.2.0 costs about 1.75 KB (its varint encoders gained an
      inlined fast path below 128, repeated at every serialized field; the bytes on the wire are
      unchanged). Every app fits with postcard held at 1.1.3
- [x] `cargo update` in the three workspaces (host 48 entries, firmware 12, fuzz 3), postcard
      (and the exact postcard-schema / postcard-derive pins) held at 1.1.3. The manifest floors
      (major.minor) already cover every new version; none moved
- [x] Dependabot's 7-day cooldown honoured by hand (the maintainer's call, 2026-12-07): 30
      versions published after 2026-11-30 went back to their newest older release (among them
      embassy-time 0.5.2 and embassy-time-driver 0.2.3 in the firmware, ctutils 0.4.9 and sha2
      0.11.3 under the pairing). Two taken young, being the only fix: serde_json 1.0.157
      (RUSTSEC-2026-0649, -0650) and pin-project-lite 0.2.19 (0.2.17 yanked, nothing older
      above it unyanked)
- [x] `cargo audit` clean on all three lockfiles but the known unmaintained / deprecated crates
      (chrono, RUSTSEC-2026-0543; bare-metal, RUSTSEC-2026-0110)
- [x] The schema tags unchanged: postcard, postcard-schema, postcard-derive and serde are the same
      in all three lockfiles and the protocol sources did not change
- [x] `just check` green (1089 tests; `radio_control` on the r2 1116 B of flash free,
      `radio_thermostat` 2000 B)
- [x] Committed, one commit per workspace (c0a96b1 host, f9bd57e firmware, 15a25fa fuzz)
- [x] Pushed (the maintainer, 2026-12-08)
- [x] Bench 2026-12-08 (T32's phase A, two r2 boards): OTA pairing with curve25519-dalek 5.1.0,
      the strip and the radio on heapless 0.9.4, both fine
- [x] #16, #17, #18: Dependabot closed them itself after the push (2026-12-08, "updatable in
      another way") and opened #19 (fuzz), #20 (firmware) and #21 (host). #19 held only postcard
      1.2.0, held at 1.1.3 ("Not taken" below): closed with the reason, 2026-12-08.
      `.github/dependabot.yml` is unchanged, so postcard comes back with each new release
- [x] #20 and #21: postcard 1.2.0 (not taken) and sha2 0.11.1 -> 0.11.3, under the pairing
      handshake's SHA-256 / HMAC / HKDF (held back on 2026-12-07 by the cooldown, past it on
      2026-12-08). sha2 taken on `main` in the 2026-12-11 round (above), the bench's OTA pairing
      on it; the PRs stay open for postcard alone

**Why.** What the repository pins should be the newest stable release of each thing. Dependabot
proposed the weekly minor and patch bumps of the three lockfiles and the Actions until 2026-12-12
(D28 decides what does it now), but a major needs its callers changed, a toolchain bump needs the workflow lines, and some pins it does not
see at all. One of them is known to matter: the first embassy-stm32 after 0.6.0 carries the
unified flash driver (T24), with API changes and our EEPROM workaround to drop.

**Rule.** Released, stable versions only: no pre-releases, no git revisions. A version that
cannot be taken (it breaks the bench, it needs a newer MSRV than the pin) is listed here with the
reason, not skipped silently.

- [x] The inventory: every pin, its version, the newest stable one (2026-11-10). Nothing was a
      major behind; `clipboard-win` is 5.4.3 (no longer yanked); `bare-metal` 0.2.5 stays (below)
- [x] The Rust toolchain: 1.99.1 is the newest stable in all the places; nothing to change
      (1.100.0 is in beta, due about 2026-11-12)
- [x] The host workspace: `cargo update` (42 packages moved, 3 added), manifest floors raised to
      what the lockfile holds; no caller changes; the schema tags did not move
- [x] The firmware workspace: no embassy release after 0.6.0 exists, so the flash API and the
      clearing in `storage.rs` stay (T24); T11 unchanged in 0.6.0 and on upstream main
      (`rcc/l.rs` still writes the whole `PWR_CR`); lockfile and floors, cortex-m 0.7.10 in a
      commit of its own, the embassy-futures floor 0.1.2 (images byte-identical)
- [x] The fuzz harness: aes 0.9.4 and transitive; cargo-fuzz 0.13.2 is the newest
- [x] CI: rust-cache v2.9.3, install-action v2.90.3, action-gh-release v3.0.4; the other six
      actions, cross 0.2.5 and its images, flip-link, cargo-audit, just are the newest
- [x] The Python side: ppk2-api 0.9.2 and pyserial 3.5 are the newest (unpinned); the other
      tools import the standard library only
- [x] `just check` green on the merged tree
- [ ] The bench for cortex-m 0.7.10 (it ends every critical section with an `isb`, and lets the
      compiler move less across an interrupt enable or disable). Passed on it, 2026-11-10 (an
      r2 and the r1 as a gateway): the modules HIL group, both node classes on both bands over
      the radio to MQTT, the console on both boards. Still to run: the strip's timing (underruns
      over the effect sweep; no strip on the bench), the PIR bit-bang read (the r1's PIR did
      not answer that night, with the firmware of the day before either: not seated, or not
      there; its driver passed on 2026-12-30, T56), the STOP floor (a PPK2). The HIL radio groups
      passed on 2026-12-31 with a second Core Module as the gateway (T61). ctutils 0.4.8 (under
      the pairing handshake): an OTA pairing passed. nusb 0.2.9: a DFU flash of the r1 passed
- [x] The release dry run again: green on 2026-12-31, after the round of T58
- [x] The docs and comments that name a version: serialport 4.10 in four HIL comments, the
      free-flash figures in docs/firmware/taf.md; the rest did not move

**Not taken, and why.**
- openssl-src 400.0.2 (OpenSSL 4.0.3): openssl-sys 0.9.118, the newest, requires `^300.2.0`;
  300.6.1 (OpenSSL 3.6.3) is the newest of that line.
- bare-metal 1.0.0: cortex-m 0.7.10, the newest, requires `^0.2.4` (0.2.5, unmaintained,
  RUSTSEC-2026-0110).
- cms and pkcs12 at a stable release: every p12-keystore since 0.3.0 requires the 0.3.0 / 0.2.0
  pre-releases (now rc.2 / rc.0); test-only, not in the `tower` binary.
- generic-array 0.14.9: crypto-common 0.1.7 pins `=0.14.7`.
- embassy-usb-synopsys-otg 0.4.0: embassy-stm32 0.6.0 requires 0.3.
- postcard 1.2.0 (and postcard-schema 0.2.6, postcard-derive 0.2.3 with it): 556 to 1872 B more
  flash in every app (its varint encoders gained an inlined fast path below 128, repeated at
  every serialized field), `radio_control` on the r2 from 3436 to 1712 B free, for nothing the
  firmware uses; 1.1.3 has no advisory (measured 2026-12-08, T32 phase B). Held by the
  maintainer's choice, 2026-12-08. Look again at the next postcard release, or when one is
  needed for a fix.

**Taken, but younger than Dependabot's 7-day cooldown** (the rule says newest; the cooldown is
there against a release that turns out bad or hostile): 16 host, 5 firmware and 3 fuzz lock
entries (syn 3.0.10, uuid 1.29.2, itoa 1.0.19, cc 1.11.1, toml 1.2.1, ...; the youngest a day
old), install-action v2.90.3, action-gh-release v3.0.4. To honour the cooldown instead, run
`cargo update` again after 2026-11-16 before the next release.

**The cost of cortex-m 0.7.10**: 440 to 720 B of flash per image (an `isb` at each of the
100 to 180 critical-section exits), one of the reasons `radio_control` on the r2 is down to
1.0 KB (T32).

**Done when.** Every pin is at its newest stable release or listed here with the reason it is
not, the gates and the bench pass, and the release dry run is green on that commit.

### T22. The LCD thermostat: what the bench left open

Status: waiting (a PPK2): the SAS on the screen done 2026-11-09

- [x] **The pairing SAS on the screen.** The runtime reports each step of an OTA pairing
  (`taf::pairing`: `Started`, then `Paired { sas }` or `Failed`), whoever started it; the screen
  shows "pairing", then the page *Paired* with the SAS in the big digits (60 s, or until a press)
  or "pairing failed" (30 s). The CLI's hints and the docs name the screen. Bench: the three
  pages by `lcd dump`, SAS 819990 on the screen and in `tower nodes add --ota`; stack peak
  7136 B of 8312 B, 3492 B of flash free (docs/firmware/results/2026-11-09.md). 2026-11-09.
- [ ] **PPK2**: the idle floor with the module attached, a VCOM toggle, a page-mode show (its
  drawing runs sixteen times per show; estimated a few ms of CPU at 16 MHz).
- [x] **The `button simulate` command** stayed mounted on the thermostat with the module, where
  it did nothing (the LCD driver owns the button). The runtime now records that it started
  without the Core button, and the command refuses there (result 1) and names `lcd press core`.
  Bench: refused on the thermostat with the module, `lcd press core` works there; on
  `radio_control` a simulated click still reaches MQTT. 2026-11-09.

### T15. Retire the previous TOWER generation

Status: open (after T14)

**Why.** The new generation (this repository) replaces the C-SDK TOWER line, which still lives in
40+ repositories in the hardwario organization: `twr-sdk`, the `twr-radio-*` / `twr-lora-*`
application firmwares, `twr-gateway-radio-dongle`, `bch-firmware-tool`, `hardwario-playground`,
`hardwario-code`, `hardwario-tower-vscode-extension`, `twr-zephyr`, `twr-skeleton` and others.
Decided 2026-10-17: they will be made obsolete later; until then, work only on the new
generation and leave them untouched.

**When.** Not before the new generation covers what users of the old line rely on (at least the
product apps they deploy) and the compatibility gate (T14) is done.

**What it takes.** An inventory of which old repositories have users and what replaces each; a
migration path for deployed devices (re-flash and re-pair, or a documented end of support);
README notices pointing to hardwario/tower; then archive (not delete) the old repositories so
existing links and releases keep working. Keep `twr-hardware` and `twr-enclosures` if the new
generation still targets the same modules.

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
      (`TKV2`), the gateway registry's (4), MQTT's `schema` (8), the release's if the maintainer wants a v1.0.0.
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

Status: open (the hardware-free part done 2026-11-10; the rest needs bench setup)

[docs/test-strategy.md](docs/test-strategy.md): nightly HIL, long soak, power loss and brown-out,
energy per event, an attacker board, mutation testing, latency budgets, host-side snapshots and
contract tests, radio pre-compliance, environment, production test, release qualification.

**Done 2026-11-10** (no hardware needed):
- [x] Mutation testing of tower-net, tower-kv and tower-protocol (`just mutants`, a weekly
      `mutants.yml`, never run yet): 96 survivors before, none after 43 new tests; 6 equivalent
      mutants excluded with their reasons in `.cargo/mutants.toml`. Decisions that no test held
      and now one does: `TxCounter::raise_to` with a floor equal to the durable watermark (a
      `<=` there hands out a counter the next boot resumes at: a nonce reuse), re-locking to
      the same gateway epoch after a fade, the X25519 all-zero check, a stale flip plan of the
      KV store refused before any write, the schema tags covering every message type (a
      constant hash passed every test before).
- [x] The MQTT API page held against the bridge (`crates/mqtt/src/engine/tests/contract.rs`,
      19 tests): topics, retain flags, payload keys and types, the RPC and error tables, the
      property tables, the limits in the prose. The page and the code agreed on the first run.
- [x] Frame snapshots of both TUIs (`insta`, 38 frames at three sizes each). They found two
      bugs, fixed: a pane's newest rows hidden when a line wraps (the shell prompt off screen,
      the tail of an `export` clipped), and the console footer's clock leaving a letter of a
      hint behind it. The first fix turns on ratatui's `unstable-rendered-line-info` feature.

- [x] `tower-modules` under the same test (`just mutants modules`): 20 survivors of 248, none
      after three more assertions (the Relay Module's red LED bit was pinned by nothing) and
      14 equivalent mutants listed with their reason.
- [x] The other four crates of kernels likewise, so `just mutants` and the weekly job cover
      all eight: `tower-gateway` (3 survivors: queue ids after a wrap and after a pop, an
      oversized registry bucket), `tower-radio` (18: the hop sequence was held to be a
      permutation, not which one, so it is pinned by value now; CCM's AAD length, for which
      RFC 3610's vector #4 was added), `tower-shell` (13: the completion budget to the byte,
      nine hex digits in an address, the xorshift), `tower-taf` (13: the weekly program's
      look-back, "strictly after", three accessors without a test). None surviving; the
      equivalent ones are listed with their reasons. `tower-net` again after T3 and the
      hop-clock rule: 279 mutants, none surviving.
- [x] `Access::settable_over_radio` (T51's one rule for what may be set over the radio): both
      mutants survived the weekly run of 2026-12-29, the first since it came, as only
      `tower-mqtt` and `tower-hub` tested it; a test of its own in `tests/props.rs` catches both
      (2026-12-30)
- [x] The bridge against a real Mosquitto (2026-12-31): `just mosquitto`, `tools/mosquitto.py`, a
      step of CI's `host` job; 14 checks over TLS, logins, client certificates, a broker restart
      and the last will. What its first runs showed in the service's log is fixed: a refused login
      says so, an unnamed node has its hexadecimal address, the registry line comes once
- [x] `tower nodes` and `tower net` end to end (2026-12-31): `cli/tests/network.rs` drives the
      compiled binary against `tower gateway --service` on a simulated dongle (list, show with the
      key, rename, remove, the shell, a command that waits for a sleeping node, OTA pairing, the
      status, a reboot). `cargo llvm-cov` over the host crates had shown the two command files at
      28 % and 9 % of their lines, against 89 % overall
- [x] The four TUI layout defects the snapshots recorded: both screens are new (T60)
- [x] `tower-net` and `tower-radio` again after T61 and T62 (2026-12-31): 373 mutants, two
      survivors, each a missing test: a confirmation tag wrong in two bytes the same way (with
      `^` for `|` in the constant-time compare, their differences cancel out), and the backoff
      seeds of two nodes that never sent
- [x] `firmware/tools/hwtest/soak.py`: soak accounting from an MQTT recording (layer 2's first
      step).
- [x] `tower-hmi`, `tower-strip` and `tower-flasher` under the mutation test too, eleven crates
      now (2026-12-31). The LCD menus are held as pictures and the strip's effects as text over
      time (`insta`). Found on the way, fixed: the LCD driver ran without a pause while the second
      press of a double click was held, a clock hand on the strip faded out at the strip's end,
      and a ball could bounce higher than it fell when the frames were slow
- [x] Kani proofs of the counter and replay kernels: looked at, not added (2026-12-31). The
      kernels are fuzzed against a model and no mutant of them survives; a third tool with a
      toolchain of its own would hold the same properties once more

**Remaining, no hardware needed:** nothing.

**Remaining, needs hardware:** 1 nightly HIL (a self-hosted runner on the bench machine, the
bench left cabled); 2 long soak (the gateway and two or more nodes for 24 to 72 h, an MQTT
recorder; a first 1.9 h of one node are in docs/firmware/results/2026-11-10.md); 3 power loss
and brown-out (a USB hub with per-port power switching, later the PPK2 in source mode); 4
energy per event (PPK2 and J-Link); 7 latency budgets (bench boards, a bench GPIO on the button line); 8 USB plug cycling
(the power-switching hub); 9 radio pre-compliance and range (SDR, step attenuators, a jammer
board); 10 environment (a temperature chamber, ESD); 11 end-of-line test (a fixture, a reference
dongle); 12 release qualification (the bench, on release artifacts). Its two open findings are explained
(2027-01-01). A remote shell reply chunk lost when two nodes answer at once: the simulator has it too (one
answer in 80 with 5 tries a frame, none of 400 with 8), so a node takes 8 now. `radio_afa` delivering 14 of
19 confirmed sends: its two ends are not synchronized, and six tries at one channel of eight are 55 %
(docs/firmware/radio.md)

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

Status: waiting (a PPK2): everything else re-run and passed on the taf firmware
2026-11-09 (docs/firmware/results/2026-11-09.md)

**Why.** The night of 2026-10-17 changed pairing (the node commits its key only on an ACKed
uplink, the 12 s re-pair hold, the SAS in `Paired`/`Joined`, the window rule), replay and nonce
safety (counter floors on moved keys, per-accept node lanes, host uplink dedup), the push
button's backoff and the gateway's request pacing. Everything that needs only one board was
checked on hardware (KATs, watchdog, gateway end to end, key floors, a join with no gateway in
range); nothing that needs a node and a gateway on air was.

**What to run** (a Core Module with `radio_button`, a Radio Dongle with `radio_gateway`, `tower`
from the same commit, EEPROM wiped first):
- OTA pairing: `tower nodes add --ota`, hold 1 s; the node's `net: pairing: SAS`, the CLI's
  `paired ... (SAS n)` and the gateway log show the same six digits; `node: paired with gateway
  ...` follows on the node and its NodeInfo names it.
- Lost confirm (a temporary patch that skips the JOIN_CONFIRM transmit): the node discards the
  key after its commit round and pairs again on the next hold.
- Re-pair: a 12 s hold on a paired node is refused while it is registered; after `tower nodes
  remove` it pairs again with a new SAS.
- Window end: `--window 5` with a late hold is refused, never committed behind the host's back.
- Backoff: with the gateway off, the node's periodic uplinks space out up to the heartbeat and
  come back on a press.
- Replay: reboot the dongle under a running `tower gateway`; no event is published twice.
- Key move: `tower nodes show --keys`, wipe the gateway, `node_add` with the floors; the node's
  uplinks and remote-shell downlinks keep working.
- The HIL gateway group (`just hil bench`), and a PPK2 look at the node's idle floor with the new
  watchdog pet interval (~7.4 s).

**Done when.** Each item passes on the bench and the results are noted in
`docs/firmware/test-plan.md`.

**Status 2026-10-18** (three-board bench, results in
[docs/firmware/results/2026-10-18.md](docs/firmware/results/2026-10-18.md)):
OTA pairing, lost confirm, re-pair, window end, backoff, key move and the HIL gateway group
pass. Open: the replay item (nothing can reboot the dongle under a running `tower gateway`; D8)
and the PPK2 look at the idle floor (no PPK2 on the bench).

**Re-run 2026-11-09** (since 10-18 the node side is taf: the power-up gesture instead of the
holds, the `Info` retry; `radio_button` on the motion board, the HIL [core] slot, EEPROM wiped):
- [x] OTA pairing with the gesture: one SAS on the node, the CLI and the gateway; named on its
      first `Info`
- [x] Re-pair: refused while registered (the old pairing keeps working), a new SAS after removal
- [x] Window end: a join in a window's last seconds refused, nothing committed
- [x] Lost confirm (a node build that skips its confirm, not committed): key discarded, a
      second gesture pairs after the removal
- [x] Backoff: the gateway held in its bootloader, the node's uplinks space out; a click ends it.
      First run FAILED (a taf regression): an undelivered report stays due and every sample
      retried it, an uplink every `report-period` forever; fixed (reports wait out the backoff),
      re-run: attempts 31, 61, 121 s apart, a click delivered at once with the held report
- [x] Key move: keys exported, the gateway wiped, every node re-added with its floors; uplinks
      and remote-shell downlinks keep working
- [x] The HIL gateway group (`just hil bench`)
- [x] Replay: with the `reboot` RPC (T21), under traffic: no event published twice
- [ ] The PPK2 idle floor: needs a PPK2
- [x] The bench restored (`radio_motion` back on its board, every node paired and named);
      results in docs/firmware/results/2026-11-09.md, test-plan.md points to them; commit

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

## Decided

D39 to D45 are the rules for the time after the maintainer says "production" (T14). Answered in an interview on
2027-01-01, with one sentence over all of them: nobody uses TOWER today, so versions and compatibility are no
subject yet, the next release may even be a v1.0.0, and whatever is still carried along for the sake of the past
goes (T78); but the mechanisms are to be ready on that day.

- **D46. Node-RED is a key component of TOWER Playground (revises D21).** The maintainer: Node-RED belongs in the app.
  Its form is (b) of D21 taken further: Node-RED and its dashboard ship in every installer, the Functions page
  opens the editor, and it runs from the first time somebody opens it. What D21 says about the core stays: the
  generated dashboard, the rules and the history work without Node-RED, and an outside Node-RED or Home Assistant
  connects as before. The price: roughly 75 MB more per installer (about 100 MB together; the macOS installer of
  HARDWARIO Playground 1.6.0 has 114 MB), a second process to run, and a release of the app for every security
  release of Node.js or Node-RED. The work is T83. 2027-01-01.
- **D45. When the promise starts.** On the day the maintainer says "production", not with a version number.
  Until then every release may break anything, and says so. From then on: one `CHANGELOG.md` for the whole
  release, written for users; fixes only in the newest release. 2027-01-01.
- **D44. MQTT, the command line and the files on the computer.** Anything may change, as today; the `schema`
  number in `gateway/status` tells. Passed over: additions only, with removals announced six months before a
  major version. 2027-01-01.
- **D43. What a board has stored, when its firmware is updated.** Pairing, keys and settings stay: from
  "production" on new firmware reads what every earlier release stored and converts it, so that a power cut at
  any moment loses nothing. The habit: a new record gets a new key, an old one keeps its layout. Going back to an
  older firmware is not promised. The test: the EEPROM of every release, started with the new firmware in the
  simulator. Passed over: pairing again after such an update. 2027-01-01.
- **D42. The radio frames, the pairing and the key renewal.** From "production" on they are only added to (a new
  frame type or flag, which older firmware drops). The one exception is a security hole that cannot be closed by
  adding: a new major version, which says so; the frame's 3-bit format marker stays free for that day. Passed
  over: a version both ends agree on (code in every board, and an attacker forces the weaker one). 2027-01-01.
- **D41. What nodes report and what they are told.** Nodes describe their properties themselves (T77), before the
  next release. Until now the radio tag covered the table of every node kind, so one new property in one app made
  every node in the field unreadable. The maintainer asked what it costs; measured with a throwaway prototype:
  1.1 to 1.4 KB of flash, and 321 to 652 bytes, 6 to 11 uplinks, under half a second of sending, **once per
  firmware** and not per node, as a node names its table by a fingerprint and the host keeps the tables it has
  seen. It also lets anybody's own app show its values in `tower`, over MQTT and in Playground. Passed over:
  tables that only grow, known to the host alone. 2027-01-01.
- **D40. The cable: `tower` and a board of another release.** The tag stays as it is: the board is refused, the
  program names its version and offers the update, which keeps the pairing (D43). Passed over: decoders for older
  boards. 2027-01-01.
- **D39. What must work with what.** Until "production" only one release, as today. From then on a node of an
  earlier release goes on working with a newer program and its dongle (D41 and D42 make that possible); the
  dongle is updated with the program. The test: the simulator runs boards of an earlier release against the new
  ones. 2027-01-01.
- **D37. Should a stolen node key open the traffic recorded before (forward secrecy)?** No: the
  key is renewed (T67). A node kept one link key from its pairing until it was paired again
  (residual risk 2 of [docs/security-model.md](docs/security-model.md)). Node and gateway run the
  X25519 exchange they already have, under their present key, on request and every month or so, and
  keep the new key, the old one mixed in. The maintainer, 2026-12-31, after an outside review of the
  protocol and once the drawbacks were weighed: more code in the most sensitive place, a copy of a
  key made before a renewal is useless after it (also for a replacement gateway), and who has the
  present key can still renew in the node's name and lock the node out. The options passed over:
  leave it; a ratchet, each end replacing the key by a one-way function of itself (it does not lock
  out a thief who has the present key); EDHOC ([RFC 9528](https://www.rfc-editor.org/rfc/rfc9528)),
  whose Rust library ([lakers](https://docs.rs/crate/lakers/latest)) documents one cipher suite,
  P-256, so a second curve next to ours, and whose pre-shared key method is still a
  [draft](https://datatracker.ietf.org/doc/draft-ietf-lake-edhoc-psk/). First the flash (T32).
- **D36. The 6-digit code of the pairing.** Dropped. Comparing a code needs a display on both
  ends; a node has a button and a LED, so nobody compared it, and a check nobody makes protects
  nobody. Pairing over the air stays an unauthenticated key agreement: a listener learns nothing
  from it, an active attacker during the open window is not detected. Where that matters, the
  node is added over the cable (`tower nodes add --port`: a random key from the PC to both
  ends). The maintainer, after an outside review of the protocol, 2026-12-30.
- **D35. How a node starts pairing (revises D12).** One hold of 5 s, at any time, on a node that is
  not paired or whose gateway does not answer; pairing starts at 5 s, however long the button
  is held after that. A node paired with a gateway that answers keeps the power-up gesture (D12),
  so its button stays the app's. The options passed over were 3 s, and a window to release the
  button in. The maintainer, 2026-12-30.
- **D33. Dashboard cards per node or per property (GD5).** Options: (a) one card per node in
  phase 4 (pairing creates it; every kind works without configuration), property cards (several
  nodes in one chart) added by the user in phase 7; (b) per property only (the user composes
  every card). (a) (the maintainer): the stored model has both card kinds from the start.
  2026-12-10.
- **D32. `/mcp` (GD4).** Now, in the hub ahead of the GUI's phases (T51). The maintainer,
  2026-12-17.
- **D31. Where rules and the dashboard layout live (GD3).** Options: (a) JSON files next to
  `settings.json` (`rules.json`, `dashboard.json`; atomic saves, 0600; hackable with an editor
  and git; readable by a headless runner; the REST API writes the same file); (b) a `documents`
  table in `history.db` (one file, atomic with the log, but a DB browser to edit). (a) (the
  maintainer): the database keeps measured data and the log only. 2026-12-10.
- **D30. What closing the window does (GD2).** Options: (a) window first with a tray: closing the
  window keeps the gateway, the rules and the history running behind a tray icon; (b) the
  window is the app: closing it quits, on every OS; (c) tray first, as tower-bridge (the window
  opened from the tray menu, a Dock icon on macOS only while it is open). (b) (the maintainer):
  one behaviour on every OS, and no dependence on a tray, which stock GNOME shows only with an
  extension. No tray icon at all; Cmd+Q / Ctrl+Q quit too; a second launch focuses the window;
  "Open at login" stays. While the app is closed nothing runs (no gateway, rules, history or
  API); unattended automation is the headless hub of the root's D26. 2026-12-10.
- **D29. Languages (GD1).** Options: (a) `en` + `cs` now; `sk`, `de`, `pl` (tower-bridge's set)
  at the first public release, once the strings have stopped moving; (b) five from the start. (a)
  (the maintainer): Czech is the maintainer's language and Playground's second; every new
  string costs five translations while the UI still moves. 2026-12-10.
- **D27. When the first `v*` release (TOWER Playground with the CLI, T38).** The maintainer:
  no new version is published until the app has something to click and explore, for example
  working with devices (T41 and on); until then no `v*` tag, the workspace
  version stays 1.2.0 and `release.yml` runs only as a dry run. 2026-12-11.
- **D26. `tower gateway --service` running the full hub (store, rules, API) headless, for a
  Raspberry Pi (T36).** Options: (a) later, once the hub is proven in the GUI (the Pi scenario
  already works: `tower gateway` with its broker on the Pi, the GUI attached remotely); (b) now,
  in T37, which keeps the CLI's build small no longer. (a) (the maintainer): it is also the
  path for unattended automation, since closing the app stops its rules (D30). 2026-12-10.
- **D25. `[profile.release]` at the workspace root (T38).** Options: (a) `lto = true`,
  `codegen-units = 1`, `strip = true`, `opt-level = "s"` for every host binary (tower-bridge's
  profile; a smaller CLI too; slower release builds, CI's dev builds unaffected); (b) a named
  profile only the app's release build selects. (a) (the maintainer). 2026-12-10.
- **D24. Product name and identifier (T36).** Options: TOWER Playground, TOWER Studio, TOWER
  Desktop, HARDWARIO Playground. **TOWER Playground** (the maintainer): continuity with
  HARDWARIO Playground, a sibling of TOWER Bridge. Bundle identifier `com.hardwario.tower`; the
  data folder `dirs::data_local_dir()/com.hardwario.tower`, shared with the CLI (its shell history
  moves there); package and binary `tower-gui`; directory `gui/`. 2026-12-09.
- **D23. The release line of the GUI (T36).** Options: (a) one line, tag `vX.Y.Z`, one workspace
  version shared by `tower-cli` and `tower-gui` continuing the CLI's line at 1.3.0,
  `release-cli.yml` becoming `release.yml` with the CLI archives, the app installers and one
  matched firmware zip; (b) a separate `gui-v*` line with its own firmware zip; (c) `gui-v*`
  pointing at a `cli-v*` release of the same commit. (a) (the maintainer): the firmware zip is
  the matched image set for both programs. 2026-12-09.
- **D22. Names of the new shared crates (T36).** Options: (a) `crates/host` (`tower-host`),
  `crates/mqtt` (`tower-mqtt`), `crates/rules` (`tower-rules`), `crates/hub` (`tower-hub`); (b)
  `console` and `link` instead of `host` and `mqtt`; (c) `automation` instead of `rules` (an
  unrelated `tower-rules` exists on crates.io, harmless for a path dependency). (a) (the
  maintainer). `tower-service`, `tower-layer` and `tower-http` are taken by axum's dependency
  tree, already in `Cargo.lock` through rumqttd, so the service crate could not be `service`.
  2026-12-09.
- **D21. Does the GUI bundle Node-RED? (T36)** Revised by D46: it does. Options: (a) no, (b) (a) plus an optional
  Node-RED sidecar for automation, (c) bundled for automation and dashboards, as in Playground.
  (a) (the maintainer): the core works on its own (dashboards generated from the property
  tables, general rules, notifications, webhooks, history, base examples); integrations and
  custom logic compose from outside (an external Node-RED or Home Assistant over the MQTT API,
  history over a local REST API as in tower-bridge), with a guide and example flows. Rules
  written in Rust and a public database schema stay possible, decided once a working app exists.
  The survey and the reasons: [docs/gui/node-red.md](docs/gui/node-red.md). 2026-12-09.
- **D20. Integer sub-seconds in embassy-stm32's RTC read (T32).** embassy-stm32 0.6.0's
  `RtcTimeProvider::now` computes the RTC's sub-seconds in `f32` at every wake from STOP, so every
  taf app carries the soft-float routines (1.5 KB in `radio_control`) for one division; in
  integers it is `((prediv - ss) as u64 * 1_000_000 / (prediv + 1)) as u32`. Options: (a)
  propose it upstream, (b) leave it. (b): not proposed (the maintainer). 2026-12-08.
- **D19. `temperature-sources`: keep the setting, or publish every thermometer always.** (a)
  Drop it: a climate node always publishes every thermometer it has (T35). What the setting
  saved a battery node was small: the SHT20's second conversion (85 ms at 0.3 mA, about 25 µC
  per round, 36 mC a day at a 60 s round, against about 440 mC a day for a bare Core Module
  asleep and about 1 C a day for a CO2 Module at its default period) and one more uplink per
  heartbeat (nine values in a report of eight; a report of ten values was to be tried with
  it). The barometer's and the CO2 sensor's temperatures cost nothing to measure. 2026-11-11.
- **D18. Push the night's work of 2026-11-10.** (a) Pushed as it was (27 commits), with T34
  and T35 on top as a commit each. What a push leaves to do: every board needs the new
  firmware and the installed `tower` a reinstall (the radio tag moved; T35's bench item), and
  the bench's two Core Modules a new pairing with the dongle (T33, and the last section of
  [the record](docs/firmware/results/2026-11-10.md)). Two choices made that night stand until
  the maintainer says otherwise: D15, and D16's shape. 2026-11-14.
- **D17. Which thermometer a climate node reports.** Every one, each under its own name, and
  none as the plain `temperature`: the thermometers are the group `temperature/` on MQTT with a
  level per source. `temperature/system` is the Core Module's, in every kind (the name is the
  maintainer's); `temperature/climate` the Climate Module's; `temperature/hygrometer`,
  `temperature/barometer` and `temperature/co2` the other sensors' own (T35; behind a setting
  `temperature-sources` at first, which D19 dropped). How it got there, all on 2026-11-10: the night's choice was one
  temperature per node, the Core Module's; the bench then showed it 0.5 °C above the Climate
  Module's on a USB powered r2 (21.18 against 20.68 °C; the SHT20 21.11 °C, the barometer's
  die 19.7 °C); the maintainer asked for all of them on MQTT and chose flat names
  (`temperature-system`, ...), then asked what the plain `temperature` was still for (nothing:
  always a copy of a named one, and which one changed when a module was plugged in), then
  chose a level per source over the flat names, for `nodes/+/state/temperature/+` (the
  recommendation had been to stay flat: a property is no longer exactly one topic level, and
  `state/+` no longer lists every state). 2026-11-10.
- **D16. The Relay Module in `radio_control`: a control of its own.** Decided by Claude, as
  above, so a node with both modules switches two loads; named by the maintainer the next
  morning: `signal-relay` for the Relay Module's and `power-relay` for the Power Module's
  (they were `relay-module` and `relay` overnight; T34). Both follow `relay-boot`; a click of the Core button switches both (the Relay Module's
  follows the Power Module's). The option passed over was one `relay` property driving both
  relays (no new property, no independent control). 2026-11-10.
- **D15. `radio_climate` at opt-level "z".** Decided by Claude (the maintainer away, "decide
  things yourself"): the module drivers and the app cost 14 KB at "s", which left the r1 build
  2.4 KB of flash; at "z" 28 KB (r2) and 14 KB (r1). The app drives no LED strip, so D14's
  objection does not apply. In `z_apps` with the thermostat. The option passed over was to keep
  "s" and slim the sensors task (9.2 KB of it is one poll function). 2026-11-10.
- **D14. Flash for the LCD thermostat.** First answer: the `tower-sdk` package at `opt-level =
  "z"`, provided the LED strip passed on the bench. It did not: effects up to 2.2 times slower,
  1 to 3 underruns per sweep of the 18 effects (none at "s"), and keeping `tower-strip` at "s"
  doesn't help under fat LTO. Final answer: "z" for `radio_thermostat` only (cargo profile
  `release-z`, the justfile's `z_apps`), every other app at "s" as before (T2). The options
  passed over were "z" for every app despite the strip, and parking the screen. 2026-11-09.
- **D13. A node's own button actions.** (a) Kept on top of the reported `button` events
  (`radio_control`'s click and hold) (T20). 2026-11-09.
- **D12. The power-up gesture and the BOOT button.** (a) The sequence starts right after
  power-up: the LED blinks once, the button pressed within 3 s and held runs the stages (T20).
  2026-11-09.
- **D11. The layout of `docs/`.** (a) By component, mirroring the code: `docs/firmware/`,
  `docs/cli/`, `docs/hil/`, `docs/protocol.md`, `docs/flasher.md`, `docs/fuzzing.md`, an index
  (T16). 2026-11-09.
- **D10. Component READMEs.** (a) Their content moves to `docs/`; a short README per component
  stays (what it is, how to build or run it, links into `docs/`) (T16). 2026-11-09.
- **D9. Nested `AGENTS.md`.** (a) Keep them, trimmed to the rules for working in that component;
  knowledge moves to `docs/`, the `CLAUDE.md` stubs stay (T16). 2026-11-09.
- **D8. The replay check of the 2026-10-17 batch.** Add a reboot command to the bridge (T21),
  then run the check (T9). 2026-11-09.
- **D7. The next CLI release.** `cli-v1.2.0`, now, before T26 (which changes the build and its
  dependencies and gets a release of its own): the dry run passed on 0ec5ca8 (T25), nothing in
  the build changed since (T28). 2026-11-09.
- **D6. Report the embassy-stm32 EEPROM error-flag bug upstream.** Check first that upstream
  still has it; if so, an issue with the fix (T24). 2026-11-09.
- **D5. Where the bridge remembers node kinds across its own restart.** (a) The gateway
  registry: a kind byte per entry, read with the node list at start (T23). 2026-11-09.
- **D4. Listening nodes on US 915.** Later (T3). 2026-11-09.
- **D3. The new node apps in the release firmware bundle.** Yes (af0ea69). 2026-11-09.
- **D2. Push the overnight taf work.** Yes, pushed with the morning follow-ups (to 29fdf5f).
  2026-11-09.
- **D1. The LCD thermostat (RAM).** A page-mode LCD driver, later (T2). 2026-11-09.

## Done

(Highest number first; one line each.)

- **T80. The licences of what the firmware download contains.** `tower-firmware-vX.Y.Z.zip` carried our own
  `LICENSE` only. `just notices` now writes a second list, `firmware/THIRD-PARTY-NOTICES.md` (99 crates, Spleen,
  x25519-cm0, FastLED, Rust's core library), the release puts it into the archive, and the check fails when it is
  out of date or when a crate has a `LICENSE-*` file the list does not know. On the way: the strip's fire effect
  is FastLED's Fire2012 (MIT) and said so nowhere; it does now. The app's About page still has to show its list
  (the GUI's phases). 2027-01-01.

- **T79. No `CLAUDE.md` any more.** The eight stubs that only imported `AGENTS.md` are gone: Claude Code reads
  `AGENTS.md` by itself from 2.1.277 on, tried at the top and in a subdirectory. 2027-01-01.

- **T78. What is still carried along for the sake of the past** (the maintainer's question, D39 to D45):
  practically nothing, as the rule "no compatibility" was kept from the start. Every message and field is used by
  both ends, no old format is read or converted, nothing in the product images is there for it, so there is no
  flash to win. Texts that still spoke of earlier versions are put right; the counts that begin at v4, 3 or 7
  start again at 1 before "production" (T14). 2027-01-01.

- **T77. Nodes describe themselves** (D41). Whoever writes an app declares its properties in the app's own file
  and needs no change of `tower`: the node names its table by a fingerprint and sends it, once per firmware, to
  a host that does not have it; the host keeps it (`tables/` in the data folder). On MQTT every node names its
  table and `tables/{fingerprint}` has it as JSON (schema 8). `RADIO_TAG` covers the form of the messages alone.
  Every value and every set carries 16 bits of the fingerprint, so neither is ever read or taken by another app's
  table. About ten uplinks once; 1.7 to 2.2 KB of flash and 32 B of RAM in a node. An example of one's own app
  (`examples/taf_tally.rs`), the guide in docs/firmware/taf.md. An independent review found nine mistakes, all
  put right; on the boards an app that `tower` had never heard of had its values at the host 3 s after the
  pairing (docs/firmware/results/2027-01-01.md). On the way: `tower net status` said "0 nodes" for the first
  seconds, and two tests failed now and then when another program took their port. 2027-01-01.

- **T76. The gateway hears its nodes while a pairing window is open.** It heard only a joining node for that
  minute: in the simulator 0 of 12 clicks and 0 of 12 commands got through, now all do, on the boards too (EU 868
  46 of 46 and 46 of 46; US 915 26 of 26 and 25 of 26, where the gateway takes turns between the pairing carrier
  and the hop schedule). A registered node that asks to pair is named at the host, with what to do about it
  (`RadioStat::JoinRefused`; the TUI's panel, `tower nodes add --ota`, `refused` on `gateway/pairing`). Found
  with the getting-started guide (T75). docs/firmware/gateway.md, docs/firmware/results/2027-01-01.md.
  2027-01-01.

- **T75. Before the first release: a fault soak, a fresh review, the guide as a newcomer reads it.** Found
  and fixed, each reproduced first: on US 915 **a single forged hop beacon shut a node out** until its next
  reboot (docs/security-model.md, risk 8; `tower_net::epoch`; `rogue beacon` on the bench); **after a lost
  uplink the host showed old values for up to three minutes**, now 7 to 11 s, as what was lost goes again
  after a random 3 to 9 s, then ever later (`repeat_after_ms`), which after a power cut brings a house of six
  switches back in 5 s on EU 868 (34 before) and 28 s on US 915 (113 before); the pairing hold was missed on
  US 915 with the gateway gone and clicks waiting; one answer in 80 of two nodes at once was cut short. Also:
  the getting-started guide done step by step as it is written, `tower devices` marks ports that are not on
  USB, zbus 5.19.3 (RUSTSEC-2026-0752). Checked with the whole bench on EU 868, its radio groups on US 915 and
  some thousands of simulated networks (docs/firmware/results/2027-01-01.md). Left: T76. 2027-01-01 (the
  commit that adds `repeat_after_ms`).

- **T74. The node and the gateway simulated on the computer.** `crates/sim` compiles the firmware's own
  files for the computer, over a simulated radio chip, EEPROM, clock and button, a process per board, and
  plays random faults (docs/firmware/simulation.md; `just sim`, a dozen networks per test in `just check`,
  1500 a week in CI). It found and has a test for: on US 915 the first uplinks lost after a restart of the
  gateway, a search for the hop schedule of up to 48 s (24 now), a pairing hold that did nothing during
  that search; on both bands a pairing window that, opened right after a pairing, made the new node throw
  its key away. Known and left: about one search in fifty misses the gateway's pass, the next press finds
  it. Checked on the boards (docs/firmware/results/2027-01-01.md), which also showed the five seconds of the
  hold counted late. 2027-01-01 (the commit that adds `crates/sim`).

- **T70. A command right after a listening node's start** is confirmed within 0.8 s of the node being up,
  not after 2.9 to 5.6 s. The gateway's ACK of the node's `Info` announces the command and the command
  follows 20 ms later, which is when the node sent its full report: both were lost, every time. Told
  that a downlink waits, a listening node now listens before it sends its next uplink on EU 868 too, as
  it did on US 915. And a `set` is confirmed only once the app has applied it: of two commands in a row,
  the second was confirmed with the old value first. `hil/tests/listening.rs` restarts the node with a
  command waiting for it (docs/firmware/results/2026-12-31.md). Not changed: the 3 s of LED signature
  before every board's app starts. 2026-12-31 (2741643).

- **T69. A faster X25519**, before T67. The Core Module computes a shared secret in 202 ms, not 1175 ms,
  with hand-written Cortex-M0+ assembly in place of the compiled x25519-dalek (x25519-cm0 by Thomas
  Pornin, MIT; `crates/net/src/x25519.rs`), and a pairing over the air takes 1.6 to 1.8 s from the
  command to the named node, not 4.4 to 4.6 s. The price is 0.9 to 1.4 KB of flash (8.1 KB are free in
  `radio_thermostat`, the fullest); the calculation needs 0.65 KB of stack, not 2.4 KB. The waits of
  the pairing are cut to match (`PEER_KEX_TIME` 300 ms), so both ends need this firmware: a gateway
  or a node from before does not pair with a new one. Checked: the instructions are the original's;
  64,000 inputs equal x25519-dalek's results and 72,000 a plain reference's, in an emulator; the field
  arithmetic on inputs solved for the rare carries (`just x25519`, in CI; it finds 259 of 261 planted
  mistakes, the other two change no result); on the board the RFC 7748 vectors and the same 3,230,808
  cycles for six very unlike inputs; 12 pairings of 12. 2026-12-31 (8a2db4f).

- **T68. RAM headroom of the radio nodes**, before T67. `radio_control` and `radio_thermostat` on the r2
  have 1.0 and 1.1 KB above the 8 KB floor of stack, not 0.1 and 0.2 KB, and a pairing over the air
  takes 5.3 KB of `radio_control`'s, not 6.7 KB. The last crash's text stays where it survived the
  reset instead of in a copy; a shell reply is made a page at a time in plain functions, not in the
  task's future (the prototype's 64 B windows would have garbled a status whose numbers move
  between two runs; `system settings print` on the console 0.23 s, before 0.28 s); the node's start
  is polled in a stack frame of its own. It gave 3.7 KB and 2.4 KB
  of flash back, too. On the r2 board: pairing, sets, the remote shell, the strip, the thermostat's
  program over the radio, the crash record after a panic and a watchdog reset. Not tried, for the day it
  is needed: `Net`'s LBT + AFA state in one place with the hop schedule's (136 B), the board's parts,
  stored twice in the main task (64 B); the LCD on the r1's thermostat, which now has 2.0 KB above the
  floor. 2026-12-31 (b9c9263).

- **T67. The node keys are renewed** (D37): a stolen key no longer opens the traffic recorded before the
  last renewal. The gateway and the node run the pairing's X25519 agreement again under the key they
  have (`tower_net::renewal`; docs/firmware/radio.md, *Key renewal*), by itself once a key is 30 days of
  the gateway's running time old (its setting `key-renewal`), and on request: `tower nodes renew-key`,
  TOWER Playground, MCP, the MQTT API's `renew_key` (schema 7). A renewal is offered, never demanded: a
  node that was off for a year comes back under the key it has. The gateway keeps both keys until the
  node has proved the new one, so a power cut anywhere leaves two ends that understand each other; the
  old key is erased from both EEPROMs. Checked: a model of both ends through every order of power cuts,
  failed writes, lost frames and reboots; an independent review, seven mistakes fixed, one limit now in
  docs/security-model.md; on two r2 boards, EU 868 and US 915, with resets at random moments
  (docs/firmware/results/2026-12-31.md); the HIL groups `listening` and `sleeping` do a renewal each.
  The price: 5.1 to 5.8 KB of flash in a node (2.8 KB are left in `radio_thermostat`) and 9.9 KB in the
  gateway, 160 and 720 B of static RAM. The registry has a new format: a gateway from before has to be
  wiped and its nodes paired again. 2026-12-31 (e2a9895, eafa843).

- **T66. Flashing over the USB bridge takes half the time**: 48 s, not 95 s, for `radio_gateway`, 54 s,
  not 108 s, for `radio_climate` (macOS, both r2 boards, written and read back). The bootloader's
  one-byte answers waited in the FTDI bridge for its latency timer (16 ms); `flash::flash` shortens it
  and puts it back however the flash ends (`crates/flasher/src/latency.rs`, docs/flasher.md), for
  `tower flash`, TOWER Playground and the bench alike. Within the makers' limits: 2 ms on macOS, the
  shortest FTDI documents; 1 ms on Linux, the kernel's one setting for a normal user. A higher baud
  rate, the task's other idea, is dropped: 115200 is the most ST documents. Checked on the boards: the
  timer is at 16 ms after a flash; after Ctrl-C it stays at 2 ms and the next flash puts it back. The
  Linux side is compiled and its tests run there, but no board was flashed from Linux; Windows is as
  before (a setting of FTDI's driver, for an administrator). 2026-12-31 (61a6970).
- **T65. A page for somebody who just got a kit**
  ([docs/getting-started.md](docs/getting-started.md)): install, flash, pair, look, use the values
  elsewhere, and what to do when something does not work. Followed step by step on real boards and
  on the simulated network. 2026-12-31 (f5a6406, ef63e64).

- **T64. A node's values from the command line**: `tower nodes values`, `set` (checked by the
  bridge's own tables, done when the node reports the value) and `watch` (`--json`, `--csv`). Two
  older faults fixed on the way: `tower nodes shell --no-wait` sent nothing, and a long `--timeout`
  was also how long a missing gateway was waited for. The night's soak was driven with them.
  2026-12-31 (4b252c6, 6e492ed, ef63e64).

- **T63. An attacker on the bench** (layer 5 of docs/test-strategy.md): a third board with
  `firmware/examples/net_rogue.rs` records, replays, forges, makes noise, asks to pair in a node's
  name and makes up acknowledgements, against the product firmware (`hil/tests/rogue.rs`, the
  optional board `[rogue]`). Everything it sent was refused, but for one gap, fixed: a node removed
  and added again under the same key accepted up to 32 recorded frames once more. Also fixed: a
  `set` could stay unconfirmed for up to 15 min after a node had lost reports. 2026-12-31 (511060d,
  456d2ab, ef63e64; docs/firmware/results/2026-12-31.md).

- **T62. The network's security kernels under a fuzzer** (`fuzz/fuzz_targets/net_kernels.rs`, the
  sixth target): the TX counter, the replay lanes and the pairing handshake under any order of
  traffic, reboots, power cuts and failed writes. It found two faults, both fixed with a test in
  `crates/net`: a receiver stored a sender's last counter only at every 32nd accept *of a boot*, so
  one that restarted more often never stored it and every frame since could be replayed (now the
  first accept of a boot is stored too); and after a failed watermark write at boot, a key's
  counter floor just above the old watermark counted as stored, so the boot after it could repeat
  that key's nonces (`TxCounter::lock`). 2026-12-30 (456d2ab).

- **T61. The radio tests on two Core Modules, before and after**: the bench runs without a dongle
  (`core_module = true`, `TOWER_HIL_FIXTURE`). All 22 tests passed on 3fcb725 and on the night's
  firmware; US 915 `listening`, `sleeping` and `gateway` too. Retries spread wider: of two equal
  nodes that send at once 100 of 100 frames arrive, 74 before (`tower_radio::retry_backoff_ms`, the
  example `net_collide`). An independent review of the radio code: eight findings, all fixed, the
  worst a counter watermark whose failed EEPROM write went unnoticed. A soak of 3.8 h, the second
  half with the attacker of T63: no event lost, no reset. 2026-12-31 (c0cd5e9, 6e9037f, 456d2ab,
  7e3e3aa, ef63e64; docs/firmware/results/2026-12-31.md).

- **T60. The terminal interface: clearer and better looking**: the console and the gateway's screen
  are new, from one module (`cli/src/ui/`): nodes as a table, a guided pairing, a selected node's
  values with their course, changed in place, help and a key bar everywhere (docs/cli/tui.md, its
  pictures drawn by the tests). `tower` asks which board when several are connected; `tower devices
  --ask` says what each runs; grouped `--help`, `tower completion`, `help` on every board. What
  an independent review and two first tries by agents that had not seen the screens found is fixed,
  with a test each. The manuals are held to the program (`cli/src/manuals.rs`). 2026-12-31
  (6e9037f, 456d2ab, 6e492ed, 3f634db).

- **T59. The pairing without the code** (D36): the 6-digit code and the commitment round that only
  served it are gone; pairing v4 is the X25519 agreement in three frames, with both keys confirmed.
  The firmware, the hosts, the MQTT API, the MCP server, TOWER Playground and the docs with it. An
  independent review found the exchange clean and four things around it, fixed; the worst, older
  than the change: a re-pairing that failed reopened the replay window of the key it fell back to
  (`Net::try_peer_key`). 2026-12-31 (c0cd5e9, 456d2ab).

- **T58. Every package at its latest version, the round of 2026-12-30** (a round of T26): the three
  Cargo lockfiles, OpenSSL 4.1.1, Rust 1.101.0, npm with TypeScript 7.1 and playwright-core 1.66,
  the pinned Actions, `just` and `cargo-audit` in CI. The schema tags did not move. Held, each with
  its reason: postcard 1.1.3 (the maintainer's answer of 2026-12-11; 1.2.0 would fit the flash and
  RAM budgets now, to ask again), axum 0.7 (rumqttd's), `embassy-sync` 0.9, `embassy-usb` 0.7 and
  `synopsys-otg` 0.5 (embassy-stm32 0.6.0 needs them), `generic-array` 0.14 (the RustCrypto line in
  use), `target-lexicon` (a build dependency's), `@types/node` 24 (the app's Node floor).
  2026-12-30 (5b37ae8).

- **T57. Pairing with one 5 s hold of the button** (D35): the maintainer could not pair the motion
  node over the air from TOWER Playground with the power-up gesture of T20, which had been tested
  with simulated presses only. A node that is not paired, or whose gateway does not answer, now
  pairs on a 5 s hold at any time (the LED blinks fast, the release does not matter, a 2 s flash
  when paired); a paired node's power-up gesture pairs when released from 5 s to 15 s, its factory
  reset is unchanged. The app shows three steps and two hints (en, cs), `tower`, the MCP tool and
  the docs say the same. On the way: the X of the app's pairing panel closes it after a join too,
  and the same node paired again shows its new code. Simulated on an r2 and the r1, then the
  maintainer paired the r1 by hand from the app's text (docs/firmware/results/2026-12-30.md).
  2026-12-30.
- **T55. A .deb package of TOWER Playground next to the AppImage** (issue #43): started directly,
  the AppImage installs nothing, so GNOME on Wayland finds no desktop file for the window's app id
  `tower-gui` and shows a gear in the dock. The Linux job of `build-gui.yml` now bundles a .deb
  beside the AppImage (ubuntu-22.04, so the same glibc floor), which installs the desktop file and
  the icons; `release.yml` expects, attests and lists it as `tower-gui-vX.Y.Z-linux-amd64.deb`
  (Debian's name for the architecture). `libudev1` is among its dependencies, as the serial ports
  are found through it. By hand on Ubuntu (GNOME on Wayland, a virtual machine): installed, the
  TOWER icon in the dock, a Core Module paired with the Radio Dongle, the menu entry gone after
  the removal. Integrating the AppImage itself at its first start, the issue's other option,
  stays out. 2026-12-30 (751a92f).

- **T52. A generated API token is saved** (issue #34, from the review of PR #31): validation
  generates a token when the file has none (or a short one), but the service saved the file only
  on the first run or after a broken file, so a file with `"token": ""` got a new token at every
  start and would lock the API's clients out. `Settings::load` now says what it found
  (`Found::FirstRun`, `AsIs`, `Normalized`, `Problem`), `Normalized` when validation changed what
  the file holds, and the service saves whenever the file does not hold what it runs with
  (`Loaded::needs_save`). Tests: a unit test (validated, saved, then loaded as it is) and a
  service started twice on a file without a token keeps the same one. 2026-12-18 (the commit
  with this entry).

- **T49. `just gui <recipe>`: the app's recipes in `gui/justfile`**: the app got the layout of
  the firmware and the HIL harness; its recipes moved from the root (`gui-install`, `gui-check`,
  `gui-dev`, `gui-firmware`, `gui-build`) into `gui/justfile`, reached through a `gui *args`
  forwarder like `fw` and `hil` (`just gui check`; inside `gui/` plain `just check`). A forwarder,
  not a `just` module: inside a module `justfile_directory()` is the root's, which would move the
  firmware's `--remap-path-prefix` flags, and `just fw::flash` would be a second spelling. The one
  change of behaviour: `npm run tauri` in place of `npx tauri`, which without `node_modules`
  fetched the unrelated `tauri` package from the registry; `dev` takes extra args like `build`.
  Every caller of the old names updated. 2026-12-16 (the commit with this entry).

- **T48. One task list; the standalone GUI plan retired**: the GUI's work now comes as tasks
  from Hynek, so the plan written before the GUI code no longer leads it. `docs/architecture.md`
  removed (the maintainer keeps a copy outside the repository; the signing secrets it listed moved
  into `release.yml`'s header); `gui/TASKS.md` merged here, as little planning is expected for the
  GUI: GT1 to GT8 are T40 to T47, GD1 to GD6 are D29 to D34, each keeping its old number in its
  title, as tools outside the repository cite them; every reference updated (AGENTS.md files,
  READMEs, docs, code comments). `docs/gui/design.md` stays. 2026-12-15 (the commit with this
  entry).

- **T40. The service skeleton (GT1)** (`crates/hub`, `tower-hub`): the data folder's lock and
  `settings.json`; `topics::classify_published` in `tower-mqtt`, held against the MQTT API
  page's topic table by the contract test; a `Device` seam under `tower_mqtt::Gateway`
  (`Gateway::start_on`, `broker_addr`, the broker identity's password) and the simulated dongle
  (`simulate::FakeDongle`, one node per standard kind, `Pace::DEMO` / `FAST`); the service
  (`Service::start` / `rpc` / `save_settings` / `shutdown`, the hub thread as the state's one
  writer, the `Observer` and `Silent`), the supervisor of the local gateway (Searching, Refused,
  Busy, Lost with their retry rules; no restart, as a started gateway cannot be stopped, so its
  settings apply at the next start), the MQTT link reading `{prefix}#`, RPC over `gateway/cmd`.
  The end-to-end test runs the simulated network in a temporary data folder in about 2 s. The
  MQTT message ring moved to T42 (the maintainer). `just check` green (1118 tests). Not yet run
  on a real dongle: T41's bench. Done 2026-12-14 (67f5550, a94858e, def5748, 2cec43d, and the
  docs commit after them).

- **T39. `node status` right after a reset said "not paired"**: the shell answered before the app
  had started the node, which is what fills the address and the gateway in. The command now
  reads both from the store until then and says `starting` for the kind (`addr 0xeebe30c3,
  starting, gateway 0x4ebb5a77`). On the way: `exec --reset` failed with "Broken pipe" on a Core
  Module r1, whose console is the chip's own USB and goes away in a reset; `tower` now waits for
  the port to come back and opens it again (`tower_host::port`). Three runs of three on the r1,
  1.3 to 2.4 s each; the sleeping group of the bench checks it on an r2. 2026-12-30
  (456d2ab).

- **T37. The host bridge as libraries** (`crates/host`, `crates/mqtt`, `crates/rules`): the CLI
  was a binary only, so the console's host side (`port`, `session`, `mgmt`, `term`, and a new
  `paths` for the data folder `com.hardwario.tower`, where the shell history moved) became
  `tower-host`, and the bridge (engine, threads, embedded broker and TLS front end, topics and
  payloads, cable pairing, RPC client) `tower-mqtt`, with `Gateway::start` and a typed `Refusal`
  in place of `gateway::run`; `tower-rules` is a skeleton (the rule data, the engine's
  plumbing, the `Rule` trait; data rules act from T45). The libraries never print: their
  notices are tracing events the CLI writes as the old `[tower]` lines, in the old order (the
  design's `Started.notes` would have reordered them). The CLI's output, exit codes,
  `tests/cli.rs` and TUI snapshots are unchanged; the MQTT contract test runs in `tower-mqtt`;
  the rustdoc gate allows public docs to link private items. Bench: stderr identical to the
  installed `tower` on seven paths; a Radio Dongle and two `radio_button` Core Modules (one
  reflashed from `radio_gateway`, re-paired by cable) carried button and tilt events and a
  remote shell command each way. `just check` green after each step. 2026-12-10 (da7ef45,
  2131db7; the `tower-rules` skeleton with this entry).

- **T35. Every thermometer of a climate node on MQTT** (D17, D19): the thermometers are a group of
  their own, a level per source (`temperature/system` in every kind; `temperature/climate`,
  `/hygrometer`, `/barometer`, `/co2` in `radio_climate`, each while its sensor is fitted, with no
  setting), and the plain `temperature` is gone. A `State` name may be `group/member`; a report
  holds ten values, so the nine states of a full climate node are one uplink with the heartbeat;
  `payload::SCHEMA` 5, the radio tag 0x0e89 (cb3b25c, pushed 2026-11-14). On the bench with the
  Climate, CO2 and Relay Modules: every value on MQTT, the nine in one uplink, both tests of the
  HIL modules group (docs/firmware/results/2026-12-30.md). Done 2026-12-30.

- **T34. The relays by their kind: `power-relay` and `signal-relay`** (the maintainer's answer
  to D16): the Power Module's relay was `relay` and the Relay Module's `relay-module`. The
  property names and their id constants (`control::POWER_RELAY`, `control::SIGNAL_RELAY`; the
  ids are unchanged), the node's log lines (`control: power-relay on`, `control: signal-relay
  on`), the bridge's tests, the MQTT contract test and seven TUI frames, the two HIL groups and
  the docs follow; `relay-boot` keeps its name (it is for both). The radio tag moves (0x4cf2 to
  0xbc0f): the CLI reinstalled, both bench boards reflashed. `just check` green; bench: the
  modules HIL group passed with the new lines (315 s). 2026-11-10 (5bc0220).

- **T33. A board that was the gateway loses its node pairing**: `radio_gateway` stamped its
  registry marker on the local that holds a node's provisioning, and its buckets lay on the
  thermostat's records. The gateway has locals of its own now (`0x80`, `0x81..=0x86`; the table
  in docs/firmware/taf.md, with `lcd_games`' scores, which it did not list), and both firmwares ask
  one rule, `storage::radio_keys_stored`, whether a lost TX watermark must lock TX: each looked
  for its own keys only. On the bench both ways: a paired node came back paired and reporting, a
  gateway kept its node (docs/firmware/results/2026-12-30.md). No migration: a gateway's registry
  from before reads empty. Done 2026-12-30.

- **T30. Sets beyond the gateway's queue were dropped without a word**: the gateway holds two
  commands per node (four in all); the bridge logged every `set` as queued and said nothing when
  the gateway refused the third as full. Found setting the climate node's seven settings at
  once: two arrived. A refused `set` now waits in the bridge (one per property, the newest
  value, in the order asked for; counted in the node's `queued`) and follows as the node takes
  the queued ones; a refusal of another kind, and a refused time sync or `Describe`, is logged.
  Bench: seven sets at once, two queued and five waiting, all seven delivered within 8 s of the
  sleeping node's next uplink. 2026-11-10.

- **T29. CO2 Module for `radio_climate`**: `tower::sc16is740`, the LP8's frames in
  `tower-modules`, `tower::co2_module` (the capacitor charged for a minute at first and 5 s
  before each further measurement, the sensor powered for the 0.6 s of one, the UART bridge
  asleep in between; the sensor state carried in RAM, a baseline correction every 8 days),
  `co2`, `co2-delta` and `co2-period` in the `climate` kind. Bench: 695 to 721 ppm in a closed
  room, the first value 67 s after boot, no failed measurement. Left open: T31. 2026-11-10.

- **T28. `tower` 1.2.0** (D7): `cli/Cargo.toml`, `Cargo.lock` and AGENTS.md at 1.2.0; the tag
  `cli-v1.2.0` goes on this commit once its CI run finished green, and `release-cli.yml`
  publishes the binaries and the firmware zip from it. 2026-11-09.

- **T27. One spelling for a bool setting**: the shell printed a stored bool as `true` / `false`
  and an unset one as its default's text, `on` / `off` in the taf tables, so `led = on` became
  `led = true` after any `set`. It now prints `on` / `off` for a stored bool, for an unset one
  whatever spelling its table's default uses, and for the `default` in `get`; a menu's write and
  TAB completion follow, `set` accepts `true`, `on`, `1` and their opposites as before (MQTT
  carries JSON, `true` / `false`, unchanged). The examples' defaults and console.md say `on` /
  `off`; `hil/tests/sleeping.rs` expects `off`. Bench (r2): `get` the same before and after a
  `set`, `set led false` shown as `off`; the HIL sleeping group passed again; about 90 B of flash
  per app (docs/firmware/results/2026-11-09.md). 2026-11-09.

- **T25. Dry run of the CLI release** (D7): `release-cli.yml` run by hand on `main` (0ec5ca8,
  run 42694611103): the checks, the six CLI builds and the firmware build green, the tag gate
  and the publish job skipped, nothing published. The firmware zip holds the gateway, the five
  node apps (`radio_thermostat` 192224 B, from `release-z`) and `blinky`, with the README and
  the LICENSE. 2026-11-09.

- **T24. The embassy-stm32 EEPROM error-flag bug, upstream** (D6): no issue filed, upstream has
  fixed it. 0.6.0 (the newest release, what the firmware builds on) has the bug as described: its
  `eeprom_write_*` return on the error before `clear_all_err`, and `unlock` clears nothing.
  embassy's `main` (fd1ad3d) does not: the unified flash driver (embassy-rs/embassy#7307, merged
  2026-10-20, commit 290c65b) writes the EEPROM through `flash/v3.rs` `eeprom_write`, which
  clears the error flags before every program and again after it, whatever its result. Not in a
  release yet; storage.rs and docs/firmware/storage.md say to drop our clearing with the first
  one that carries it (the API changes there too: `Flash::new_blocking` takes a `Config`, the
  `Error` variants are renamed). 2026-11-09.

- **T23. The bridge knows node kinds across its own restart** (D5 (a)): a stable `id` per kind
  in `props.rs` (`0` = unknown; pinned by test, not in the radio tag: no node sends one),
  `NodeEntry.kind` and `NodeUpdate.kind` (console tag 0x1fc6 to 0x2c25, radio tag unchanged), a
  kind byte in the gateway's registry records (`FORMAT` 2), stored by the bridge when a node's
  `NodeInfo` names another kind and read back with the node list at start. Bench: the gateway's
  three keys moved across the format change (exported with their floors, the gateway reflashed
  and wiped, `node_add` with `tx_floor` + 4096), both connected nodes heard and their kinds
  stored; after a bridge restart the list showed both kinds before any `NodeInfo`, and a `set`
  sent a second later was queued for both, delivered and confirmed by each node's report
  (control at once, r2 with its next heartbeat; docs/firmware/results/2026-11-09.md).
  `btn-r1` (r1, unplugged) is registered and gets its kind at its next wake. 2026-11-09.

- **T21. A reboot command for the gateway** (D8): the `reboot` RPC, the bridge pulses the
  dongle's reset line through the port it holds (no firmware or wire change, works on a wedged
  gateway); `tower net reboot` waits for the new session. Bench: back within a second, the resync
  logged, no event published twice under traffic (T9's replay check). 2026-11-09.

- **T20. The Core button the same in every node app; pairing and factory reset at power-up**
  (D12 (a), D13 (a)): the gestures common and reported by the runtime, the power-up gesture
  (press within 3 s of the boot flash: 10 s pairs, 20 s resets, 25 s stuck), the old gestures
  gone. Bench: a click from every node; on the motion board 7 s (nothing), 27 s (stuck at 25 s),
  12 s (pairing), 22 s (factory reset, then paired again with the gesture: SAS 215391 on both
  ends); the stage timer bug it found fixed. 2026-11-09.

- **T19. A lost `Info` is resent only with the next heartbeat**: an undelivered `Info` (a
  heartbeat's or a `Describe`'s) is retried 30 s later, doubling, never later than the heartbeat.
  Bench: the gateway held in its ROM bootloader while the motion and r1 thermostat nodes booted
  (both boot `Info`s lost), released after 12 s: both retried 30 s later, the restarted bridge
  knew both kinds 32 s after boot and the thermostat synced its time. 2026-11-09.

- **T18. Flash headroom**: 5.7 KB back in every app (no checked `str` slices: their panic linked
  the Unicode tables), `opt-level = "z"` measured and rejected (strip underruns), free flash and a
  2 KB warning in `just fw ci`: `radio_control` (r2) 6.3 KB, `radio_thermostat` (r1) 5.6 KB.
  2026-11-09.

- **T17. Thermometer and accelerometer in the taf runtime, for every node app**: `tilt` and
  `accel` common, the runtime's sensor task, `accel` applied at once. Bench (motion, control, r1
  thermostat): armed at boot, temperature on MQTT, an `accel` set re-armed in 70 ms, a tilt of
  each board on MQTT (the face, 10 s apart), stack peaks 5.2 KB on each. Flash headroom: T18; a
  lost boot `Info` found on the way: T19. 2026-11-09, 4d976ed.

- **T16. Repository topology; domain documentation into `docs/`** (D9, D10, D11): the docs
  moved to `docs/` by component with every reference rewritten, the nested `AGENTS.md` trimmed
  to their rules, short component READMEs. 2026-11-09, 102ff61 and the short READMEs after it.

- **T7. HIL: OTA pairing of a taf node and a sleeping-node `set`**: the group
  `hil/tests/sleeping.rs` (the Dongle with `radio_gateway`, the Core with `radio_button`, no
  bridge) and `Console::mgmt_send` / `mgmt_reply` for a request that answers late. It pairs over
  the air without hands (`PairingOpen` on the gateway, `JoinOpen` on the node, the gesture's
  pairing with its commit round): both ends name each other with one SAS, the node is registered
  sleeping and unnamed, its `Info` arrives under the new key. Then a `set` (`led` off) queued
  while the node sleeps: held on the gateway, not sent before the node's own next uplink,
  delivered in its window and confirmed by the settings report. The bound is not one
  `report-period` (a sample goes up only when its value moved) but the node's longest silence:
  a value is sent again once its last send is a `heartbeat` old, looked at every
  `report-period`; the test runs the node at 60 s + 5 s and allows 75 s. Bench: paired in 4.4 s,
  the set delivered 48.5 s after it was queued and confirmed at 49.6 s, twice; the bench restored
  (docs/firmware/results/2026-11-09.md). Found on the way: T27. 2026-11-09.

- **T6. Relay Module for `radio_control`** (D16): `tower::relay_module` (the latching relay's
  H-bridge on a TCA9534A: a 20 ms coil pulse per switch, the coil released whatever the bus
  does, the LEDs dark unless asked for, nothing drawn between switches), `relay-module` in the
  `control` kind. The app finds the module at start and every 10 s while it is missing, pulses
  it to `relay-boot`, switches it with the click and from MQTT. Bench: found and set at boot,
  four clicks (42 ms from the click to the switch), `set/relay-module` confirmed within a
  second, stack peak 5.3 KB of 8.2 KB; 2.8 KB of flash left on the r2 (was 5.4 KB) and 24 B
  above the RAM floor, after the first version failed both. Left open: T31. 2026-11-10.

- **T5. Climate Module sensors for `radio_climate`** (D15, D17): the new crate `crates/modules`
  (`tower-modules`: conversions, checksums, frames, pin patterns; 25 host tests), the part
  drivers `tower::sht20`, `sht30`, `opt3001`, `mpl3115a2` and `tower::climate_module` over them
  (every part one-shot and asleep between rounds, the module's TMP112 shut down), `humidity`,
  `illuminance`, `pressure` and a delta setting for each in the `climate` kind. The runtime got
  `taf::report_delta`, `taf::forget` and `taf::round` (the app's sensors in the runtime's
  sampling round: one uplink per round). `i2cscan` finds every part now and names it; the HIL
  group `hil/tests/modules.rs` needs the Core alone (`bench_or_fail_core`). Bench: every value
  on the console and on MQTT, one uplink per round, `sensors: none` on a board without the
  module, stack peak 5.3 KB of 10.0 KB (docs/firmware/results/2026-11-10.md,
  docs/firmware/modules.md). Left open: T31. 2026-11-10.

- **T3. Listening node on US 915**: `radio_control` follows the gateway's hop schedule all the
  time (`Net::fhss_node_listen`: receive slices on the current slot's channel, placed around the
  time the gateway sends at, `tower_net::slot`; a hop with every slot; the rendezvous scan when
  the schedule is lost), and the gateway sends a listening node's downlink in the current slot,
  125 ms in, unless an uplink took the slot. The class of a node is marked on its queue items
  (no registry lookup per loop turn). The refusal of `us915` for a listening kind is gone. The
  bench then showed the node losing the schedule about once in forty downlinks: a beacon's
  receive time, stamped late under an EEPROM write, moved the slot clock late for good. Fixed
  in the tracking of every hopping node (`tower_net::epoch::tracked_boundary_ms`). Bench (the
  r1 as the gateway, no Dongle): OTA pairing on `us915` with one SAS on the node, the gateway
  and the CLI, the schedule locked 57 s later (40 s after a boot); 200 of 200 sets from MQTT
  confirmed, median 0.63 s, the slowest 1.4 s (budget 2.5 s); all 80 channels used, the busiest
  7 % above the mean airtime; EU 868 and the sleeping class on both bands checked again
  (docs/firmware/results/2026-11-10.md). Not run: `hil/tests/listening.rs` on `us915` (it
  needs the Dongle), a real LED strip on the node (T31). 2026-11-10.

- **T2. LCD thermostat**: `tower-hmi` canvas windows (bands; a host test checks bands against a
  frame in every rotation), `tower::lcd` page mode (`init_paged`, `Lcd<Paged>::show`, buttons
  only, band signatures, the frame linked only in frame mode, `lcd::probe`), the thermostat's
  screen (temperature, setpoint by the buttons, mode, clock, flame, a menu with mode, pairing,
  info, factory reset) in the regulator task, `taf::factory_reset` / `addr` / `gateway`,
  `Week::encode` / `decode` (no serde, 2.2 KB), `Override::until`; the thermostat built at
  `opt-level = "z"` (D14; `release-z`, the justfile's `z_apps`), r2 only (the r1 stays headless).
  Bench (LCD Module on the PIR board r2, now `radio_thermostat` "r2"): every page by `lcd dump`,
  setpoint by the buttons on MQTT, a mode set from MQTT on the screen, a remote `thermostat point`
  stored and read back, OTA pairing from the menu (SAS on both ends), stack peak 7.1 KB of 8.3 KB,
  4.5 KB of flash free; the strip at "s" unchanged (timings as before, 0 underruns). 2026-11-09.

- **T1. Merge TODO.md and firmware/TODO.md into TASKS.md**, with the session rule in AGENTS.md.
  2026-11-09, 2a5bfa1.
