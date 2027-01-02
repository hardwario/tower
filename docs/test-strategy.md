# Test strategy: the layers to add

What TOWER tests today, and the layers still missing for product quality, in the order they pay
off. Written 2026-10-18 after a three-board bench campaign; each item says why it matters (most
cite a bug that the missing layer would have caught), what to set up, what to automate and when
it passes. The per-test catalogue of the firmware stays in
[docs/firmware/test-plan.md](firmware/test-plan.md); bench results go to
[docs/firmware/results/](firmware/results/).

Updated 2026-12-31: the layers that need no hardware are in place, mutation testing (6) and
the host side's MQTT contract, TUI snapshots and end-to-end runs (8), and so is the attacker on the
bench (5). Each of those sections says what exists and what is still to do; the others wait for the bench (a self-hosted runner, a
power-switching USB hub, the PPK2).

## What exists

| Layer | Where | Runs |
|-------|-------|------|
| Unit and host tests of every crate, the CLI and the gateway engine | `just test` | CI, every push |
| The MQTT API page held against the bridge: topics, retain flags, payload fields and types, the RPC ops, error texts, property tables (layer 8) | `crates/mqtt/src/engine/tests/contract.rs`, in `just test` | CI, every push |
| The MQTT bridge when things go wrong, in any order: users set values and run shell lines while the gateway restarts, is plugged out and in, the serial link breaks and answers get lost, 5000 random runs. Afterwards every property holds the value set last, every request had one answer, no shell line ran twice | `crates/mqtt/src/engine/tests/chaos.rs` (and `lost.rs`, the cases one by one), in `just test` | CI, every push |
| The host service end to end without hardware: the simulated dongle under the real bridge and embedded broker, the hub's MQTT link, the registry, states, events, the gateway's requests, OTA pairing, the lock, remote mode, the service's stop (layer 8) | `crates/hub/tests/service.rs`, in `just test` | CI, every push |
| The app's MCP server end to end over HTTP against the simulated network: the access policy, both protocol eras, every read tool, a person's work with the control tools, the control switch, the settings allowlist, the server following the settings and the service's stop (layer 8) | `crates/hub/tests/mcp.rs`, in `just test` | CI, every push |
| The app's rules on the simulated network: a button switches a relay, conditions, the log, a rule the nodes cannot do refused, the rules after a restart; each trigger, condition and action of the engine by itself | `crates/hub/tests/rules.rs`, `crates/rules`, in `just test` | CI, every push |
| The app's pages on made-up nodes: what a user does on each, every banner and state, every language, the smallest window; no error, no text left empty, nothing wider than its place | `gui/scripts/ui-cases.ts`, in `just gui check` (Chrome), `npm run test:ui:webkit` | CI, every push, both |
| The same pages under random users: clicks, choices, nonsense typed, keys, in random situations | `gui/scripts/ui-walk.ts`, `just gui walk [walks] [first] [--webkit]` | CI, weekly, 200 walks of 400 steps in each browser |
| Flashing, describing and restarting a real board through the host service, a Core Module r1 over its USB bootloader too; the radio band of a real gateway | `crates/hub/tests/boards.rs` (`--ignored`, the head of the file says how) | by hand |
| The MQTT bridge against a real Mosquitto: TLS, logins, client certificates, a broker restart, the last will (layer 8) | `just mosquitto` | CI, every push |
| The nodes in a real Home Assistant, the newest stable one in a container: found by themselves, switched, renamed, removed (layer 8) | `just home-assistant` | by hand, after a change of what it is told |
| `tower nodes` and `tower gateway status` end to end: the compiled binary against `tower gateway --service` on a simulated dongle (layer 8) | `cli/tests/network.rs`, in `just test` | CI, every push |
| Frame snapshots of both TUIs at several terminal sizes: the screen, its colours and attributes (layer 8) | `cli/src/console/snapshots/`, `cli/src/gateway/tui/snapshots/`, in `just test` | CI, every push |
| Both TUIs under a random user, who presses, clicks and pastes anything at any size of the terminal while the gateway or the board goes on: nothing panics | `any_key_at_any_time` in `cli/src/console/tests.rs` and `cli/src/gateway/tui/tests.rs`, in `just test` | CI, every push |
| The LCD menus as pictures, every LED strip effect over time (layer 8) | `crates/hmi/tests/snapshots/`, `crates/strip/tests/snapshots/`, in `just test` | CI, every push |
| The radio network when things go wrong: the firmware's own code for the gateway and its nodes, a process per board, on a simulated SPIRIT1, EEPROM and clock ([simulation](firmware/simulation.md)). Lost frames, resets at any moment (in the middle of an EEPROM write, too), an attacker who replays and forges hop beacons, key renewals, pairings; EU 868 and US 915. Afterwards every node works without being paired again, no nonce was used twice, nothing was taken twice | `crates/sim/tests/`, in `just test` (a dozen networks per test) and `just sim` (as many as wanted) | CI, every push; 4500 networks weekly |
| The key renewal against every order of power cuts, failed writes, lost and late frames and reboots: a model of a node and its gateway walked exhaustively (75 000 states), with the real key decisions and the real registry in it | `crates/gateway/tests/renewal.rs`, in `just test` | CI, every push |
| The X25519 of the module (hand-written Cortex-M0+ assembly) on an emulated Cortex-M0: RFC 7748, a plain reference over random and awkward inputs at every alignment, the field arithmetic in it on inputs solved for the rare carries, the registers it keeps, its stack. Of 261 planted mistakes (each carry instruction without its carry) it finds 259; the other two are in the rounding of the inversion's first estimate, where the result comes out right anyway | `just x25519` (needs QEMU) | CI, every push |
| Fuzzing of the pure kernels (frames, radio envelopes, KV store, radio, network security and shell kernels, the rules engine) | `fuzz/`, `just fuzz` | CI, weekly (nightly toolchain) |
| Mutation testing of the shared kernels (`tower-net`, `tower-kv`, `tower-protocol`, `tower-gateway`, `tower-radio`, `tower-shell`, `tower-taf`, `tower-modules`), of the display, the LED strip and the flasher (`tower-hmi`, `tower-strip`, `tower-flasher`): no mutant survives unexplained (layer 6) | `just mutants`, `.cargo/mutants.toml` | CI, weekly |
| Firmware gates: MCU build, RAM budget, clippy over the role variants, rustdoc | `just fw ci` | CI, every push |
| Supply chain: `cargo audit` on every lockfile, pinned actions | `.github/workflows` | CI |
| HIL bench: smoke, KATs, two-board radio and network, gateway end to end, stack high-water, the sleep in STOP with the cable in, a stuck I²C bus, a listening node's downlinks (also on US 915), OTA pairing and a sleeping node's `set`, a new key for both kinds of node, an attacker in range (a third board), the Climate, CO2 and Relay Modules on the Core | `just hil bench` | by hand |
| HIL power group (PPK2 + J-Link) | `just hil bench-power` | by hand |
| Manual product checks and the remaining examples | `docs/firmware/test-plan.md` | by hand |

