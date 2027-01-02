# taf: the TOWER Application Framework

taf is what every standard TOWER radio app is built on, so an app is its business logic and
nothing else: it declares its **properties**, runs a task that measures or switches something,
and leaves the radio, pairing, the console, settings, reports, the remote shell and the clock
to the runtime. Every taf app therefore behaves the same over USB, over the radio and over MQTT.

Three layers:

| Layer | Where | What |
|-------|-------|------|
| The property schema | `crates/protocol/src/props.rs`, `table.rs` (`tower_protocol::props`, `table`) | What a property table is: the contract between node and host. The common properties and the standard apps' tables are there; an app of one's own has its table in its own source file, and the node tells it to the host (*A node describes itself*) |
| The kernels | `crates/taf` (`tower-taf`, `no_std`, host-tested) | Report policy, wall clock, weekly program, thermostat demand |
| The runtime | `src/taf/` (`tower::taf`) | Radio, pairing, settings, reports, downlinks, remote shell, time sync, watchdog |

The MQTT side of the same properties (topics, payloads, the kinds' tables) is
[`docs/cli/mqtt-api.md`](../cli/mqtt-api.md), *Node properties*.

## The apps

| App | Kind | Class | Hardware | What it does |
|-----|------|-------|----------|--------------|
| `radio_button` | `button` | sleeping | Core Module | The common properties only: the Core button's gestures, the Core Module's temperature, tilt |
| `radio_climate` | `climate` | sleeping | Core Module, with or without a Climate Module, a CO2 Module, a VOC-LP Tag (r2: + LCD Module) | The Climate Module's temperature (`temperature/climate`), humidity, illuminance and pressure with every round, CO2 every `co2-period`, volatile organic compounds, and the other sensors' own temperatures; each only while its sensor is fitted ([modules.md](modules.md)). A screen with the LCD Module (r2) |
| `radio_motion` | `motion` | sleeping | Core Module, with or without a PIR Module | Motion events with a holdoff, PIR sensitivity; how strongly the board shakes (`vibration`), which needs no module |
| `radio_sensor` | `sensor` | sleeping | Core Module + Sensor Module | What comes on a cable, a role for each terminal: pulses of a meter, a contact, a flood detector; a Soil Sensor and up to three DS18B20 thermometers on 1-Wire ([modules.md](modules.md)) |
| `radio_actuator` | `actuator` | listening | Core Module r2 + Power Module + LED strip, and/or a Relay Module | The relay (P0), the strip (every `led_strip` effect) and the Relay Module's latching relay (while it is fitted) |
| `radio_thermostat` | `thermostat` | sleeping | Core Module (r2: + LCD Module) | Setpoint, mode, weekly program, heating demand; a screen with the LCD Module (r2), headless without it and on the r1 (see *RAM*) |

Every one of them also has the common sensors (*Sensors* in the contract below). `radio_actuator` does not fit a
Core Module r1's flash (its USB console's code): the r1 build is a stub that says so. The others
build for both boards.

## The standard app contract

What every taf app does, so a user meets the same device whatever it measures:

- **Boot**: the SDK's boot banner, then (when paired) an `Info` uplink (firmware name and version,
  the radio class, whether it wants the time) and a full report: the **round**. A listening node
  begins it at a random moment within 3 s (on US 915 after it found the hop schedule), as when the
  mains comes back every one of them starts at the same moment.
- **After any lost uplink the round goes again**, whole, after a random 3 to 9 s, then 9 to 27 s,
  27 to 81 s and so on, never later than the heartbeat (`tower_radio::repeat_after_ms`), until one
  arrives whole. A lost event does not come back, but what it changed is in the round. So the host
  does not show the old state of a relay for long, a thermostat gets its time, and nodes that lost
  their frames to each other do not meet again. Simulated, a gateway and six switches that start
  together, 48 times: on EU 868 the host has everything of a node after 5 s in the middle and 37 s
  at worst, on US 915, the search for the hop schedule included, after 28 s and 108 s. (With a
  fixed wait of 30 s: 34 s and 113 s in the middle, and some nodes were not heard within 200 s.)
  With 16 switches, the most a gateway takes: 12 s and 69 s in the middle.
