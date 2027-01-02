# HARDWARIO TOWER Firmware SDK (Embassy)

An [Embassy](https://embassy.dev) firmware SDK for the **HARDWARIO TOWER Core Module** (STM32L083CZ),
the `firmware/` directory of the [hardwario/tower](https://github.com/hardwario/tower) monorepo. The
package is `tower-sdk`; its library is the crate `tower` (`use tower::...`). The crate is a **library**
of reusable blocks (LED, button, TMP112 thermometer, LIS2DH12 accelerometer, the TOWER modules,
addressable-LED strip, a framed host↔target **console** (logs/events/shell), EEPROM storage, sleep in
STOP) plus a **SPIRIT1 sub-GHz radio stack** (secured AES-128-CCM network layer: confirmed delivery,
replay protection, bulk transfer, OTA pairing); flashable programs live in
[`examples/`](../../firmware/examples), [`bench/`](../../firmware/bench) and
[`apps/`](../../firmware/apps) and are built and flashed by name with [`just`](https://just.systems).
Apps link to the full 192 KB flash at `0x0800_0000`. Each subsystem has a guide:
[`docs/firmware/console.md`](console.md), [`docs/firmware/radio.md`](radio.md),
[`docs/firmware/storage.md`](storage.md), [`docs/firmware/gateway.md`](gateway.md) (the push-button +
gateway product), [`docs/firmware/hmi.md`](hmi.md) (the LCD Module and the HMI framework),
[`docs/firmware/modules.md`](modules.md) (the Climate, CO2, Relay and Sensor Modules, the VOC-LP Tag),
[`docs/firmware/strip.md`](strip.md) (the LED strip: driver, effects, the `led_strip` app),
[`docs/firmware/pir.md`](pir.md) (the PIR Module: the DigiPyro detector, its timing, tuning), and
[`docs/firmware/taf.md`](taf.md) (taf, the application framework the radio apps are built on).

| | |
|---|---|
| MCU | STM32L083CZ (Arm Cortex-M0+) |
| Target | `thumbv6m-none-eabi` |
| Clock | sysclk = HSI16 (16 MHz); RTC ← LSE 32.768 kHz crystal (PC14/PC15), STOP-mode wake |
| LED | PH1, active-high |
| Button | PA8, active-high (external pull-down), EXTI |
| I2C | I2C2, PB10/PB11 (AF6), 100 kHz; TMP112 @ `0x49`, LIS2DH12 @ `0x19` |
| Accelerometer | LIS2DH12, INT1 → PB6 (EXTI); orientation/dice + tilt |
| Console | USART1, TX PA9 / RX PA10, 115200 8N1 (behind the FT231X USB-UART bridge); framed host↔target link (logs/events/shell), see [`docs/firmware/console.md`](console.md). Rev 1.3 board (`core-module-r1`): a USB CDC-ACM port on PA11/PA12 instead |
| RGB strip | WS2812B/SK6812 on PA1 (TIM2_CH2 PWM + DMA1_CH3), see [`docs/firmware/strip.md`](strip.md) |
| EEPROM | 6 KB byte-addressable data EEPROM @ `0x0808_0000` (no erase, ~100k+ cycles) |
| USB sense | VBUS on PA12; gates STOP (stay awake while plugged in). Rev 1.3 board: no VBUS line, a pulse of the USB D+ pull-up finds the host |
| Radio | SPIRIT1 (SPSGRF), SPI1 on PB3/PB5/PB4, CS PA15, SDN PB7, nIRQ PA7 (EXTI); EU 868 / US 915 (runtime-switchable); see [`docs/firmware/radio.md`](radio.md) |
| PIR Module | Excelitas PYQ 1648 DigiPyro: SERIN on P8 (PB0), DIRECT LINK on P9 (PB2, EXTI line 2), swapped on the module's rev 1.1 (the driver tries both); see [`docs/firmware/pir.md`](pir.md) |
| Header bus | SPI2 on P14/P13/P12/P15 (PB13 SCK, PB15 MOSI, PB14 MISO, PB12 CS; DMA1_CH7/CH6), `INT` on PC13 (EXTI); used by the LCD Module, see [`docs/firmware/hmi.md`](hmi.md) |

## Quick start

```sh
# One-time: cargo install --locked just flip-link cargo-binutils
#           (Rust 1.101.0 + thumbv6m + llvm-tools come from the repo-root rust-toolchain.toml)
#           install the `tower` CLI for UART flashing + console: `just install-cli` at the
#           repo root (= cargo install --locked --path cli)
#           (add probe-rs-tools only for SWD `cargo run`; tower UART flashing doesn't need it)
# Run these inside firmware/, or from the repo root as `just fw <recipe>`.
just examples                  # list example names      (just apps → product names)
just run example thermometer    # build + flash an example, then open the console TUI from boot
just run app radio_button  # same, for a ready-made TOWER IoT Kit product (apps/)
tower logs                      # re-attach to a running MCU's framed console (no reset)
```

## Module layout

What an app uses is at the top of `src/`; what it uses through a module of the kit, and what it runs on,
in the directories:

| Module | Responsibility |
|---|---|
| `src/lib.rs` | `app!`, the entry of every program: it starts the executor and the board, and hands the app its resources |
| `src/board.rs` | `Board`, those resources (pins, buses, the store, the radio's pins), the clocks, the chip's identity |
| `src/rng.rs` | Random numbers: the hardware generator, for keys without a fallback |
| `src/led.rs`, `src/button.rs` | The LED's patterns (a looping background, a sequence that goes before it); the debounced button (press, release, click, hold), which sleeps while nobody presses it |
| `src/console.rs` | The framed host↔target console (`tower-protocol`): `log` backend, `print!` / `println!`, `event`s, the shell's and the management channel's frames, over DMA; the cable brings it up and takes it down; see [`console.md`](console.md) |
| `src/shell.rs`, `src/settings.rs` | The RouterOS-style command line with TAB completion answered by the device, which an app extends with its own command tree; named values in the EEPROM, of the property tables' types; see [`console.md`](console.md) |
| `src/storage.rs` | The data EEPROM: the key-value store (`Kv`: an append-only log with a CRC on every record, typed records tagged with their schema), a namespace per user, and a raw byte area; see [`storage.md`](storage.md) |
| `src/i2c.rs` | The board's I2C2 bus as a `Copy` handle that every driver takes; a transfer ends after 25 ms at the latest, and a bus that a chip holds low is clocked free |
| `src/radio/` | The SPIRIT1 sub-GHz stack: chip driver (SPI, state machine, CSMA, sleep), RF configuration, hardware AES-128-CCM, duty governor, and the secured network layer (`net`) with per-peer keys, confirmed delivery, replay protection, bulk transfer, OTA pairing and frequency hopping; see [`radio.md`](radio.md) |
| `src/taf/` | **taf**, the TOWER Application Framework's runtime: radio, pairing, settings from the property tables, reports and heartbeat, downlinks (sets, time, remote shell), the two node classes; see [`taf.md`](taf.md) |
| `src/modules/` | The TOWER modules: `climate`, `co2`, `voc`, `relay`, `sensor` ([`modules.md`](modules.md)), `power` (the Power Module's relay), `pir` ([`pir.md`](pir.md)), `lcd` (flushes over SPI2 and DMA, buttons, RGB LED, backlight, swipes, menus, the `lcd` commands; with `tower::hmi`, [`hmi.md`](hmi.md)) |
| `src/drivers/` | The chips on those modules and on the Core Module, each over any `embedded_hal::i2c::I2c` and with one interface (`present`, `trigger`, `ready`, `read`, `shutdown`; values in the property tables' units): `tmp112`, `lis2dh12`, `atsha204a`, `sht20`, `sht30`, `opt3001`, `mpl3115a2`, `sc16is740`, `sgpc3`, `tca9534a`, `apds9960`; and `ws2812`, the strip's (TIM2 PWM fed by DMA from a 256 B ring: 576 B of levels for 144 RGBW pixels, cancel-safe, cut cleanly by an EEPROM write) |
| `src/node_pages.rs` | The pages that every node with an LCD Module has: pairing, its addresses, the factory reset |
| `src/strip.rs`, `src/strip_player.rs` | The LED strip: the `tower-strip` effects on the `ws2812` driver, with the render settings; the player that `led_strip` and `radio_actuator` share, with its settings and `strip` commands; see [`strip.md`](strip.md) |
| `src/watchdog.rs` | The independent watchdog and its feeder |
| `src/rt/` | What an app runs on and does not see: `boot` (the start), `executor` (the main loop with the sleep in STOP), `timebase` (embassy's time on the LSE crystal), `clock`, `power` (what keeps the MCU out of STOP), `stack`, `crashlog`, `bootguard`, `sysboot`; see *Low power* |

The SDK builds on the monorepo's shared `no_std` crates, all **path dependencies** in
[`Cargo.toml`](../../firmware/Cargo.toml): [`tower-protocol`](../../crates/protocol) (the console wire
format: COBS + CRC + postcard), [`tower-kv`](../../crates/kv) (the EEPROM key-value codec behind
`storage::Kv`), [`tower-net`](../../crates/net) (the network layer's security decision kernels),
[`tower-radio`](../../crates/radio) (hardware-free radio timing / CCM / compliance arithmetic; the
SPIRIT1 driver itself is `src/radio/`), [`tower-gateway`](../../crates/gateway) (the gateway app's node
registry + downlink queue core), [`tower-shell`](../../crates/shell) (the shell's parser, PRNG,
pagination and completion kernels) and [`tower-modules`](../../crates/modules) (the module drivers'
conversions, the LP8's frames, the relay's bridge patterns). Their host tests run with `just test`
(here) or from the repo root. Because the [`tower`](../../cli) CLI and the [HIL harness](../../hil)
build the very same `crates/protocol` source, the two ends of the console link cannot drift at build
time (postcard is not self-describing, so that matters); after a wire change, reflash the board and
reinstall the CLI.

### LED indication

[`led`](../../firmware/src/led.rs) runs a dispatcher task that owns the pin (`led::init`). The app
holds a cheap, copyable `Led` handle:

- `set_background(Some(pattern))`: a looping status pattern (`None` clears it).
- `play(sequence)`: a one-shot sequence that **preempts** the background, plays
  once, then the background resumes.
- `set_switch_delay(d)`: the off-gap inserted before an instant sequence
  interrupts a running background, so the two read as distinct (default 250 ms).

Patterns are `'static` slices of `Step` (`Step::on(ms)` / `Step::off(ms)`). The
`blinky` example sets a ~2 s heartbeat background and plays a double-blink every
5 s that preempts it; `button` flashes the LED on click/hold. A background
pattern wakes the MCU once per period even on battery, so clear it when
minimizing STOP power.

## Low power

The firmware runs on the SDK's own executor ([`executor`](../../firmware/src/rt/executor.rs)) and
`embassy-time` driver ([`timebase`](../../firmware/src/rt/timebase.rs)), not on those of embassy-stm32
(0.6.0): its low-power support for the STM32L0 lost the interrupt of a pin that ended a STOP, ran on
at an eighth of the speed after it, and cost 12 KB of flash. `app!` sets both up; an app writes plain
`async` code and awaits.

Whenever every task is idle, the executor puts the core into STOP, on the low-power regulator, with
VREFINT off (the rev 1.3 board keeps it on for its USB clock). `embassy-time` counts the LSE crystal
(32.768 kHz) all the time: with TIM22 while the core runs, with the **RTC** in a STOP, whose wake-up
timer ends the STOP when the next timer is due. So during an idle gap the MCU draws ~µA rather than
~hundreds of µA, a wait of any length is safe, and the time is the crystal's (±20 ppm) however often the
board sleeps. (One thing disturbs this crystal: ST's errata ES0292, 2.1.11, asks not to toggle PC13, the
TOWER header's `INT` line. The LCD Module's gesture sensor pulls it a few times per swipe; a module that
signals there all the time would cost accuracy.) A gap under 2 ms is slept in WFI. The TMP112 is
independently low-power: it is off but for a conversion, which keeps it at ~1 µA, and `Tmp112::measure`
sleeps through that conversion (26 ms) and the wake of the crypto chip on the same bus.

**What keeps the core out of STOP** is a peripheral that works on a clock, for as long as its clock is
enabled (`power::clock_needed` reads the RCC): the console's USART, the USB of the rev 1.3 board, the
LED strip's TIM2 (the strip's driver keeps it on, so an app with a strip never gets to STOP), the ADC,
the DAC, the RNG, the other timers and UARTs. The executor then sleeps in WFI. The SPI and I2C buses,
the AES and the CRC unit do not count, as they may stay enabled and the CPU moves their data; a driver
that leaves that to the DMA holds a `power::Awake` meanwhile, as the LCD's does.

While USB is connected the board keeps itself awake via the console:
[`Board::take`](../../firmware/src/board.rs) auto-spawns the USB-gated
[`console::manager`](../../firmware/src/console.rs), which builds the console UART whenever VBUS (PA12)
is high. Unplug and the manager **drops** the UART, and the board sleeps in STOP; a PA12 edge (or the
manager's look at it every 3 s) brings the console back on plug-in. Every app gets this for free; see
[`docs/firmware/console.md`](console.md).

**A cabled board never gets to STOP**, so a bench of cabled boards does not test it. Two things do:

- `just run example stop_wake`: with the cable in, it takes the console down by itself, sleeps, is
  woken by timers and by the radio's interrupt, and checks that the CPU's clock stood still meanwhile,
  that every wake kept its event and ran at full speed, and that the time is right.
- The feature `bench-unplug` (r2 board) adds the shell command `system unplug <seconds>` to any app: the
  board behaves as if the cable were out for that long, then says how long it was awake, how many STOPs
  there were and how far its time is off the crystal. What it was awake for is what the battery pays
  for, next to the radio (without a power profiler, the figure to compare two versions by).
  `TOWER_FEATURES=bench-unplug just flash app radio_climate`.

`config.enable_debug_during_sleep` in [`board::init`](../../firmware/src/board.rs) is `false`: gating
the debug clock domain is what actually lowers STOP current. Set it to `true` if you need SWD/RTT to
stay alive while stopped (e.g. for `probe-rs`), at much higher STOP current. With `false`, an attached
debug probe loses the core during STOP; measure real current standalone.

## Examples and applications

Flashable programs are of three kinds:

- **Examples** in [`examples/`](../../firmware/examples): complete programs, each of which shows one
  block. Start here. Add your own by dropping a `.rs` there; cargo picks it up by itself.
- **Bench programs** in [`bench/`](../../firmware/bench): known-answer checks, stress tests and
  instruments for the HIL bench and for bringing up a board. Cargo builds them as examples, too, so
  `just build example <name>` takes either; each has its `[[example]]` in `Cargo.toml`.
- **Applications** in [`apps/`](../../firmware/apps): the TOWER IoT Kit **products**. The radio nodes are
  built on **taf**, the TOWER Application Framework, and [`docs/firmware/taf.md`](taf.md) lists and
  describes them; `radio_gateway` is the gateway they talk to ([`gateway.md`](gateway.md)). `lcd_games`
  is five small games on the LCD Module (buttons, swipes and tilt as controls; [`hmi.md`](hmi.md)), and
  `led_strip` an LED strip controller: every effect, live control over the shell (`strip effect fire`,
  `strip brightness 40`), settings in EEPROM ([`strip.md`](strip.md)). They are Cargo binaries:
  `just build app <name>`. Add one by dropping `apps/<name>.rs` and a `[[bin]]` in `Cargo.toml`.

`just examples`, `just bench` and `just apps` list the names. Those lists in the
[`justfile`](../../firmware/justfile) are kept by hand, so that its recipes run on every system;
`just lists`, run by CI, fails when they, or the two tables below, differ from the files.

The two-board programs are one file built twice: the node with the feature `role-node`, the gateway
without one (`TOWER_FEATURES=role-node just flash example net_confirmed`). Every program also builds
for the first Core Module (rev 1.3: native USB, no USB-UART bridge) with
`TOWER_FEATURES=core-module-r1`; its console is then a USB CDC-ACM port, and `tower flash` programs it
over the ROM bootloader's USB DFU ([`console.md`](console.md), "Core Module rev 1.3").

| Example | Shows |
|---|---|
| `blinky` | The `led` block: a background heartbeat and a blink that goes before it |
| `button` | The `button` block: log press, release, click and hold, flash the LED |
| `thermometer` | `tmp112`: log the temperature every 2 s |
| `accelerometer` | `lis2dh12`: the die face 1 to 6 as you turn the board; the tilt alert, if switched on |
| `storage` | `storage`: a key-value store in EEPROM (a raw boot counter, a postcard struct), which survives a reset |
| `watchdog` | The independent watchdog (IWDG) and its feeder |
| `i2c_scan` | Probe the I2C2 bus and log the addresses that answer, with the TOWER part each one usually is |
| `console_full` | The whole console: logs of every level, events and the shell together (`tower console`) |
| `events_demo` | Structured events between the logs (`tower events`) |
| `shell_demo` | The shell: its own commands, settings of every kind, an app's command and nested menu |
| `taf_tally` | `taf`: a radio app of one's own, with its own properties, on a bare Core Module; the host learns them from the node ([`taf.md`](taf.md), *Writing an app*) |
| `pir` | `pir`: motion events from the PIR Module, logged and flashed on the LED; a click steps the sensitivity |
| `strip` | `strip`: every effect on the 144-pixel RGBW TOWER LED strip (PA1), a channel-order test first, under a current limit |
| `strip_thermometer` | `strip` and `tmp112`: the temperature as a gliding bar, blue to red |
| `strip_tilt` | `strip` and `lis2dh12`: tilt the board for a spirit level or a rolling ball (a click switches) |
| `lcd_hello` | `lcd`: first light on the LCD Module, and the partial refresh ([`hmi.md`](hmi.md)) |
| `lcd_gallery` | The drawing API: fonts, primitives, images, text; it turns with the board |
| `lcd_input` | Every input of the LCD Module, with the LED's answer |
| `lcd_menu` | A declarative settings menu, its values in EEPROM |
| `lcd_thermometer` | A battery-friendly readout in big digits |
| `net_confirmed` | Node and gateway: confirmed delivery with ACK and retransmit ([`radio.md`](radio.md)) |
| `net_p2p` | Two equal peers (`role-peer-b` is the second): a confirmed exchange in both directions |
| `net_pairing` | Node and gateway: OTA pairing, where an X25519 key agreement gives both ends the node's key |
| `net_keyed_join` | Node and gateway: the keyed join (E4) under a per-node key that both ends hold |
| `net_bulk` | Node and gateway: a bulk transfer the receiver pulls chunk by chunk |
| `net_bulk_stream` | Node and gateway: the same from a source to a sink, 4 to 64 KB in constant RAM |
| `radio_fhss` | Node and gateway: the US 915 hopping link (FCC §15.247), found and followed |

| Bench program | Checks or measures |
|---|---|
| `crypto_aes_kat` | AES-128 ECB against FIPS-197 |
| `crypto_ccm_kat` | AES-128-CCM against an RFC 3610 vector, and a tampered frame |
| `crypto_frame_loopback` | The frame codec, the nonce and the CCM, there and back |
| `crypto_x25519_kat` | The pairing's crypto: X25519 against RFC 7748, the same cycles for every input, the handshake golden (key, tags), timing, stack high-water |
| `fhss_sweep` | The 80-channel plan: the synthesizer's lock on each, and the guard time it takes |
| `fhss_compliance` | The evidence for §15.247: the channel count, the airtime of each channel |
| `edge_recovery` | The radio out of an RX timeout, a stuck state, a full FIFO |
| `edge_rapid` | Node and gateway: confirmed sends back to back, counters that only rise |
| `edge_i2c_stuck` | The I²C bus freed from a chip that holds it low |
| `net_secure_ping` | Node and gateway: one sealed DATA frame end to end, below `Net` |
| `net_persist` | The TX counter's reserve after a reboot |
| `net_star` | A gateway and two nodes (the second with `role-node,node-2`): a key and a replay lane each |
| `net_collide` | The same three boards: two nodes send in the same millisecond; how many frames get through with each retry spread |
| `net_bulk_stress` | Node and gateway: several KB with a CRC-32, and the throughput |
| `net_rogue` | A hostile board without a key: it records, replays, forges, makes noise, asks to pair in a node's name, makes up acknowledgements and a hop beacon (`hil/tests/rogue.rs` runs it against the product apps) |
| `radio_id` | The SPIRIT1's device ID: SPI, CS and SDN work |
| `radio_state` | The READY and STANDBY transitions, and nIRQ |
| `radio_regdump` | The RF registers, read back after the configuration |
| `radio_cw` | Two boards: a bare carrier, seen in the other's RSSI |
| `radio_beacon` | Two boards: the raw link, with RSSI, LQI, SQI and AFC of each packet |
| `radio_linkdiag` | Two boards: the events and the FIFO of a transfer, traced |
| `radio_csma` | Two boards: CSMA holds a send while the other jams the channel |
| `radio_sleep` | Node and gateway: how long the radio takes back from SLEEP and from SHUTDOWN |
| `radio_band` | Node and gateway: 868 to 915 MHz and back while running |
| `radio_interop` | Node and gateway: random traffic for hours, with rules each frame must keep |
| `stop_wake` | The sleep in STOP with the cable in: every wake kept its event and ran at full speed, and the time is the crystal's (*Low power* above) |
| `lowpower` | The idle floor in STOP: parked for ever; flash over SWD, measure VDD with the probe off |
| `led_on` | A high current on purpose: the anchor of a power measurement |
| `lse_probe` | What each boot inherited: the reset's cause, the state of the RTC domain |
| `pir_signal` | The PIR detector's raw signal (peaks every 0.5 s, or the low pass, the temperature), to choose a threshold by |
| `lcd_swipe` | Every activation of the LCD Module's gesture sensor, to tune it by |
| `console_burst` | The console queue's limits: a line too long, a burst that overflows the queue |
| `console_panic` | The panic path: the last record, the reset, the breadcrumb after it |
| `kv_wipe` | Empty the EEPROM store of a board whose shell cannot be reached |

### Writing an app

The `app!` macro supplies the entry point and the setup of the board: the clocks, the serial console, the
store, the settings and the shell, the sensors put to sleep, and the sleep in STOP (see above). It logs a
uniform `booted: <name>` line, then hands you a [`Board`](../../firmware/src/board.rs) of ready
resources. A whole app is just:

```rust
#![no_std]
#![no_main]
use embassy_time::Timer;
use tower::drivers::tmp112::{self, Tmp112};
use tower::{app, board::Board};
use tower_protocol::props::Fixed;

async fn run(b: Board) {
    // b.spawner, b.led, b.button, b.i2c, b.accel_int, b.kv (EEPROM), b.radio, b.strip, b.header_spi ...
    let mut thermometer = Tmp112::new(b.i2c, tmp112::ADDR_VPLUS);
    loop {
        if let Ok(centi) = thermometer.measure().await {
            log::info!("{} °C", Fixed(centi.into(), 2));
        }
        Timer::after_secs(2).await;
    }
}
app!(run);
```

`app!(run, commands: COMMANDS, settings: SETTINGS)` adds the app's own shell commands and settings
(`shell_demo.rs`). A radio app is built on taf instead, which brings the pairing, the reports and the
settings over the radio ([`taf.md`](taf.md), *Writing an app*).

## Build / flash / logs

> **Firmware updates are wired, by design.** A device is programmed over its USB
> serial link (the STM32 system bootloader, driven by `tower flash`) or over SWD;
> there is no over-the-air update path. The trade is deliberate: the L083's full
> 192 KB flash goes to the application instead of being split into update slots,
> and the SDK carries no updater/bootloader code. Plan deployments accordingly:
> updating a fielded unit means plugging into it.

Prerequisites (one-time): `cargo install --locked just flip-link cargo-binutils`.
`flip-link` is the linker `.cargo/config.toml` selects (nothing links without it) and
`cargo-binutils` provides the `cargo objcopy`/`cargo size` that `just build` runs. The Rust
toolchain itself (1.101.0, the `thumbv6m-none-eabi` target, `rustfmt`/`clippy`/`llvm-tools`) is
pinned in the repo-root [`rust-toolchain.toml`](../../rust-toolchain.toml) and installed by rustup.
Add `probe-rs-tools` only for SWD flashing (`cargo run`). `just check` compile-checks the
library, every app and every example for the MCU; `just ci` runs every hardware-free firmware
gate (fmt, that build, the RAM budget, clippy, the two-board examples' other roles, rustdoc, the check
of the lists), exactly what CI's `firmware` job runs.

`firmware/` is its own Cargo workspace (the repo root's host workspace excludes it), so run
cargo **inside `firmware/`**: `.cargo/config.toml` (thumbv6m target, flip-link linker) is read
from the current directory, and `cargo build --manifest-path firmware/Cargo.toml` from the repo
root would silently skip it. From the root, `just fw <recipe>` runs any recipe here.

Build the images through `just`, not with a bare `cargo build`: the justfile exports
`CARGO_TARGET_THUMBV6M_NONE_EABI_RUSTFLAGS` with two `--remap-path-prefix` flags (cargo adds them
to `.cargo/config.toml`'s rustflags). Every panic location keeps its source file's path in
flash; remapped, a dependency's path reads `heapless-0.9.4/src/...` instead of the absolute one
under `~/.cargo/registry/src/index.crates.io-<hash>/`, and a shared crate's `crates/...` instead
of the checkout's absolute path. That is 2.1 to 3.1 KB per image, and an image is the same size
wherever it is built (the panic handler reports only a path's tail anyway). A bare `cargo build`
skips it, and `just ram-budget` fails on its images ("absolute source paths"). The release
workflow sets the same variable. Cargo's own `trim-paths` profile option would replace all this,
once it is stable.

`build`/`flash`/`run`/`size` take a kind (`example` or `app`) then the name:

```sh
just examples                        # list example names (just bench: the tests, just apps: the products)
just build example blinky            # → target/firmware.bin (+ size)
just flash example blinky            # build + flash over the UART bootloader (tower)
just flash app radio_button     # same, for a ready-made TOWER IoT Kit product (apps/)
just run   example thermometer       # build + flash, then open the console TUI (logs+events+shell)
tower logs                           # stream the framed console from the running MCU (the CLI directly)
just flash example blinky --no-verify  # extra args pass through to `tower flash`
```

Flashing + console use the [`tower`](../../cli) CLI (it programs the STM32L0 over the UART
bootloader and decodes the framed console); install it on your `PATH` with `just install-cli`
at the repo root (or grab a `v*` release archive). Set
`TOWER_DEVICE=/dev/cu.usbserial-XXXX` if more than one serial port is present.
`cargo run --release --example blinky` also flashes via the SWD probe-rs runner in
`.cargo/config.toml` if you use a J-Link/ST-Link instead.

`just build KIND NAME` runs `cargo objcopy` (`--example NAME` for `example`, `--bin NAME`
for `app`) → `target/firmware.bin` (linked at `0x08000000`). The console is **framed** (COBS+CRC+postcard), so use
`tower logs`; a raw serial terminal shows binary. `tower logs` reads without resetting
the MCU; **close it before flashing** (`tower flash` needs exclusive port access).

## Tweaking

App-level constants (sensor address, intervals, pixel count, LED patterns, …)
live in each `examples/*.rs` and are meant to be edited or copied. Common knobs:

- **TMP112 address**: `Tmp112::new(i2c, tmp112::ADDR_VPLUS)` (`0x49`, this board
  straps ADD0 → V+); also `ADDR_GND` (`0x48`), `ADDR_SDA`, `ADDR_SCL`.
- **Accelerometer**: `Lis2dh12::new(i2c, lis2dh12::ADDR)` (`0x19`);
  `Accel::dice()` → face 1-6; tilt is opt-in via the example's `TILT` const
  (`TiltConfig { sensitivity: Sensitivity::{Low,Medium,High,Ultra}, min_interval }`).
- **Strip**: `Strip::new(.., LedKind::Rgb | Rgbw, brightness)`; effects take a
  frame counter you advance.
- **Settings**: a value that people change belongs into the app's `SETTINGS`
  (`Setting::new(id, name, type, default)`): kept in the EEPROM, printed and set by
  `system settings`. See `examples/shell_demo.rs`.
- **Storage**: `b.kv` is a shared `Nv` handle over the EEPROM; take your app's own
  namespaced view with `let kv = b.kv.scope(NS_APP);` (a `Scoped`, keyed by a `u8`
  local so it can't collide with the SDK's namespaces). Then `kv.set_bytes(local,
  &x.to_le_bytes())` / `kv.get_bytes` for scalars, or `kv.set(local, &value)` /
  `kv.get::<T>(local)` for structs. Add a new `u8` local to persist new
  data without disturbing existing keys. See `examples/storage.rs`.
- **Clock & low power**: all in [`board::init`](../../firmware/src/board.rs): sysclk, RTC
  source, debug-during-sleep.