The weak spot is the last three rows: everything that needs hardware runs only when someone
starts it, briefly, on one bench.

## Highest value

### 1. Nightly HIL

**Why.** Every defect the 2026-10-18 campaign found (a name chosen at pairing overwritten by
auto-naming, summary verdicts lost to the console queue, a join refusal logged every 1.5 s,
`\x0d` in remote shell output) was found only because the bench was run by hand.
**Setup.** A self-hosted GitHub Actions runner on the bench machine, the bench left cabled
(`hil/hil.toml` pins the ports).
**Automate.** `just hil bench` nightly on `main` and on demand; results attached to the run.
**Passes when.** The suite is green for a week of nights with no retries.

### 2. Long soak with failure accounting

**Why.** Some failures need hours: the dongle's console wedge (a lost TC flag parking the writer)
appeared only after hours of traffic.
**Setup.** The gateway service, two or more nodes, a script driving clicks and remote shell
commands, an MQTT recorder.
**Automate.** 24 to 72 h runs that count: delivery ratio per node, resets (the boot session
counter, the crash record), the stack high-water mark, EEPROM flips per day projected to a
wear-out date, the host process's memory.
**Passes when.** No unexplained loss or reset, wear-out projected past the product lifetime.

**A first step (2026-11-10).** `tools/soak.py` does the accounting an MQTT recording of a running
`tower gateway` allows: uplinks and the longest silence per node, events lost (by their running
count), every state's reports and range, the downlinks' outcomes, the gateway's status changes. It
exits with 1 on a lost event, a silence past 1.5 heartbeats or a gateway that left `online`:

