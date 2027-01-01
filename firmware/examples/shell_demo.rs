//! shell_demo: the shell, its built-in commands and settings, plus app commands merged into the
//! tree at every level and app settings of every type.
//!
//! Drive with `tower shell` (TAB completes, the values after `=` too) or `tower exec "<line>"`:
//!   system settings print
//!   system settings set interval=60             (a number with a unit)
//!   system settings set offset=-1.5             (one with a decimal)
//!   system settings set mode=mesh               (one of a list of names)
//!   system settings set verbose=on              (on or off)
//!   system settings set tint=#ff8000            (a colour)
//!   system settings get offset                  (shows the value and the range)
//!   system hello                                (app command merged into system)
//!   radio status        radio test ping        (app's own nested subtree)
//!   export

#![no_std]
#![no_main]

use core::fmt::Write;

use embassy_time::{Instant, Timer};
use log::info;
use tower::settings::{self, Setting};
use tower::shell::{Args, Ctx, Entry, ShellResult};
use tower::{app, board::Board};
use tower_protocol::props::{self, Type};

/// App command `uptime` (top-level).
fn cmd_uptime(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    let s = Instant::now().as_micros() / 1_000_000;
    let _ = write!(ctx, "up {} h {} m {} s", s / 3600, (s % 3600) / 60, s % 60);
    ShellResult::Ok
}

/// App command merged **into the SDK's `system` menu** → `system hello`.
fn cmd_hello(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    let _ = write!(ctx, "hello: an app command living under the SDK's system menu");
    ShellResult::Ok
}

/// App command in the app's **own nested subtree** → `radio status`.
fn cmd_radio_status(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    let _ = write!(ctx, "radio: idle, last RSSI -71 dBm");
    ShellResult::Ok
}

/// Deeper still → `radio test ping`.
fn cmd_radio_ping(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    let _ = write!(ctx, "ping, pong (loopback)");
    ShellResult::Ok
}

/// App commands. They deep-merge with the SDK tree: `system` joins the SDK's `system`
/// menu; `radio` is a brand-new top-level subtree.
static APP_COMMANDS: &[Entry] = &[
    Entry::cmd("uptime", Args::None, cmd_uptime),
    Entry::menu("system", &[Entry::cmd("hello", Args::None, cmd_hello)]),
    Entry::menu(
        "radio",
        &[
            Entry::cmd("status", Args::None, cmd_radio_status),
            Entry::menu("test", &[Entry::cmd("ping", Args::None, cmd_radio_ping)]),
        ],
    ),
];

// The settings, one of each type. Their keys are the app's own from 0x10 on.
const INTERVAL: u8 = 0x10;
const VERBOSE: u8 = 0x11;
const MODE: u8 = 0x12;
const OFFSET: u8 = 0x13;
const TINT: u8 = 0x14;

const MODES: &[&str] = &["p2p", "star", "mesh"];

static SETTINGS: &[Setting] = &[
    Setting::new(INTERVAL, "interval", Type::number(1, 3600, 0, "s"), 5),
    Setting::new(VERBOSE, "verbose", Type::Bool, 0),
    Setting::new(MODE, "mode", Type::Enum(MODES), props::index(MODES, "star")),
    // (One decimal: the value 15 is 1.5 °C.)
    Setting::new(OFFSET, "offset", Type::number(-50, 50, 1, "°C"), 0),
    Setting::new(TINT, "tint", Type::Color, 0x00_80_FF),
];

async fn run(_b: Board) {
    // The shell with this app's commands and settings is served by `app!` below.
    info!("shell ready: try `system settings print` in `tower shell`");

    // Logs keep flowing alongside the shell on the same framed link.
    let mut n: u32 = 0;
    loop {
        info!("heartbeat #{}", n);
        if settings::is_on(VERBOSE) {
            info!("mode {}", MODES[settings::get(MODE) as usize]);
        }
        n = n.wrapping_add(1);
        Timer::after_secs(settings::get(INTERVAL) as u64).await;
    }
}

app!(run, commands: APP_COMMANDS, settings: SETTINGS);