- **Reports**: the app reports values; the runtime sends what is news (any change, or for the
  temperature a change of `temperature-delta`), batched into one uplink, and everything again every
  `heartbeat` (with an `Info`), settings included. After an undelivered uplink the periodic
  reports wait (`sample-period` doubled per miss in a row, at most the heartbeat), so a node whose
  gateway is gone does not spend an uplink every period; a delivery, a downlink, a button press or a
  new pairing ends it.
- **The Core button**: every gesture (press, release, click, hold) is a `button` event when its
  setting is on (`report-press` and `report-release` off, `report-click` and `report-hold` on by default;
  `hold-time` and `click-timeout` tune the recognition), answered on the LED when `led` is on (a pulse, a double
  blink for a click, a long flash for a hold). An app that acts on the button itself
  (`radio_actuator`) gets every gesture too (`taf::next_button()`).
- **Pairing, the 5 s hold**: hold the Core button (BOOT on a Core Module r1) for 5 s, at any time.
  The LED starts blinking fast: the node looks for a gateway whose window is open (`tower nodes
  add`), for up to a minute. When the button is released does not matter. The LED stays on
  for 2 s when the node is paired. The hold pairs a node that
  is not paired, or whose gateway did not answer its last uplink (it forgot the node, or is
  gone); on a node whose gateway answers, a 5 s hold is an ordinary hold. The press is reported
  like any other (`press`, `hold`, `release`), and the uplink of its own `hold` event, 1 s in, is
  what asks the gateway: with the `report-hold` setting off, a node whose gateway forgot it needs a
  click first. On US 915 such a node looks for the hop schedule meanwhile, which the hold ends, so
  the LED blinks fast after the same 5 s. A paired node keeps its pairing unless the new one
  commits, and a gateway refuses a node it still has registered (`tower nodes remove` it first).
- **The power-up gesture of a paired node** (to move it from a gateway that still answers, or to
  reset it): the LED flashes once when the runtime is up, and a press within 3 s of it, held,
  runs the gesture: from 5 s the LED blinks (released now: over-the-air pairing), at 15 s it
  blinks fast (released now: nothing), at 20 s it goes off (released within 5 s: factory reset),
  past 25 s the button counts as stuck and is ignored until released. Its own press, hold and
  release are not events. The factory reset erases every key and setting (`system eeprom wipe`)
  and reboots; a node that is not paired has no such gesture, only the command. The gesture
  cannot start *during* power-up: the button is the BOOT button, and held while the power comes
  on it starts the ROM bootloader.
- **Unpaired**, the node shows its LED cue for 180 s after boot. Cable provisioning over USB
  (`tower nodes add --cable`) and `node pair` (USB console) work for every app.
- **An app whose LCD Module takes the Core button** (`radio_thermostat` with the module: the
  module's buttons share the Core button's line, so its driver reads all three): the Core button's
  gestures are the screen's input, not `button` events, and pairing and the factory reset are the menu's
  *Pair* and *Reset* (`taf::request_pairing`, `taf::factory_reset`). The screen follows every
  pairing, whoever started it (`taf::pairing`): "pairing" while the node looks for a window, then
  "paired" or "pairing failed".