```sh
mosquitto_sub -h 127.0.0.1 -t 'tower/#' -v -F '%I %t %p' > soak.log
python3 tools/soak.py soak.log
```

Still missing: the script that drives clicks and remote shell commands, resets and the crash
record, the stack high-water mark, the EEPROM flips, the host process's memory.

### 3. Power loss and brown-out

**Why.** The KV store's torn-write handling is tested on the host only. A TX counter that goes
backward after a power cut is a CCM nonce reuse: the most security-relevant gap.
**Setup.** Switchable power: a USB hub with per-port power switching (`uhubctl`) for the cuts;
later the PPK2's source mode for slow voltage ramps.
**Automate.** Cut power at random points during settings writes, gateway registry commits and
TX watermark persists; after each cut check that the store opens intact and that the first
counter sent is above every counter sent before it (the gateway's replay lane sees both). Ramp
the supply down to check brown-out reset, radio and EEPROM behavior at low battery.
**Passes when.** Thousands of cuts with no corrupt store and no counter regression.

### 4. Energy per event, tracked

**Why.** The STOP floor alone misses an energy regression such as a retry storm or a timer that
wakes too often.
**Setup.** The PPK2 bench (`just hil bench-power`).
**Automate.** Energy of a click uplink, a temperature report, a heartbeat, a failed uplink with
its retries and a pairing; a battery-life projection from them; fail the run when a figure gets
more than 10 % worse than its recorded baseline.
**Passes when.** Baselines are recorded and the gate runs with the power group.

### 5. An attacker on the bench

**Why.** The fuzzers cover the pure kernels, not the device's receive path as a whole (SPIRIT1
driver, network layer, app); the security model's claims (replay, forgery, join-as-victim,
duty-budget exhaustion) are tested only as unit logic.
**In place** (2026-12-31): `firmware/bench/net_rogue.rs`, a board with the same radio and no key,
and the HIL group `hil/tests/rogue.rs`, which runs its attacks against the product gateway and a
listening node: a recording sent again, forged variants of it (flipped bits, higher counters, swapped
addresses, other types, cut and padded), noise, pairing requests in the node's name with the
gateway's window closed and open, made-up acknowledgements, and the recording once more after the
node was removed and added again under its key. Nothing may be accepted, a real `set` has to work
right after each attack, neither board may restart, replays and refused pairing requests are logged
within their rate limit.
Its first run found a gap: a removed node's replay counter came back up to 32 frames old
(docs/firmware/results/2026-12-31.md).
In the simulator (2027-01-01, `crates/sim/tests/network.rs`): a single forged hop beacon on US 915, while
the node follows its gateway and while it looks for it. It used to shut the node out until its next
reboot.
**To add.** An attack over hours (the duty budget under a steady flood of retransmits), the same on
US 915 on the bench (a rogue that follows the hop schedule), and an active attacker inside the
pairing window, which the pairing does not claim to detect (docs/security-model.md, risk 1).

## Making the existing tests stronger

### 6. Mutation testing, coverage, proofs

**Mutation testing is in place** (2026-11-10) for the eleven hardware-free crates the firmware
and the hosts decide, draw and flash with. `tower-net`, `tower-kv` and `tower-protocol` came first,
the crates that hold the security decisions: the replay rule, the TX-counter watermark, the ACK
and beacon-epoch rules, pairing, the EEPROM store, the framing and the schema tags.
[cargo-mutants](https://mutants.rs) changes a crate's code one small piece at a time (an
operator, a constant in place of a result) and runs the crate's tests on each change. A mutant
no test fails on is a decision the tests do not hold.

