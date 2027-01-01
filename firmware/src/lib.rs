//! HARDWARIO TOWER Firmware SDK: reusable building blocks for the Core Module
//! (STM32L083CZ), built on [Embassy](https://embassy.dev).
//!
//! Each module is an independent block; [`board`] provides the common one-line
//! board init. See `examples/` for per-block samples and ready-made apps;
//! build and flash one with `just flash <name>`.
//!
//! Blocks:
//! - [`board`]: [`Board::take`](board::Board::take) + the [`app!`] macro: the common
//!   one-line entry (clock, console, EXTI, radio pins, USB-aware low power).
//! - [`console`]: serial console + `log` backend (level + uptime timestamp); a USB CDC-ACM
//!   port on the rev 1.3 board (feature `core-module-r1`).
//! - [`sysboot`]: the ROM bootloader: the rev 1.3 board's reboot into its USB DFU, and a clean
//!   start after the bootloader jumped to the application.
//! - [`shell`]: RouterOS-style interactive shell + declarative EEPROM-backed settings
//!   framework; pairs with [`console`] and the `tower` host CLI.
//! - [`led`]: non-blocking single-LED blink dispatcher (background + instant).
//! - [`button`]: debounced button (click/hold), EXTI-gated or polled.
//! - [`executor`]: the main loop every app runs on, with the sleep in STOP between its wakes;
//!   [`timebase`]: embassy's time on the LSE crystal, awake and in STOP.
//! - [`power_module`]: the TOWER Power Module's relay (header P0).
//! - [`power`]: the SDK's USB-presence-gated STOP policy (implemented in `console`).
//! - [`radio`]: SPIRIT1 sub-GHz radio stack (driver + AES-CCM + network layer).
//! - [`tmp112`]: TMP112 temperature sensor driver (HAL-independent).
//! - [`lis2dh12`]: LIS2DH12 accelerometer: orientation/dice + tilt interrupt.
//! - [`pir`]: the TOWER PIR Module (Excelitas DigiPyro): motion events that wake the MCU from STOP,
//!   or the raw pyroelectric signal.
//! - [`storage`]: EEPROM non-volatile storage: raw byte area + a key-value store (raw or postcard values).
//! - [`ws2812`]: WS2812B/SK6812 strip driver (timer PWM + DMA).
//! - [`strip_player`]: the effects render loop with its `strip` shell commands (`led_strip`,
//!   `radio_control`).
//! - [`strip`]: addressable-LED effects (rainbow, chase, …) with brightness+gamma.
//! - [`lcd`]: the TOWER LCD Module (128 x 128 memory LCD, buttons, RGB LED, gesture sensor) with
//!   the [`hmi`] framework: drawing, Spleen fonts, images, declarative menus, button gestures.
//! - [`hmi`]: the hardware-free HMI core (`tower-hmi`, re-exported).
//! - [`taf`]: the TOWER Application Framework: the runtime every standard radio app shares
//!   (pairing, uplinks, downlinks, settings, time), driven by the property tables.
//! - [`i2c`]: the board's I²C2 bus as a `Copy` handle shared by several drivers.
//! - [`tca9534a`]: TCA9534A I/O expander driver; [`apds9960`]: APDS-9960 gesture sensor driver.
//! - [`climate_module`]: the TOWER Climate Module (humidity, illuminance, pressure), over the
//!   part drivers [`sht20`], [`sht30`], [`opt3001`] and [`mpl3115a2`].
//! - [`co2_module`]: the TOWER CO2 Module (a Senseair LP8 behind the [`sc16is740`] UART bridge).
//! - [`relay_module`]: the TOWER Relay Module (a latching relay on an I/O expander).

#![no_std]

pub mod apds9960;
pub mod board;
pub mod bootguard;
pub mod button;
pub mod climate_module;
pub mod clock;
pub mod co2_module;
pub mod console;
pub mod crashlog;
pub mod executor;
pub mod i2c;
pub mod lcd;
pub mod led;
pub mod lis2dh12;
pub mod mpl3115a2;
pub mod opt3001;
pub mod outlined;
pub mod pir;
pub mod power;
pub mod power_module;
pub mod radio;
pub mod relay_module;
pub mod sc16is740;
pub mod shell;
pub mod sht20;
pub mod sht30;
pub mod stack;
pub mod storage;
pub mod strip;
pub mod strip_player;
pub mod sysboot;
pub mod taf;
pub mod tca9534a;
pub mod timebase;
pub mod tmp112;
pub mod watchdog;
pub mod ws2812;

pub use embassy_executor::Spawner;
/// The hardware-free HMI core (the `tower-hmi` crate): drawing, fonts, images, menus, input.
pub use tower_hmi as hmi;

