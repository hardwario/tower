//! HARDWARIO TOWER Firmware SDK: reusable building blocks for the Core Module
//! (STM32L083CZ), built on [Embassy](https://embassy.dev).
//!
//! An app is one `async fn run(b: Board)` behind [`app!`]: the SDK has started the board by then and
//! hands over its resources. `firmware/examples/` has one for every block here, `firmware/apps/` the
//! products; `just run example blinky` builds, flashes and watches one.
//!
//! - [`app!`]: the program's entry; [`board`]: the resources an app gets (pins, buses, the store) and
//!   the chip's identity; [`rng`]: random numbers.
//! - [`led`], [`button`]: the Core Module's.
//! - [`console`]: the serial console with the `log` backend, a USB serial port on the Core Module rev
//!   1.3 (feature `core-module-r1`); [`shell`]: the command line that `tower shell` reaches on it, and a
//!   host over the radio; [`settings`]: named values in the EEPROM that it prints and sets.
//! - [`storage`]: the EEPROM: the key-value store and its raw bytes.
//! - [`radio`]: the SPIRIT1 sub-GHz radio: driver, AES-CCM, network layer, pairing, frequency hopping.
//! - [`taf`]: the TOWER Application Framework, which every standard radio app runs on: pairing, uplinks,
//!   downlinks, settings and time, from the app's property table.
//! - [`modules`]: the TOWER modules: Climate, CO2, LCD, PIR, Power, Relay, and the VOC-LP Tag;
//!   [`drivers`]: the chips on them and on the Core Module; [`i2c`]: the bus they share.
//! - [`hmi`]: drawing, fonts, images, menus and button gestures for the LCD Module; [`node_pages`]: the
//!   pages that every radio app with a screen has (menu, pairing, factory reset).
//! - [`strip`]: an addressable LED strip and its effects; [`strip_player`]: the render loop with its
//!   `strip` shell commands (`led_strip`, `radio_actuator`).
//! - [`watchdog`]: a reset for an app that hangs.
//! - [`rt`]: what the app runs on: the start, the main loop, sleep, time, crash records.

#![no_std]

pub mod board;
pub mod button;
pub mod console;
pub mod drivers;
pub mod i2c;
pub mod led;
pub mod modules;
pub mod node_pages;
pub mod radio;
pub mod rng;
pub mod rt;
pub mod settings;
pub mod shell;
pub mod storage;
pub mod strip;
pub mod strip_player;
pub mod taf;
pub mod watchdog;

pub use embassy_executor::Spawner;
/// The hardware-free HMI core (the `tower-hmi` crate): drawing, fonts, images, menus, input.
pub use tower_hmi as hmi;

/// The program's entry: `app!(run)` with your `async fn run(b: Board)`.
///
/// It starts the [`executor`](rt::executor) (the main loop, which sleeps in STOP between its wakes), brings
/// the SDK up ([`boot::start`](rt::boot::start): clocks, console, the store, the [`settings`], the
/// [`shell`]) and hands `run` the board's resources ([`board::Board`]). A whole app is then:
///
/// ```ignore
/// #![no_std]
/// #![no_main]
/// use tower::{app, board::Board};
///
/// async fn run(b: Board) {
///     // b.led, b.button, b.i2c, b.radio, b.kv ...
/// }
/// app!(run);                                        // the SDK's own shell commands and settings
/// // app!(run, commands: COMMANDS);                 // and the app's commands
/// // app!(run, commands: COMMANDS, settings: SETTINGS); // and its settings
/// // app!(run, no_shell);                           // no shell: the app reads the console itself
/// ```
#[macro_export]
macro_rules! app {
    ($run:path) => {
        $crate::app!(@entry $run, Some(&[]), &[]);
    };
    ($run:path, commands: $commands:expr) => {
        $crate::app!(@entry $run, Some($commands), &[]);
    };
    ($run:path, commands: $commands:expr, settings: $settings:expr) => {
        $crate::app!(@entry $run, Some($commands), $settings);
    };
    ($run:path, no_shell) => {
        $crate::app!(@entry $run, None, &[]);
    };
    (@entry $run:path, $commands:expr, $settings:expr) => {
        #[embassy_executor::main(executor = "tower::rt::executor::Executor", entry = "cortex_m_rt::entry")]
        async fn __tower_app(spawner: $crate::Spawner) {
            let name = option_env!("CARGO_BIN_NAME").unwrap_or("app");
            $run($crate::rt::boot::start(spawner, name, $commands, $settings).await).await
        }
    };
}
