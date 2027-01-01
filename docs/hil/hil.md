# tower-hil

Hardware-in-the-loop (HIL) test harness for the [HARDWARIO TOWER firmware
SDK](../../firmware) (`hil/` in the [hardwario/tower](https://github.com/hardwario/tower)
monorepo). It drives a real bench (a **TOWER Core Module** with SEGGER J-Link SWD + Nordic
PPK2, and a **TOWER Radio Dongle** on USB) and asserts smoke, radio, extended, gateway and power
behaviour against the firmware's **framed console decoded natively** with
[`tower-protocol`](../../crates/protocol): tests match on typed `Log`/`Event` frames and on
sequence gaps, not `strings | grep`.

**Bench inventory, cabling, and setup live in [`docs/hil/bench.md`](bench.md)**; start there
to assemble the bench from scratch. The test *catalogue* (what each firmware example asserts,
the example×role matrix) is documented in the firmware's
[`docs/firmware/test-plan.md`](../firmware/test-plan.md).

## Layout: where the firmware comes from

The harness **builds the images it flashes** from the firmware workspace, by default its
sibling **`../firmware`** in this repository (`firmware_dir()` in `src/firmware.rs`), with that
directory's own `just build` recipes. To test images from another checkout:

```sh
TOWER_FIRMWARE_DIR=/path/to/tower/firmware just bench
```

## Running

Run these inside `hil/`, or from the repo root as `just hil <recipe>` (e.g. `just hil check`).

```sh
just check        # no hardware: compiles EVERY bench group incl. the feature-gated power group (= CI)
cargo test        # no hardware: runs only host unit tests; compiles the #[ignore]d smoke/radio/
                  # extended/gateway groups, but NOT power (that needs `--features power`);
                  # from the repo root: cargo test -p tower-hil
just bench        # bench: smoke + radio + extended + gateway, listening, sleeping and modules
                  # groups (Dongle + Core over UART bootloader)
just bench-power  # bench: STOP-floor current measurement (J-Link + PPK2, no USB power; see below)
just bench-full   # bench: everything, on the fully-cabled bench
```

Prerequisites: the [`tower` CLI](../../cli) (`just install-cli` at the repo root) and
[`just`](https://just.systems) on `PATH`; the power group also needs
[`probe-rs`](https://probe.rs) and `python3` (the `ppk2d.py` PPK2 sidecar; real hardware needs
its `.venv`, see [`docs/hil/bench.md`](bench.md)). The Rust toolchain (1.101.0) is pinned in the
repo-root `rust-toolchain.toml`. Linux builds need `libudev-dev` + `pkg-config` (the `serialport`
dependency). The images under test are built by the firmware's own `just` recipes, so its
prerequisites (`flip-link`, `cargo-binutils`) apply too; see the [firmware SDK
guide](../firmware/sdk.md).

The bench roster (which serial port is the Core, which is the Dongle, the PPK2 supply voltage)
lives in **`hil.toml`** and is re-resolved against the live port roster and identity-checked
(board-type tag in the FTDI's USB serial, e.g. `hio-core-module-…` / `bc-usb-dongle-…`, or a
pinned `usb_serial`) before anything is flashed: a missing or wrong board fails fast with
instructions instead of hanging on a dead port or flashing the wrong device.

The power group requires a real PPK2 (the sidecar's stub is opt-in only, `TOWER_PPK2_STUB=1`)
and fails if the board reads as USB/VBUS-powered (median < 1 µA): keep only a data-only FTDI
attached during power runs.

`--test-threads=1` (baked into the `just` recipes) is load-bearing: the serial ports are
exclusive, so bench tests must not run concurrently.

The three groups on the product firmware (the Dongle with `radio_gateway`, the Core with a taf
node app; no bridge, the tests speak the management channel on both consoles):

| Group | Node | What it holds |
|-------|------|---------------|
| `tests/gateway.rs` | `radio_button` | Cable provisioning, a click bridged as a typed uplink, a remote shell line through the downlink queue, the noise floor stream; the gateway's stack peak with a full registry |
| `tests/listening.rs` | `radio_actuator` | A listening node takes a `set` and a remote shell line at once: queued to answered within 2.5 s. Its key is replaced within 20 s and the next command goes under the new one. It restarts five times with a command waiting for it, which is answered within 2.5 s of its first uplink (it may arrive before that). On `us915` also (with one restart): the node's first uplink within 100 s of its boot (it found the hop schedule), then 24 sets in a row, every hop channel used and the busiest within 150 ms of the mean airtime (`gateway status`) |
| `tests/sleeping.rs` | `radio_button` | OTA pairing without hands (`PairingOpen` on the gateway, `JoinOpen` on the node: each names the other, the node registered as a sleeping one, its `Info` under the new key, though the next window opens the moment the gateway has the node); a `set` queued while the node sleeps waits for the node's own next uplink, goes out in its window and is confirmed by the settings report, within the node's longest silence (`heartbeat` 60 s + `sample-period` 5 s for the run, put back afterwards); a new key asked for while it sleeps, in place after that next uplink; `node status` right after a reset names the node and its gateway |
| `tests/rogue.rs` | `radio_actuator` | An attacker in range: a third board (`[rogue]` in the fixture, [bench.md](bench.md)) records a relay switched on and off, sends it again, sends forged variants of it, noise, pairing requests in the node's name with the gateway's window closed and open, and made-up acknowledgements. Nothing is accepted (no forged frame even authenticates), a real `set` works right after each attack, neither board restarts, replays and refused pairing requests are logged within their rate limit. With the Dongle on `us915` another test runs instead: one forged hop beacon while the node looks for the schedule, and the node still finds its gateway. Skipped, with a note, on a bench without that board |

One more group needs the Core alone, no Dongle (`bench_or_fail_core`): `tests/modules.rs`, the
Core Module carrying a Climate, a CO2 and a Relay Module. `radio_climate` must find every sensor
and read plausible values from each, a CO2 reading from the LP8 included (after the capacitor's
first charge, a minute); `radio_actuator` must find the Relay Module, pulse its relay to the boot
state and switch it back and forth with simulated clicks. `modules` under `[core]` in `hil.toml`
says what is on the board: the test of a module that is not named there is skipped, with a note.

One group alone: `cargo test --test sleeping -- --ignored --test-threads=1 --nocapture` in `hil/`.
The band of these groups is the Dongle's: its `band` setting, which survives the flashing
(`tower exec -d <dongle port> "system settings set band=us915"`, or `eu868`), read with
`Describe` and handed to the node with its credentials. On `us915` a node is first heard up to 24 s
after its boot (it has to find the hop schedule) and the groups wait for that; `rogue` has
a test for each band (on `eu868` the attacker can listen on one channel).
The Dongle of a bench that also serves a bridge is flashed and its registry entry of the Core
replaced by these groups: stop the bridge first, and name the node again afterwards.

## The wire format (one source tree)

The harness depends on `tower-protocol` **by path** (the root workspace's `crates/protocol`),
the very source the firmware and the `tower` CLI build. postcard is not self-describing, so a
schema mismatch would silently mis-decode the frames the tests assert on; with one source tree
that cannot happen at build time. It can still happen at run time against a board flashed from
another checkout (or built from one via `TOWER_FIRMWARE_DIR`): every console frame carries the
firmware's schema tag, and the harness fails fast on a foreign one ("the device's console frames
carry schema tag ..."); rebuild and reflash from the same checkout. Finding a port and the board behind
it, opening it and the reset pulse are the host libraries' (`crates/host`, `crates/flasher`), the ones
`tower` itself uses.

The library is small: `bench` (the roster, identity, flashing), `firmware` (building an image),
`console` (the decoded console, the shell, the management channel), `replies` (what the tests read out
of the shell's answers) and `ppk2` (the current sidecar).