/// Define an application entry point with the common boilerplate handled.
///
/// Wraps your `async fn run(b: Board)` with the STOP-mode executor + reset entry and the
/// always-on board setup ([`board::Board::take`]: clock, console, TMP112 one-shot). It also
/// **serves the interactive [`shell`] by default**, over the shared EEPROM
/// [`Nv`](crate::storage::Nv) handle, so the app can drive `Net` on the same `b.kv`
/// alongside it. The whole app is then just:
///
/// ```ignore
/// #![no_std]
/// #![no_main]
/// use tower::{app, board::Board};
///
/// async fn run(mut b: Board) {
///     // use b.spawner, b.tmp112, b.led, b.button, b.accel_int, b.kv, b.strip_* …
/// }
/// app!(run);                                    // base shell (system resource, settings, …)
/// // app!(run, commands: CMDS, settings: SETS); // + an app command tree / settings
/// // app!(run, no_shell);                       // opt out (app owns console RX, or stays minimal)
/// ```
///
/// The shell is served **before** `run`, so it claims the console RX while still free; an app
/// that reads the console RX itself must use `no_shell`.
#[macro_export]
macro_rules! app {
    // Default: serve the base SDK shell (over the shared EEPROM KV), then run.
    ($run:path) => {
        $crate::app!(@entry $run, |b: &$crate::board::Board| {
            $crate::shell::serve(b.spawner, b.kv);
        });
    };
    // Serve the shell with an app command tree + settings, then run.
    ($run:path, commands: $cmds:expr, settings: $sets:expr) => {
        $crate::app!(@entry $run, |b: &$crate::board::Board| {
            $crate::shell::serve_ext(b.spawner, b.kv, $cmds, $sets);
        });
    };
    // Serve the shell with an app command tree (no extra settings), then run.
    ($run:path, commands: $cmds:expr) => {
        $crate::app!(@entry $run, |b: &$crate::board::Board| {
            $crate::shell::serve_ext(b.spawner, b.kv, $cmds, &[]);
        });
    };
    // Run with NO shell: the app owns the console RX, or stays minimal.
    ($run:path, no_shell) => {
        $crate::app!(@entry $run, |_b: &$crate::board::Board| {});
    };

    // Internal: emit the embassy entry. `$setup` (a closure taking `&Board`) runs after the
    // board + console are up but BEFORE `run`, so the shell claims the console RX while it is
    // still free. The board is then moved into the app's `run`.
    (@entry $run:path, $setup:expr) => {
        #[embassy_executor::main(
            executor = "tower::executor::Executor",
            entry = "cortex_m_rt::entry"
        )]
        async fn __tower_app(spawner: $crate::Spawner) {
            // Paint the free stack from the shallow boot frame (before any deep call), so
            // `system stack print` can later report a measured high-water mark. Cheap (one
            // sentinel fill of unused RAM) and the first thing that runs so it covers everything.
            // It first reads the PREVIOUS boot's paint (RAM survives a warm reset): an IWDG reset
            // with the paint consumed to the bottom files a `stack-overflow` crash record, the
            // only trace a flip-link overflow (core lockup, no handler) can leave. Must run before
            // `Board::take`, whose `board::init` clears the reset-cause flags it reads.
            $crate::stack::paint();
            let mut board = $crate::board::Board::take(spawner);
            // Background EEPROM maintenance (incremental compaction + dead-half pre-blanking),
            // on by default so the multi-second synchronous flip stall can't land mid-operation
            // (docs/firmware/storage.md). Event-driven: costs an idle node zero wakeups.
            $crate::storage::spawn_maintenance(spawner, board.kv);
            // Bump + persist the per-boot session id (Hello session_id) before the console
            // emits its first Hello (the manager task only polls at the first await below).
            // Passes the spawner so the boot-loop guard can arm its healthy-uptime task.
            $crate::console::init_session(board.kv, spawner);
            // Uniform startup banner, naming this example/app (the `just flash <name>` target).
            $crate::console::boot_banner(option_env!("CARGO_BIN_NAME").unwrap_or("app"));
            // If the previous boot ended in a panic/HardFault, the reset-surviving breadcrumb
            // holds it; report it now (one ERROR frame) and cache it for system crash print.
            $crate::console::emit_crash_report();
            let __setup = $setup;
            __setup(&board);
            // Common TOWER power-on LED signature (500 ms off → 2 s on → 500 ms off).
            // Runs after the SDK is up (console/shell serving, so the host link is
            // live throughout) and before the application's `run`: every board, every
            // app, the same 3 s boot indication.
            $crate::board::Board::boot_indicator(&mut board).await;
            $run(board).await
        }
    };
}