```sh
cargo install --locked cargo-mutants   # 27.1.0
just mutants                           # the eleven crates: about an hour and a half at 4 jobs
just mutants kv                        # one of them
```

`just mutants` fails when a mutant survives and names it; cargo-mutants' own report is in
`target/mutants/<crate>/mutants.out/` (`missed.txt`, each mutant's change in `diff/`).
`CARGO_MUTANTS_JOBS` sets the parallel jobs (4 by default). It builds and tests every mutant, so
it is not part of `just check`: the `mutants` job of `.github/workflows/weekly.yml` runs it weekly
and on demand.

| Crate | Mutants | Caught | Caught by the timeout | Unviable | Survived |
|-------|--------:|-------:|----------------------:|---------:|---------:|
| `tower-net`, first run | 246 | 203 | 2 | 33 | 8 |
| `tower-net`, now | 245 | 212 | 0 | 33 | 0 |
| `tower-kv`, first run | 395 | 246 | 73 | 32 | 44 |
| `tower-kv`, now | 381 | 276 | 73 | 32 | 0 |
| `tower-protocol`, first run | 392 | 276 | 0 | 72 | 44 |
| `tower-protocol`, now | 391 | 319 | 0 | 72 | 0 |
| `tower-net`, with the hop slot plan and the hop-clock rule (T3) | 279 | 244 | 2 | 33 | 0 |
| `tower-net`, with pairing v4, the key trial and the first-accept rule (T59, T61, T62) | 254 | 222 | 5 | 27 | 0 |
| `tower-gateway`, first run | 102 | 89 | 1 | 9 | 3 |
| `tower-gateway`, now | 102 | 92 | 1 | 9 | 0 |
| `tower-radio`, first run | 113 | 87 | 2 | 6 | 18 |
| `tower-radio`, now | 108 | 100 | 2 | 6 | 0 |
| `tower-radio`, with the retry spread (T61) | 119 | 110 | 2 | 7 | 0 |
| `tower-shell`, first run | 105 | 73 | 19 | 0 | 13 |
| `tower-shell`, now | 103 | 84 | 19 | 0 | 0 |
| `tower-taf`, first run | 237 | 214 | 0 | 10 | 13 |
| `tower-taf`, now | 235 | 225 | 0 | 10 | 0 |
| `tower-modules`, first run | 248 | 221 | 0 | 7 | 20 |
| `tower-modules`, now | 234 | 227 | 0 | 7 | 0 |
| `tower-strip`, first run | 775 | 583 | 0 | 32 | 160 |
| `tower-strip`, now | 764 | 732 | 0 | 32 | 0 |
| `tower-hmi`, first run | 1277 | 924 | 5 | 84 | 264 |
| `tower-hmi`, now | 1271 | 1181 | 5 | 85 | 0 |
| `tower-flasher`, first run | 662 | 462 | 15 | 30 | 155 |
| `tower-flasher`, now | 617 | 577 | 15 | 25 | 0 |

The other five followed the same day. `tower-gateway` (the registry codec and the downlink
queue) had three survivors: nothing held that a queue id still in use is skipped after the counter wraps
and that a freed id is not handed out again at once (the host tracks items by id), that
`is_empty` is false with an item queued, and that a stored bucket longer than a bucket can be
is unreadable rather than a slice past the buffer. `tower-radio` had 18: twelve in the hop permutation, where the tests
held that it is a permutation and the same every cycle, which any shuffle is, but not which one
(its sequence is pinned by value now: both ends of a US 915 link compute it); one in CCM's AAD
length, which RFC 3610's vector #1 with its 8-byte header could not tell from a longer one
(vector #4, a 12-byte header, does); five equivalent. `tower-shell` had 13: the completion budget's byte counts (its
9-byte base, an exact fit, the first candidate's prefix share) were held only by "it fits one
frame", the address parser took nine hex digits when the value still fit, and the xorshift
was pinned for one seed that no `|` in place of `^` changes. `tower-taf` had 13: the weekly
program looked back over the days in a test that could not tell back from forward, "strictly
after" a switch point was never asked on one, and `Mode::from_index`, `Demand::is_on` and
`Reporter::last` had no test at all. `tower-modules` (the module drivers'
arithmetic and frames, written the same day): one constant nothing pinned (the Relay Module's red LED bit:
`1 << 1` could have become 0), an untested period constant and error text, and 14 equivalent
mutants (`|` against `^` of masks that share no bit), listed in `.cargo/mutants.toml`.

*Unviable*: the mutant does not compile (a const assertion fails, a type does not fit). *Caught
by the timeout*: the mutant makes the code itself loop for ever (a scan offset that stops
advancing), so cargo-mutants kills its test run; no test can fail faster. The timeout is five
times the unmutated test time.

None of the 96 survivors of the first run was a bug: the code was right and nothing held it.
43 tests were added, and what they hold now was open before:

- **`tower-net`.** `TxCounter::raise_to` with a floor exactly at the durable watermark: it must
  persist a higher watermark first, or the counter handed out next equals the one the next boot
  resumes at (a CCM nonce used twice). A node that lost sync re-locks to the *same* gateway
  session (only an older epoch is a replay). The all-zero check of the X25519 secret is an OR
  over its bytes, not an XOR (which refuses one honest pairing in 256). The ephemeral secret,
  the link key and the confirmation tags are wiped on drop.
- **`tower-kv`.** A stale incremental-flip plan is refused before a single write (its destination
  is the active half by then). An append that fills its half writes no terminator into the
  other half or into superblock 0. The tail walk of a flip's commit reaches the last word of
  the source (a tombstone there keeps its key deleted). A record of exactly `MAX_VALUE` bytes
  reads back and survives both kinds of flip; a header claiming more ends the log without
  reading it. The exact-fit bounds after a flip, `compact_with`, the proactive threshold's
  boundary. The stored format is pinned byte for byte (the record, the superblock, CRC-32/IEEE).
- **`tower-protocol`.** That the schema tags cover what they claim: the console hash every
  message type and the management records, the radio hash both directions and the property
  tables, the hasher every tuple element, every field ahead of a nested type and every part of
  a property (replacing any of these by a constant passed every test before). The wire values
  the tags cannot see, pinned by number: the management and transmit codes, the registry
  flags, the message type bytes, the property ids (they are also the keys a node stores its
  settings under). The bounds of the framing to the byte: a frame of exactly `MAX_FRAME`, an
  output buffer of exactly the needed size, an envelope of exactly the radio MTU, an oversize
  or empty frame dropped by the deframer. `0` printed without a sign.

Of the 96, 84 are killed by those tests. Six change nothing and are excluded in
`.cargo/mutants.toml`, each with its reason: `1 << 0` against `1 >> 0` for bit 0 of a flags byte
(twice); in `tower-kv` the length of the last word of a span that is always whole words, a
blank pass entered once more when it has already finished, and two loops over the record log
whose bound may include the log end (no plan entry names that offset, so nothing more is
copied). The last six are gone at the source: `tower-kv` sized six record buffers
`KV_HEADER + MAX_VALUE` in place, where a larger buffer changes nothing a host test can see (and
costs stack the firmware does not have); the size is one named constant now, held by a const
assertion.

The display's core, the strip's and the flasher came last (2026-12-31), with far more survivors:
their tests held that something was drawn or flashed, not what. The display and the strip are drawn
as text now (layer 8), the flasher's failure paths run against a scripted bootloader. Writing those
tests found three faults: the LCD driver ran without a pause while the second press of a double
click was held down, a click was lost when another button joined within the double-click time, and
the hands of the strip's clock were cut off at the strip's end just before twelve.

**Passes when** `just mutants` reports no survivor; a new one is killed by a test or added to
the exclusions with its reason. Kani proofs of the counter and replay kernels were looked at and
left out: the kernels are fuzzed against a model and no mutant of them survives, so a prover with
a toolchain of its own would hold the same properties once more.

**Coverage** is a look now and then, not a gate: it finds the files no test enters, where mutation
testing finds the lines a test enters and does not check. On 2026-12-31 the host crates stood at
89 % of their lines; `cli/tests/network.rs` came of it (`cli/src/client/net.rs` 9 %,
`nodes.rs` 28 %). What stays low needs hardware: the USB half of the DFU flasher, cable pairing,
the choice among attached boards.

```bash
cargo install --locked cargo-llvm-cov   # 0.9.4
cargo llvm-cov --workspace --exclude tower-gui --exclude tower-hil --locked --summary-only
```

### 7. Response-time budgets under load

**Why.** The button reacting slowly during pairing and TAB completion lagging were both latency
regressions found by hand.
**Automate.** Measure button press to uplink sent and console command to reply while pairing,
bulk transfers and radio statistics run; ideally drive the real button line from a bench GPIO so
debounce and EXTI are covered, not only `button simulate`. Fail on a budget overrun.

### 8. Host side

- **TUI snapshots: in place** (2026-11-10, both screens redone 2026-12-30). Both TUIs are drawn
  into ratatui's test backend from canned states (no device, no broker) and compared with committed
  `insta` snapshots (`cli/src/snapshot.rs`): 15 frames of the console at 80x24, 120x36 and 60x16
  (a session, the completions, logs held and filtered, the link down, the restart dialog, the
  help), 21 of the gateway at 80x24, 100x30 and 200x45 (no node yet, a busy network, the values,
  the shell, held messages, every kind of dialog). A snapshot is the screen as text and a map of
  every cell's colours and attributes with its legend (the focus, the lamps, the severities; the
  block cursor of a prompt is one of the cells). A frame that changes fails its test and leaves a
  `.snap.new` to compare; `INSTA_UPDATE=always cargo test -p tower-cli` accepts, and the `git diff`
  of the `.snap` files is the review. The contrast of every pair of colours is a test of the theme
  (`cli/src/ui/theme.rs`), and what a key does is tested on the state, not on the picture.

  The first frames showed defects nobody had reported (key hints under the clock, a prompt cut at
  the pane's edge, a footer wider than the terminal, a node table that lost digits of an address);
  the screens of today have none of them: hints that do not fit are left out from the least
  important on, a prompt scrolls, and 80 columns are held for every pane.

  **Still to do:** frames of the two dialogs that count down on the wall clock (the key view, the
  cable catch), which need the clock passed in.
- **The display and the LED strip as text: in place** (2026-12-31). The LCD menus are drawn by
  `crates/hmi/tests/menu.rs` into a frame of 72 x 72 pixels and kept as pictures of block
  characters (the scroll bar, a value being edited, a submenu); every strip effect runs over time
  in `crates/strip/tests/effects.rs`, a line for each moment and a colour for each pixel. Both are
  drawn by hand-tuned integer code that will be tuned again, and must then still give the same
  picture. Reading them once found two flaws nobody had seen on the hardware: a clock hand that
  faded out over the end of the strip instead of coming back at its beginning, and, in the test
  that a sleeping driver misses nothing (`input.rs`), a deadline that stayed in the past while the
  second press of a double click was down, so the LCD driver ran without a pause until it was let
  go.
- **MQTT contract: in place** (2026-11-10). [mqtt-api.md](cli/mqtt-api.md) is read as data by
  tower-mqtt's tests (`crates/mqtt/src/engine/tests/contract.rs`, 19 tests, no broker): its tables
  and examples are parsed out of the Markdown and compared with a scripted session of the
  bridge's engine. Held both ways (a row without code fails, code without a row fails): every
  topic the bridge publishes with its retain flag and its diagnostic class, the topics it
  subscribes to (a retained request is cleared, not run), every payload's keys and JSON types
  against its field table, every JSON example against the typed payload, the last will, the
  RPC ops with their parameters, defaults, limits and `data` shapes, the common error texts,
  the terminal errors of a remote shell dialog, the name rules, the access table and the
  property tables against `tower_protocol::props`, the forms a `set` takes, and the limits the
  prose states (id length, payload cap, timeouts) against the constants. Plain assertions on
  `serde_json::Value`, no schema language: the page is the schema. Not held: the prose on
  behavior over time, and the numbers that live in the firmware (registry and queue sizes).
  Since 2026-12-14 also: every row of the topic table, and every topic of the session, is
  classified by `topics::classify_published` to its own pattern
  (`every_documented_topic_is_classified`), which is how the host service reads the tree.
- **An external broker: in place** (2026-12-31). `just mosquitto` (`tools/mosquitto.py`, in CI on
  Linux) runs `tower gateway --service` on its simulated dongle against a real Mosquitto, with
  `mosquitto_sub`, `mosquitto_pub` and `tower nodes` as the clients: a connection over TLS with a
  login and one with a client certificate, a value set and reported back, a broker that restarts
  with nothing kept and gets everything again, a retained request refused and cleared, `offline`
  left behind by a bridge that is stopped and by one that is killed, and four connections that
  must be refused with the reason in the log (a wrong password, another CA, another host name, no
  client certificate). The CLI's own tests cover the embedded broker and its TLS front end.
- **The host service: in place** (2026-12-14). `crates/hub/tests/service.rs` starts `tower-hub`
  in a temporary data folder with the simulated dongle (`simulate::FakeDongle` at
  `Pace::FAST`) under the real bridge, with the embedded broker on a free loopback port, and
  reads it as the app does: the gateway running and online, a named node of every standard kind
  with its states, an event, the gateway's requests as the front ends make them (`describe`, a
  refusal in the gateway's own words, a node added with a key, a rename, a removal, a cancelled
  pairing, a reboot), an OTA pairing that joins a sixth node; also a second
  instance refused by the lock, remote mode without a broker (a request fails at once), and
  settings that say whether they apply now or at the next start. Since 2026-12-21 also the
  service's end (T51): a handle held on another thread past the shutdown and the drop answers
  `stopped` from every kind of call while its state still reads, the data folder is free once
  the shutdown returned, a request waiting for the gateway or still queued is answered by the
  stop, and a hub thread that panicked counts as stopped. Also the simulation's scenarios (T53):
  a scenario file sets the nodes, and its commands change what the app shows (a value, the
  serial link down and up, a node offline whose sets wait and arrive once it is back, nodes added
  and removed); every example in `gui/simulate/` loads. Since 2026-12-21 also the MCP server
  (T51): `crates/hub/tests/mcp.rs` drives the service over HTTP as an AI assistant does (pair a
  node over the radio, read its temperature, switch a relay confirmed by its report, run a shell
  line, rename and remove the node), with the control tools hidden until allowed, the settings a
  client may not change refused whole, and a call waiting for a sleeping node answered by the
  stop; the server's own stop, which never waits for a tool call, is held by its unit tests. A
  few seconds, no hardware. **Still to do:** a refused or busy dongle (the
  supervisor's retry policy is held only by its unit tests), and the window's side once the app
  has one (T41).
- **USB plug cycling:** a power-switching hub cycling a node's and the dongle's USB while the
  gateway streams, which exercises the console teardown and rebuild (the TX ring's drain and
  wakers).

## Before the first users

### 9. Radio pre-compliance and range

SDR captures of channel frequencies, hop distribution, occupied bandwidth and duty cycle against
EN 300 220 and FCC §15.247 (the rules the radio code cites), before the accredited lab run;
packet loss against path loss with step attenuators (a range curve); coexistence with a jammer
board (`radio_cw`).

### 10. Environment

A temperature chamber from -20 to +60 °C: the LSE start-up, the radio crystal's drift on the
narrowband channels, TMP112 accuracy, battery behavior in the cold. ESD on the button and USB.

### 11. End-of-line production test

A fixture flow driven by `tower`: flash, check RSSI and frequency offset against a reference
dongle, check the sensors, record the chip UID, provision. Every shipped board passes it.

### 12. Release qualification

Run the HIL suite and a short soak on the exact release artifacts (the `tower-firmware-v*.zip`,
the `tower` binaries and TOWER Playground from `release.yml`), not development builds. With the
compatibility gate ([TASKS.md](../TASKS.md), T14), add upgrade tests: EEPROM layouts and the radio
protocol across adjacent releases.

## Order

Start with 1, 3 and 2: they need only the current bench plus a power-switching USB hub, and they
target the failures that hurt a fielded IoT product most (silent loss, nonce reuse, slow
degradation). Then 4 and 5 once the PPK2 and a third board are on the bench.
