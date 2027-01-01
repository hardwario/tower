//! A simulated board: the firmware's own files, compiled for the computer over the hardware of the crate
//! `tower_sim`. A [`World`](tower_sim::world::World) starts it; it is of no use alone.
//!
//! The module tree is the SDK's (`firmware/src/lib.rs`), under the name the apps know it by. What is not
//! taken from there by its path is hardware: the modules in this directory have the interface of their
//! namesakes in the SDK, as far as the files here use it.

// The firmware's own clippy run covers its files. Here they are private modules of a program, where these
// two find names that are the SDK's interface.
#![allow(clippy::wrong_self_convention, clippy::default_constructed_unit_structs)]

extern crate self as tower;
extern crate tower_sim as cortex_m;
extern crate tower_sim as embassy_stm32;

use embassy_executor::Spawner;
use tower_sim::device;
use tower_sim::link::App;

mod board;
mod bootguard;
mod clock;
mod control;
mod crashlog;
#[allow(dead_code, unused_imports)]
mod radio;
mod stack;
mod ws2812;

#[path = "../../../../../firmware/src/outlined.rs"]
mod outlined;

#[path = "../../../../../firmware/src/button.rs"]
#[allow(dead_code, unused_imports)]
mod button;
// (rustfmt would look for its `mod usb`, of the Core Module r1, at another place; the firmware's own
// `cargo fmt` covers the file.)
#[path = "../../../../../firmware/src/console.rs"]
#[allow(dead_code, unused_imports)]
#[rustfmt::skip]
mod console;
#[path = "../../../../../firmware/src/i2c.rs"]
#[allow(dead_code, unused_imports)]
mod i2c;
#[path = "../../../../../firmware/src/led.rs"]
#[allow(dead_code, unused_imports)]
mod led;
#[path = "../../../../../firmware/src/lis2dh12.rs"]
#[allow(dead_code, unused_imports)]
mod lis2dh12;
#[path = "../../../../../firmware/src/shell.rs"]
#[allow(dead_code, unused_imports)]
mod shell;
#[path = "../../../../../firmware/src/storage.rs"]
#[allow(dead_code, unused_imports)]
mod storage;
#[path = "../../../../../firmware/src/taf/mod.rs"]
#[allow(dead_code, unused_imports)]
mod taf;
#[path = "../../../../../firmware/src/tmp112.rs"]
#[allow(dead_code, unused_imports)]
mod tmp112;
#[path = "../../../../../firmware/src/watchdog.rs"]
#[allow(dead_code, unused_imports)]
mod watchdog;

#[path = "../../../../../firmware/apps/radio_button.rs"]
#[allow(unused_attributes)]
mod radio_button;
#[path = "../../../../../firmware/apps/radio_gateway.rs"]
#[allow(unused_attributes)]
mod radio_gateway;

/// The SDK's `app!`: the program's entry, `main`, which does in the same order what the module's does.
#[macro_export]
macro_rules! app {
    ($run:path, commands: $commands:expr, settings: $settings:expr) => {
        pub async fn main(spawner: embassy_executor::Spawner, name: &str) {
            let mut board = $crate::board::Board::take(spawner);
            $crate::storage::spawn_maintenance(spawner, board.kv);
            $crate::console::init_session(board.kv, spawner);
            $crate::console::boot_banner(name);
            $crate::console::emit_crash_report();
            $crate::shell::serve_ext(board.spawner, board.kv, $commands, $settings);
            $crate::board::Board::boot_indicator(&mut board).await;
            $run(board).await
        }
    };
}

#[embassy_executor::task]
async fn program(spawner: Spawner, app: App) {
    match app {
        App::Gateway => radio_gateway::main(spawner, "radio_gateway").await,
        App::Button => radio_button::main(spawner, "radio_button").await,
        App::Control => control::main(spawner, "radio_control").await,
    }
}

fn main() {
    let boot = device::start();
    device::run(|spawner| spawner.spawn(program(spawner, boot.app).unwrap()));
}