- **USB console**: logs, the shell and the management channel, always. Every app has
  `node status` (the address, the kind, the gateway and how many uplinks in a row it left
  unanswered, the clock), `node pair` (console only) and `button simulate <ms>` (console only: a press of
  that length, for tests without hands; where a module owns the Core button it refuses and names
  the module's own command, `lcd press core <ms>`).
- **Sensors**: every node reports the Core Module's temperature (`temperature/system`, sampled every `sample-period`) and raises a `tilt` event when the board moves (the face up after it settled,
  1 to 6, or 0 while moving; at most one uplink per 10 s, the latest face coalesced). `tilt-sensitivity`
  (`off`, `low`, `medium`, `high`; default `medium`) is the threshold and takes effect at once;
  `off` powers the accelerometer down. The runtime owns both chips: `taf_base!` hands it the
  TMP112's bus and the accelerometer's interrupt line, and an app that works with the temperature
  reads the runtime's (`taf::temperature()`). No node has a plain `temperature`: every
  thermometer is a member of the group `temperature/`, named for where it sits (the Climate
  Module's is `temperature/climate`, reported by `radio_climate`), so a name never changes
  its sensor with the modules fitted. A thermometer that does not answer is read again after 20 s;
  after three failures in a row there is no temperature until it answers: it leaves the reports, and
  an app that acts on it is told (`radio_thermostat` ends its heating demand).
- **Settings**: the common ones (`heartbeat`, `sample-period`, `temperature-delta`, `led`, `band`,
  `tilt-sensitivity`, `report-press`, `report-release`, `report-click`, `report-hold`, `hold-time`,
  `click-timeout`) plus the kind's, in `system settings` like any SDK setting, derived from the
  property table (no hand-written setting list, no key collisions). A setting other than `band` can be set over the radio too; `band`, where the node looks for a gateway when it pairs over the air, is console only (a pairing over the cable sets it, too). A change holds
  from the moment it is made, also of a period that runs (a shorter one does not wait for the old one to end).
- **Downlinks**: `Set` (a control or a setting; a setting is stored before the app hears of it),
  `Time`, `Describe` (the bridge asks a node whose description or values it does not have yet), `Table` (the bridge asks for the
  property table, *A node describes itself*) and remote shell lines. Every
  set is confirmed by a report, also one that changed nothing; the report of a control waits until
  the app has applied the set (it asks for the next one, `taf::next_change`), so that it carries the new
  value.
- **Classes**: a **sleeping** node wakes the radio only to send, and hears its downlinks in the
  second after each uplink; a **listening** node (mains powered) keeps receiving in 50 ms slices,
  and the gateway sends it a queued command at once. When the ACK of an uplink announces one, the
  node takes that before it sends more. On US915 one fixed channel at full power is not allowed
  (FCC §15.247), so a listening node follows its gateway's hop schedule all the time, receiving
  on each slot's channel, and the gateway sends the command in the current slot
  (`docs/firmware/radio.md`, *A listening node on the schedule*). Its uplinks wait while it
  looks for the schedule (up to 24 s after a pairing, a reboot or a gateway restart; the button
  and the cable work meanwhile).
- **Time**: a kind with `time` asks the host for the wall clock in its `Info` (at boot and every 12
  hours); the runtime keeps it as an offset over the monotonic clock (never touching the RTC
  calendar, which the radio's hopping depends on).
- **Watchdog**: the runtime feeds it; a wedged node resets.

## A node describes itself

A node sends its values as numbers with a property id. What they mean (the name, the type, the unit,
the range, what can be set) is in the app's **property table**, and the node carries that table in
its flash. So a host needs no knowledge of the app: nobody rebuilds `tower` for a new one.

- **The fingerprint.** `taf_app!(KIND)` makes the table's bytes when the firmware is compiled. Every
  `Info` names their fingerprint (a CRC-32), 5 bytes more at most in a message the node sends anyway.
- **The table itself goes up only when the host asks for it** (`NodeCmd::Table`), which is when it
  meets that fingerprint for the first time: in pieces of 67 bytes, each in an uplink of its own, 6 to 13
  for the standard apps' sizes. The node stops at the first lost one, and the host asks again for the rest.
  The host keeps the table in its data folder (`tables/`), so it is asked for **once per firmware**, not once
  per node, per pairing or per start. The tables of the standard apps are built into the host: those
  nodes are never asked at all.
- **What it costs a battery**: about ten uplinks once in the life of a firmware, as much as two or three
  hours of heartbeats. **Flash**: the table (350 to 810 B in the standard apps) and the code that sends it,
  1.7 to 2.2 KB together. RAM: 32 B.
- **Values that came before the table** wait in the bridge and are published when it is whole.
- **Every value and every set carries 16 bits of the fingerprint** (its mark). A board that is flashed with
  another app while no host listens is not read by the old table until its next heartbeat: the first value
  that does not match makes the host ask, and a set that was made for the old app changes nothing.
- **The table is checked twice** by the same code (`tower_protocol::table::check`): a mistake in an app's
  table is a compile error, and a host takes nothing from a node that does not pass (names as MQTT topics
  need them, no name or id twice, ranges, lengths).
- The table travels as plain text inside the encrypted frames: names, units and ranges. Nothing else of the
  app is in it.

On MQTT every node names its table and `tables/{fingerprint}` has it as JSON, for any program
([`docs/cli/mqtt-api.md`](../cli/mqtt-api.md)). `tower nodes values` and `tower nodes set` read it there.

## Writing an app

[`examples/taf_tally.rs`](../../firmware/examples/taf_tally.rs) is a whole app of this kind in one file,
for a bare Core Module: copy it and change it.

1. **Declare the kind**, a `const KIND: Kind` in the app's file. Its `name` (up to 16 bytes) is what the
   host shows; `class` is sleeping or listening; `time` says that it needs the wall clock. `id` never
   leaves the node: it picks the 16 EEPROM keys of the app's settings, 1 to 13, and a board that is
   flashed with one app after another needs a different one for each (the standard apps have 1 to 5, the
   example 6). Then its properties, ids from `APP_BASE` (the common ones use the ids below; settings 16
   to 31). Per property: a name (the MQTT topic leaf and the shell setting's name: lowercase letters,
   digits and `-`), a type (`Bool`, `Number { min, max, decimals, unit }`, `Enum(names)`), and what it
   is: a `Prop::state`, a `control` (a state the host can set), an `event`, a `setting` (with its
   default) or a `local_setting` (only the cable changes it). A state that is one of several readings of
   the same quantity joins a group, `group/member` (a new thermometer is `temperature/<where it sits>`):
   two topic levels, for states only, and no property is named as a group alone. A table has 64
   properties and 2,048 bytes at most, the common ones included; of an app's own, the runtime has room
   for 12 states and controls and 6 events (more do not compile).
2. **Write the app.** In outline (`apps/radio_motion.rs` is a full one):

   ```rust
   const KIND: Kind = Kind { id: 6, name: "tally", class: Class::Sleeping, time: false, props: &[...] };
   static APP: taf::App = tower::taf_app!(KIND);
   static COMMANDS: &[shell::Entry] = &[taf::NODE_MENU, taf::BUTTON_MENU];

   #[embassy_executor::task]
   async fn detector(mut pir: Pir) {
       loop {
           match select(pir.wait_motion(), taf::next_change()).await {
               Either::First(()) => taf::event(MOTION, 1),
               // Stored already: read it with `taf::setting`.
               Either::Second(taf::Change::Setting { id }) => { /* ... */ }
               // Apply it, then `taf::report` the new value.
               Either::Second(taf::Change::Control { id, value }) => { /* ... */ }
           }
       }
   }

   async fn run(b: Board) {
       b.spawner.spawn(detector(Pir::new(b.pir)).unwrap());
       taf::run(tower::taf_base!(b), &APP).await
   }
   app!(run, commands: COMMANDS, settings: APP.settings);
   ```

3. **Flash it and pair the node** (`just run example taf_tally`). A moment after it joined,
   `tower nodes values <node>` shows its values with their names and units.

**A standard app** (one of `apps/`, which every host knows without asking) differs in two things: its kind is
a module of `crates/protocol/src/props.rs`, listed in `KINDS`, and the app is listed: a `[[bin]]` in
`Cargo.toml`, the `apps` and `ram-budget` lists of the `justfile` (`just lists` checks the first), and CI's
RAM list. A change of its table does not move `RADIO_TAG`: an older host meets a fingerprint it does not
have and asks.

### The runtime's API

| Call | What |
|------|------|
| `taf::run(base, &APP)` | The runtime; never returns. `tower::taf_base!(b)` moves what it needs out of the `Board` (the radio, the LED, the Core button, the I²C bus, shared as `base.i2c` for app drivers on it, and the accelerometer's interrupt); `taf_base!(b, no_button)` leaves the Core button to the app (an LCD Module shares its line; pair with `request_pairing` then) |
| `taf::report(id, value)` | A state's or control's current value; cheap, the runtime decides when it goes up (any change is news) |
| `taf::report_delta(id, value, delta)` | The same for a measured value that moves all the time (humidity, pressure): news only once it is `delta` away from the value last sent |
| `taf::forget(id)` | Stop reporting a value whose sensor went away (it leaves the heartbeat's full report too) |
| `taf::round().await` | The runtime's next sampling round (every `sample-period`, with the temperature), for an app with sensors of its own: measure, report, drop the returned `Round`. The runtime holds the round's news until then, so the app's values and the temperature travel in one uplink |
| `taf::report_vibration(id, delta)` | Have the runtime report how strongly the board shakes as `id`, held to the setting `delta`: it owns the accelerometer, and measures with every round and after every movement. Once, before `run`. An app that does not call it does not carry the code (2 KB) |
| `taf::event(id, value)` | Something happened; up to four wait for the radio, more are dropped |
| `taf::next_change().await` | The next `Change`: a `Control` the host sets (apply it, then report it), or a `Setting` that changed, whoever changed it (the host, the shell on the cable or over the radio; it is stored already, and a setting changed twice is one change). Wait on it in the app's loop: the runtime confirms a set when the app comes back for the next one |
| `taf::next_button().await` | Core button events the runtime did not spend on pairing |
| `taf::setting(id)` | A setting's value (its default when unset); from RAM, so an app may ask as often as it likes |
| `taf::led()`, `taf::led_on()` | The board LED, and whether the `led` setting allows event feedback |
| `taf::local_time()` | Local wall-clock time (`weekday`, `minute`, ...) once the host synced it |
| `taf::clock_synced().await` | Wakes when the clock is synced (a scheduler looks again) |
| `taf::request_pairing()`, `taf::paired()` | Start OTA pairing from an app gesture; whether paired |
| `taf::pairing().await` | The next step of an OTA pairing, whoever started it: `Started`, then `Paired` or `Failed`. For an app with a screen |
| `taf::factory_reset().await` | The power-up gesture's factory reset (wipe, reboot), for an app that gave the Core button away |
| `taf::addr()`, `taf::gateway()` | This node's radio address; the gateway it is paired with |
| `taf::temperature()` | The Core Module's temperature (centi °C) as the runtime last read it; `None` before the first read and once the thermometer stopped answering |
| `taf::temperature_sampled().await` | Wakes with each new temperature sample, and with `None` when the thermometer stopped answering (one waiter: the app) |
| `taf_app!(KIND)` | The app's `taf::App`, made from its kind when it is compiled: the settings (for `app!`) and the property table |
| `taf::NODE_MENU`, `taf::BUTTON_MENU` | The standard shell commands, for the app's `COMMANDS` |

### EEPROM keys

A key is a namespace and a local (`storage::Ns`, [storage.md](storage.md)). The SDK's parts each have a
namespace: the console `NS_SYS`, the radio network `NS_NET`, the settings `NS_SETTINGS`, a node's pairing
(its gateway and key) `NS_NODE`, the gateway `NS_GATEWAY` ([gateway.md](gateway.md)), the strip's state
`NS_STRIP` (`led_strip` and `radio_actuator`). A taf setting's local comes from the property's id
(`props::setting_key`): `0x20` to `0x2F` the common ones, then 16 for each kind's own, so a board flashed
with another app never takes the old app's settings for its own (the common ones it keeps). An app's own
records go in `NS_APP`, whose locals are allocated here:

| `NS_APP` local | Owner |
|----------------|-------|
| `0x10`, `0x11` | `radio_thermostat` (the weekly program; the mode and the manual setpoint) |
| `0x20`, `0x21` | `radio_actuator` (the last state of the Power Module's relay and of the Relay Module's, for `relay-boot last`) |
| `0x30`, `0x31` | `radio_sensor` (the counts of its two terminals) |
| `0x50..=0x5E` | `lcd_games` (the best score of each game and control) |

The data EEPROM outlives a reflash, so every product app keeps clear of the others, the gateway
included: a board that serves as a gateway for a while and is flashed back with its node app is
still paired, and a gateway's registry outlives a node app the same way. The two share the
board's TX counter, so both ask `storage::radio_keys_stored` whether the store holds a key of
either firmware before a lost counter may start over.

## RAM

A taf node runs in the Core Module's 20 KB: about 10 KB of statics for a sleeping node (the
runtime's future with the radio state is about 2.6 KB of it, the console about 3 KB, the shell
1 KB), leaving 10 KB of stack, above the 8 KB floor of `tools/check_ram_budget.py`. Measured
stack peaks (`system stack status`, 2026-11-09, after pairing, remote shell, sets and EEPROM
writes): 4.7 KB `radio_motion`, 5.2 KB `radio_actuator`, 6.2 KB `radio_thermostat` headless (6.1 KB
on the r1), 7.1 KB `radio_thermostat` with its screen (r2, opt-level "z", OTA pairing from the
menu, 2026-11-09); 2026-11-10: 5.3 KB `radio_climate` with the Climate and CO2 Modules (r2, "z",
after sets over the radio), 5.3 KB `radio_actuator` with the Relay Module and on the US 915 hop
schedule. 2026-12-31, each after a pairing over the air (the X25519 on top of the main task), sets
and a remote shell: 5.3 KB of 9.2 KB `radio_actuator` (6.7 KB of 8.3 KB before T68), 5.2 KB of 9.4 KB
`radio_thermostat` headless. So the floor is real margin, not slack. Since the
screen of `radio_climate` (T89) it has 9.1 KB of stack and 3.6 KB of flash left on the r2, its peak with the
screen not measured yet; `radio_sensor` has 10.4 KB and 20 KB. What keeps an app small:

- **A task argument is stored twice** in its future (the argument and the local it moves into):
  build big things (a strip, a driver) inside the task.
- **A value moved into an `async fn` is stored again** in its future; pass references to what the
  caller holds (the console's `enqueue` takes the encoded message by reference for this reason).
- **Nested awaits add up**: a future is as big as its largest await chain. The runtime serves a
  downlink or a pairing from its loop's top level (flags), not from inside the send that
  received it.
- **Fewer tasks**: a task's future is resident for good. `console::event_now` sends an event
  without a waiting future. The runtime's sensor task is 200 B.
- **Nothing in a future that a function can hold on the stack**: the shell parses a command line,
  runs its handler and encodes the console frame in plain functions, so its tasks keep only the
  line, the place in the reply and the bytes that wait to be sent (2026-12-31, T68: with the crash
  text no longer copied, 0.9 KB back in every taf app).
- **A stack frame of its own for what runs once** (`tower::rt::outlined::Outlined`): the compiler puts
  an awaited future's poll into the caller's, so the runtime's start (the radio's bring-up, the
  store's reads) kept its 1.5 KB of temporaries in the main task's frame, under everything the
  node did later. `Outlined(...)` around the future ends that. Worth it for the start and for rare
  work: the same for the loop's stages gave 32 B more for 2.7 KB of flash.
- **Something big is written where it stays, not returned**: a value that a function returns
  passes through its caller's frame, even with the function outlined. The node and the gateway's
  radio state are made in place (`&mut Option<T>`, 2027-01-01): 2,048 to about 1,200 B of frame in
  every taf app, 4,640 to 1,464 B in the gateway (gateway.md, "RAM budget").
- **Known and not taken yet**: the main task holds the board's parts twice (64 B).
- **Fewer await sites**: each one is code in the task's poll function and can be RAM in its
  future. `radio_actuator` drives the Relay Module from one place in its loop (the three places
  that wanted to switch it set a flag): about 0.6 KB of flash less than three calls, and a
  smaller future.
- **Buffers decoded where they are filled**: `tower::modules::co2` reads the LP8's 49-byte reply
  and decodes it inside one bus access, so the reply is never held across an await; the sensors
  task of `radio_climate` is 344 B with both modules' drivers in it.
- **A local's scope, not its last use, decides what a future keeps**: a value still in scope at
  an await is stored in the future's state, even if it was used up before (a `drop(x)` changes
  nothing). The runtime's downlink paths copied the payload out of the received frame and then
  awaited the downlink's handling with the frame still in scope; a block that ends before the
  await gave 96 B back in every taf app (2026-12-08, T32). To see what a future holds, build
  once with nightly's type-size report in a scratch target directory (its sizes matched 1.99.1's
  exactly): `CARGO_TARGET_DIR=<scratch> CARGO_TARGET_THUMBV6M_NONE_EABI_RUSTFLAGS=-Zprint-type-sizes
  cargo +nightly build --release --bin <app>` in `firmware/` (needs `rustup target add
  thumbv6m-none-eabi --toolchain nightly`), then read the `{async fn body of ...}` entries: each
  `variant Suspend<n>` is one await, with the locals it keeps.

**Flash is the other limit.** The runtime is in every app, so code added to it lands in all of
them; the tightest are `radio_thermostat` on the r2 (9.3 KB of its 192 KB free, at opt-level "z",
with the screen) and `radio_actuator` on the r2 (13.8 KB; 2027-01-01).
`just fw ci` prints every bin's free flash and warns under 2 KB (`tools/check_ram_budget.py`).
Lessons from winning it back:

- **Inline less.** LLVM copies a function into its callers up to a threshold, 50 at "s" and 5 at
  "z". `-inline-threshold=13` for every image (`firmware/.cargo/config.toml`) gave 9 KB back in
  `radio_actuator` and 2.5 to 8 KB in the others. What is called for every pixel or byte and
  must not become a call is marked `#[inline(always)]` (`crates/strip/src/lib.rs`, *Speed*).
- **No date library, no floating point where integers do.** embassy-stm32's low-power time driver
  kept the time through a STOP as a `chrono` date and converted it with the soft-float library. The
  SDK's own (`src/rt/timebase.rs`) counts the RTC in integers: 12 KB back in every radio app (T72).
- **Relative source paths in the image**: every panic location keeps its file's path in flash,
  and from absolute paths (`~/.cargo/registry/...`, the checkout) that was 2.1 to 3.1 KB per
  image. The justfile remaps them (docs/firmware/sdk.md, "Build / flash / logs"), so measure
  through `just`, never with a bare `cargo size`.

- **No checked `str` slices** (`&s[a..b]`, `split_at`, a `str` pattern's reverse search) in
  firmware code: each can panic, and the panic's message Debug-formats a `char`, which links
  about 4.5 KB of Unicode tables into every app. Use `s.get(a..b)`, `split_at_checked`,
  `split_once`, `rfind` with a `char`. Removing the last such site freed 5.7 KB.
- **`opt-level = "z"` per app, never for a strip app.** It frees about 7 KB (15 KB before the inline
  threshold above), but it slows the LED strip's effects up to 2.2 times and lets the strip's DMA refill
  run late (underruns on the bench, T18 and D14). Under fat LTO the whole image takes the final crate's
  pipeline, so a crate can't be kept at "s" by a per-package override (measured: the effects stay slow,
  and the dependencies alone at "z" make the image bigger). So the apps short of flash that drive no
  strip are built with the `release-z` profile, the rest at "s": the justfile's `z_apps`
  (`radio_thermostat`, and `radio_climate` for its module drivers) and `s_apps`, picked by
  `just fw build`, the budget check and the release bundle.
- **No serde for a fixed record**: postcard's code for the thermostat's weekly program (arrays of
  options) cost 2.2 KB; `Week::encode` / `decode` by hand cost a few hundred bytes.

**The LCD Module next to the radio: page mode.** The LCD driver's frame mode keeps a 2 KB frame,
512 B of row signatures and its tasks resident (about 4 KB), more than a radio node has above the
8 KB stack floor. `radio_thermostat` uses page mode instead (`lcd::init_paged`,
`docs/firmware/hmi.md`, *Page mode*): no frame, the screen drawn band by band as it is sent, about
1.5 KB of statics. Its UI lives in the regulator task (one task, the state in one place) and draws
from a `static` the task updates. On the r2 that leaves 9.4 KB of stack; the measured peak with
the screen was 7.1 KB before T68 (OTA pairing from the menu; 6.6 KB after a remote shell command
with an EEPROM write). The r1's build is headless: it had 0.9 KB above the floor, too little even
for page mode. Since T68 it has 2.0 KB, so page mode might fit there now (not tried).
