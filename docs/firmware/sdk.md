# HARDWARIO TOWER Firmware SDK (Embassy)

An [Embassy](https://embassy.dev) firmware SDK for the **HARDWARIO TOWER Core
Module** (STM32L083CZ), the `firmware/` directory of the
[hardwario/tower](https://github.com/hardwario/tower) monorepo. The package is `tower-sdk`; its
library is the crate `tower` (`use tower::...`). The crate is a **library** of reusable blocks (LED,
button, TMP112 thermometer, LIS2DH12 accelerometer, addressable-LED strip, PIR motion detector, a
framed host↔target **console** (logs/events/shell), EEPROM storage, USB-gated low
power) plus a **SPIRIT1 sub-GHz radio stack** (secured AES-128-CCM network layer:
confirmed delivery, replay protection, bulk transfer, OTA pairing); flashable
programs live in [`examples/`](../../firmware/examples) and are built/flashed by name with
[`just`](https://just.systems). Apps link to the full 192 KB flash at `0x0800_0000`.
Each subsystem has a guide: [`docs/firmware/console.md`](console.md),
[`docs/firmware/radio.md`](radio.md), [`docs/firmware/storage.md`](storage.md),
[`docs/firmware/gateway.md`](gateway.md) (the push-button + gateway product),
[`docs/firmware/hmi.md`](hmi.md) (the LCD Module and the HMI framework),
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

The library (`src/lib.rs`) exposes these reusable blocks:

| Module | Responsibility |
|---|---|
| `src/button.rs` | Debounced button driver (click/hold) over any GPIO; `init_exti` (low-power, sleeps when idle) or `init_polled` (when the EXTI line is taken) |
| `src/console.rs` | Framed host↔target console (`tower-protocol`): `log` backend, `print!`/`println!`, structured `event`s, and chunked shell responses over an interrupt-driven UART, paired with the `tower` host CLI; see [`docs/firmware/console.md`](console.md) |
| `src/shell.rs` | RouterOS-style shell with target-authoritative TAB completion and a declarative, EEPROM-backed settings framework (`Str`/`Uint`/`Int`/`Bool`/`Enum`/`Addr`); apps deep-merge their own commands + settings via `serve_ext`; see [`docs/firmware/console.md`](console.md) |
| `src/lcd.rs` | The TOWER LCD Module: Sharp memory LCD (dirty-row flushes over SPI2 + DMA, software VCOM), buttons (PA8-gated), RGB LED patterns, backlight, APDS-9960 swipes, menu runner, `lcd` shell commands; with the `tower-hmi` framework (`tower::hmi`), see [`docs/firmware/hmi.md`](hmi.md) |
| `src/i2c.rs` | The board's I2C2 bus as a `Copy` handle shared by several drivers, with an async ATSHA204A re-sleep for bursts; a transfer ends after 25 ms at the latest, and a bus a chip holds low is clocked free |
| `src/tca9534a.rs`, `src/apds9960.rs` | TCA9534A I/O expander and APDS-9960 gesture sensor drivers (HAL-independent) |
| `src/led.rs` | Non-blocking LED blink dispatcher (background pattern + priority instant sequences) |
| `src/lis2dh12.rs` | LIS2DH12 accelerometer (HAL-independent): 10 Hz/normal mode, `dice()` orientation (1-6), and a hardware tilt/movement interrupt with selectable sensitivity + report `min_interval` |
| `src/pir.rs` | The TOWER PIR Module (Excelitas DigiPyro PYQ 1648 / 1548): writes the detection criteria over SERIN and reads them back over DIRECT LINK (bit-banged within the detector's timing), motion events that wake the MCU from STOP, or the raw band-pass / low-pass / temperature signal; see [`docs/firmware/pir.md`](pir.md) |
| `src/taf/` | **taf**, the TOWER Application Framework's runtime: radio, pairing, settings from the property tables, reports and heartbeat, downlinks (sets, time, remote shell), the two node classes; see [`docs/firmware/taf.md`](taf.md) |
| `src/power_module.rs` | The Power Module's relay (P0) |
| `src/climate_module.rs`, `src/co2_module.rs`, `src/relay_module.rs` | The Climate Module (humidity, illuminance, pressure), the CO2 Module (a Senseair LP8, powered per measurement) and the Relay Module (a latching relay pulsed through an I/O expander): everything off or asleep between uses, none of them has to be fitted; see [`docs/firmware/modules.md`](modules.md) |
| `src/sht20.rs`, `src/sht30.rs`, `src/opt3001.rs`, `src/mpl3115a2.rs`, `src/sc16is740.rs` | The parts under those modules, each HAL-independent over `embedded_hal::i2c::I2c`: humidity sensors, the light sensor, the barometer, the I2C UART bridge; their arithmetic and frames are host-tested in [`tower-modules`](../../crates/modules) |
| `src/strip_player.rs` | The LED strip player shared by `led_strip` and `radio_control`: the effects, their settings, the `strip` shell commands |
| `src/executor.rs`, `src/timebase.rs`, `src/clock.rs` | The main loop with the sleep in STOP, embassy's time on the LSE crystal through it, and the crystal's own clock (`now_ms`); see *Low power* |
| `src/power.rs` | The SDK's low-power (STOP) policy: what keeps the MCU out of STOP, the `Awake` guard, the bench's `system unplug`; the USB-presence gating itself lives in `console::manager` (see [`docs/firmware/console.md`](console.md)) |
| `src/storage.rs` | Non-volatile storage in the data EEPROM: a raw byte area (`read`/`write` at offset) and a key-value store (`Kv`); values are raw scalars or postcard structs, CRC-framed, updated in place |
| `src/strip.rs` | The LED strip: the `tower-strip` effects core (re-exported) on the `ws2812` driver; `Strip` = a frame of effects + the render settings (brightness, gamma, RGBW white, dithering, orientation, current limit), see [`docs/firmware/strip.md`](strip.md) |
| `src/tmp112.rs` | TMP112 driver, generic over `embedded_hal::i2c::I2c` (HAL-independent) |
| `src/ws2812.rs` | WS2812B/SK6812 strip driver (PA1): TIM2 PWM fed by DMA from a 256 B ring the highest-priority interrupt refills just in time (a 144-pixel RGBW frame costs 576 B of levels), RGB & RGBW, arbitrary length, cancel-safe, EEPROM writes cut a frame cleanly |
| `src/radio/` | SPIRIT1 sub-GHz radio stack: chip driver (SPI/state machine/CSMA/sleep), RF config, hardware AES-128-CCM, frame codec, EU duty governor, and a secured network layer (`net`) with per-peer keys, confirmed delivery, replay protection, bulk transfer and OTA pairing; see [`docs/firmware/radio.md`](radio.md) |
| `src/board.rs` | `Board::take()` + `app!`, the common entry: clock, console, TMP112→one-shot, EXTI, radio pins, and USB-aware low power (auto-spawns the USB-gated `console::manager`); logs a uniform `Example booted: <name>` banner and hands the app ready resources |

The SDK builds on the monorepo's shared `no_std` crates, all **path dependencies** in
[`Cargo.toml`](../../firmware/Cargo.toml): [`tower-protocol`](../../crates/protocol) (the console wire format:
COBS + CRC + postcard), [`tower-kv`](../../crates/kv) (the EEPROM key-value codec behind
`storage::Kv`), [`tower-net`](../../crates/net) (the network layer's security decision kernels),
[`tower-radio`](../../crates/radio) (hardware-free radio timing / CCM / compliance arithmetic; the
SPIRIT1 driver itself is `src/radio/`), [`tower-gateway`](../../crates/gateway) (the gateway app's
node registry + downlink queue core), [`tower-shell`](../../crates/shell) (the shell's parser,
PRNG, pagination and completion kernels) and [`tower-modules`](../../crates/modules) (the module
drivers' conversions, the LP8's frames, the relay's bridge patterns). Their host tests run with `just test` (here) or from
the repo root. Because the [`tower`](../../cli) CLI and the [HIL harness](../../hil) build the very
same `crates/protocol` source, the two ends of the console link cannot drift at build time
(postcard is not self-describing, so that matters); after a wire change, reflash the board and
reinstall the CLI.

### LED indication

[`led`](../../firmware/src/led.rs) runs a dispatcher task that owns the pin (any GPIO via
embassy's type-erased `Output`, with an `active_high` polarity flag). The app
holds a cheap, copyable [`Led`] handle:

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

The firmware runs on the SDK's own executor ([`executor`](../../firmware/src/executor.rs)) and
`embassy-time` driver ([`timebase`](../../firmware/src/timebase.rs)), not on those of embassy-stm32
(0.6.0): its low-power support for the STM32L0 lost the interrupt of a pin that ended a STOP, ran on
at an eighth of the speed after it, and cost 12 KB of flash. `app!` sets both up; an app writes plain
`async` code and awaits.

Whenever every task is idle, the executor puts the core into STOP, on the low-power regulator, with
VREFINT off (the rev 1.3 board keeps it on for its USB clock). `embassy-time` counts the LSE crystal (32.768 kHz) all the time: with TIM22 while the
core runs, with the **RTC** in a STOP, whose wake-up timer ends the STOP when the next timer is due.
So during an idle gap the MCU draws ~µA rather than ~hundreds of µA, a wait of any length is safe, and
the time is the crystal's (±20 ppm) however often the board sleeps. (One thing disturbs this crystal: ST's
errata ES0292, 2.1.11, asks not to toggle PC13, the TOWER header's `INT` line. The LCD Module's gesture
sensor pulls it a few times per swipe; a module that signals there all the time would cost accuracy.) A gap under 2 ms is slept in WFI.
The TMP112 is independently low-power: one-shot + shutdown keeps it at ~1 µA between conversions. An app
on batteries that shares the I2C bus reads it with `tmp112::oneshot(bus, address)`, which sleeps through
the waits that `Tmp112::oneshot` on the guarded bus spends awake (11 ms a reading).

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
- The feature `bench-unplug` (r2 board) adds the shell command `system unplug <seconds>` to any app:
  the board behaves as if the cable were out for that long, then says how long it was awake, how many
  STOPs there were and how far its time is off the crystal. What it was awake for is what the battery
  pays for, next to the radio (without a power profiler, the figure to compare two versions by). `TOWER_FEATURES=bench-unplug just flash app radio_climate`.

`config.enable_debug_during_sleep` in [`board::init`](../../firmware/src/board.rs) is `false`: gating
the debug clock domain is what actually lowers STOP current. Set it to `true` if you need SWD/RTT to
stay alive while stopped (e.g. for `probe-rs`), at much higher STOP current. With `false`, an attached
debug probe loses the core during STOP; measure real current standalone.

## Examples and applications

Flashable programs come in two kinds:

- **Examples**: each file in [`examples/`](../../firmware/examples) is a complete program that demonstrates
  one block. Add your own by dropping a `.rs` there. Cargo picks it up automatically
  (`just build example <name>`); also add an `@echo <name>` line to the `examples` recipe in the
  [`justfile`](../../firmware/justfile) so `just examples` lists it (that list is hand-maintained to keep the
  recipe OS-independent; `just lists`, run by CI, fails if it drifts from `examples/*.rs`).
- **Applications**: TOWER IoT Kit **products** in [`apps/`](../../firmware/apps). The radio nodes are
  built on **taf**, the TOWER Application Framework ([`docs/firmware/taf.md`](taf.md)), and behave
  alike (pairing, settings, reports, MQTT properties, and the temperature and tilt events every
  one of them has): `radio_button` (button gestures), `radio_climate` (the Climate Module's
  humidity, illuminance and pressure, the CO2 Module's CO2), `radio_motion` (PIR Module),
  `radio_control` (Power Module relay and LED strip, the Relay Module's relay; a listening node) and `radio_thermostat` (setpoint, weekly program,
  heating demand). `radio_gateway` is the radio↔serial bridge and node coordinator
  they talk to. `lcd_games` is five
  small games on the LCD Module (buttons, swipes and tilt as controls; see
  [`docs/firmware/hmi.md`](hmi.md)). `led_strip` is an LED strip controller: every effect, live
  control over the shell (`strip effect fire`, `strip brightness 40`, ...), settings in EEPROM (see
  [`docs/firmware/strip.md`](strip.md)). They're Cargo binaries:
  list them with `just apps`, build with `just build app <name>`. Add one by dropping
  `apps/<name>.rs` and a matching `[[bin]]` in `Cargo.toml`.

| Example | Demonstrates |
|---|---|
| `blinky` | The `led` block: background heartbeat + priority instant blink |
| `button` | The `button` block: log press/release/click/hold, flash the LED |
| `thermometer` | `tmp112`: log the temperature every 2 s |
| `accelerometer` | `lis2dh12`: report die face 1-6 as you turn the board; opt-in tilt alert |
| `strip` | `strip`: a tour of every effect on the 144-pixel RGBW TOWER LED strip (PA1), starting with a channel-order test, under a current limit |
| `strip_thermometer` | `strip` + `tmp112`: the temperature as a gliding bar, blue to red |
| `strip_tilt` | `strip` + `lis2dh12`: tilt the board for a spirit level or a rolling ball (click switches) |
| `pir` | `pir`: motion events from the PIR Module, logged and flashed on the LED; a click steps the sensitivity |
| `pir_signal` | `pir`: the detector's raw signal (band-pass peaks every 0.5 s, or low pass, temperature) for choosing a threshold |
| `taf_tally` | `taf`: a radio app of one's own, with its own properties, on a bare Core Module; the host learns them from the node ([`taf.md`](taf.md), *Writing an app*) |
| `storage` | `storage`: a key-value store in EEPROM (a raw boot counter + a postcard settings struct), surviving reset |
| `i2cscan` | Probe the I2C2 bus and log responding addresses, with the TOWER part each one usually is (diagnostic) |
| `lowpower` | Measure the SDK's STOP-mode idle floor: VBUS-gated STOP, parked forever; flash over SWD + measure VDD (probe detached) |
| `stop_wake` | The sleep in STOP, checked with the cable in: every wake kept its event and ran at full speed, and the time is the crystal's (see *Low power*) |
| `watchdog` | The independent watchdog (IWDG): periodic pet, and a deliberate stall to show the reset |

The radio stack adds the rest (`radio_*`, `net_*`, `crypto_*`, `edge_*`, `fhss_*`); `edge_i2c_stuck`
is the I²C bus's: a chip that holds it low, and the recovery. The
reference apps `radio_gateway`/`radio_node` are the happy path; see the full table
and protocol guide in [`docs/firmware/radio.md`](radio.md). Two-board examples are one
file built twice with a role feature, e.g. `TOWER_FEATURES=role-gateway just flash
example net_confirmed`. Every target also builds for the first Core Module (rev 1.3, native USB,
no USB-UART bridge) with `TOWER_FEATURES=core-module-r1`; its console is then a USB CDC-ACM port
and `tower flash` programs it over the ROM bootloader's USB DFU (see
[`docs/firmware/console.md`](console.md), "Core Module rev 1.3"). The console examples (`console_demo`, `console_full`,
`console_panic`, `events_demo`, `shell_demo`) exercise the framed console / shell (see
[`docs/firmware/console.md`](console.md)), and three are bench/diagnostic tools: `kv_wipe`
(factory-reset the EEPROM key-value store), `led_on` (a deliberately high-current anchor for
power measurements) and `lse_probe` (per-boot reset-cause / RTC-domain forensics).
`just examples` lists them all.

### Writing an app

The `app!` macro supplies the entry point and the always-on board setup:
clock, the serial console, the TMP112 put into one-shot (shutdown) mode, and
USB-aware low power (see above). It logs a uniform `Example booted: <name>` line,
then hands you a [`Board`](../../firmware/src/board.rs) of ready resources. A whole app is just:

```rust
#![no_std]
#![no_main]
use tower::{app, board::Board};

async fn run(mut b: Board) {
    // b.spawner, b.tmp112 (shut down), b.led, b.button, b.accel_int, b.kv (EEPROM), b.strip_* …
    loop {
        if let Ok(raw) = b.tmp112.oneshot().await {
            log::info!("{} raw", raw);
        }
    }
}
app!(run);
```

See `thermometer.rs` (≈12 lines of logic) for the minimal real example.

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
gate (fmt, that build, the RAM budget, clippy + the role-feature variants, rustdoc, the example
list check), exactly what CI's `firmware` job runs.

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
just examples                        # list example names      (just apps → product names)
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
- **LED / button polarity**: `led::Polarity::ActiveHigh` / `ActiveLow` (same for
  `button::Polarity`).
- **Accelerometer**: `Lis2dh12::new(i2c, lis2dh12::ADDR_DEFAULT)` (`0x19`);
  `Accel::dice()` → face 1-6; tilt is opt-in via the example's `TILT` const
  (`TiltConfig { sensitivity: Sensitivity::{Low,Medium,High,Ultra}, min_interval }`).
  The accelerometer shares the I2C bus with the TMP112; reclaim it with
  `b.tmp112.release()`.
- **Strip**: `Strip::new(.., LedKind::Rgb | Rgbw, brightness)`; effects take a
  frame counter you advance.
- **Storage**: `b.kv` is a shared `Nv` handle over the EEPROM; take your app's own
  namespaced view with `let kv = b.kv.scope(NS_APP);` (a `Scoped`, keyed by a `u8`
  local so it can't collide with the SDK's namespaces). Then `kv.set_bytes(local,
  &x.to_le_bytes())` / `kv.get_bytes` for scalars, or `kv.set(local, &value)` /
  `kv.get::<T>(local)` (postcard) for structs. Add a new `u8` local to persist new
  data without disturbing existing keys. See `examples/storage.rs`.
- **I2C speed / pull-ups**: `i2c_config.frequency`, `scl_pullup`/`sda_pullup`.
- **Clock & low power**: all in [`board::init`](../../firmware/src/board.rs): sysclk, RTC
  source, debug-during-sleep.
- **TMP112 conversion-wait**: `POLL_MS` × `POLL_TRIES` in `src/tmp112.rs`.
