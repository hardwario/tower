//! The `lcd` shell commands: a test bench's and a developer's view of the module. Mount them in the app's
//! command tree:
//!
//! ```ignore
//! app!(run, commands: &[lcd::MENU]);
//! ```
//!
//! * `lcd press <left|right|both|core> [ms]`: a press held `ms` (default 100), recognized like a
//!   real one (console only: over the radio it would let anyone drive the UI);
//! * `lcd swipe <up|down|left|right>`: a decoded swipe (console only);
//! * `lcd rotate <0|90|180|270>`: turn the screen as auto-rotation would, animated (console only;
//!   needs [`autorotate`](super::autorotate) running);
//! * `lcd status`: flushes, rows sent, VCOM-only toggles;
//! * `lcd dump`: the frame, one row per line in hex (128 lines of 32 digits, a set bit ink);
//!   `tools/lcd_dump.py` renders it to a PNG. Drawing pauses while it is paged out (about a
//!   second), so an animated screen dumps whole.

use core::cell::Cell;
use core::fmt::Write as _;
use core::sync::atomic::Ordering;

use embassy_sync::blocking_mutex::Mutex as BlockingMutex;
use embassy_sync::blocking_mutex::raw::ThreadModeRawMutex;
use embassy_time::{Duration, Instant};

use super::{
    BANDS, Button, CHUNK_LINES, DUMP_HOLD, FRAME, Gesture, RENDER, ROTATION, ROWS, Rotation, STRIDE,
    auto_rotate, inject_swipe, render_band, rotation_from, simulate, stats,
};
use crate::shell::{Args, Ctx, Entry, ShellResult};

/// The `lcd` menu of an app's command tree.
pub const MENU: Entry = Entry::menu("lcd", COMMANDS);
/// The one of an app in [page mode](super::init_paged), which reads no swipes and does not turn.
pub const PAGED_MENU: Entry = Entry::menu("lcd", PAGED_COMMANDS);

static COMMANDS: &[Entry] = &[
    Entry::cmd("status", Args::None, cmd_status),
    Entry::cmd("dump", Args::None, cmd_dump),
    Entry::cmd_console_only("press", Args::None, cmd_press),
    Entry::cmd_console_only("rotate", Args::None, cmd_rotate),
    Entry::cmd_console_only("swipe", Args::None, cmd_swipe),
];

static PAGED_COMMANDS: &[Entry] = &[
    Entry::cmd("status", Args::None, cmd_status),
    Entry::cmd("dump", Args::None, cmd_dump),
    Entry::cmd_console_only("press", Args::None, cmd_press),
];

/// Longest press `lcd press` injects.
const PRESS_MAX_MS: u32 = 15_000;

fn cmd_press(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let button = match args.first().copied() {
        Some("left") => Some(Button::Left),
        Some("right") => Some(Button::Right),
        Some("both") => Some(Button::Both),
        Some("core") => Some(Button::Core),
        _ => None,
    };
    let ms = match args.get(1) {
        None => Some(100),
        Some(a) => a.parse::<u32>().ok().filter(|ms| (1..=PRESS_MAX_MS).contains(ms)),
    };
    let (Some(button), Some(ms)) = (button, ms) else {
        return ctx.usage("lcd press <left|right|both|core> [ms] (1 to 15000)");
    };
    simulate(button, ms);
    let _ = writeln!(ctx, "{button} pressed for {ms} ms");
    ShellResult::Ok
}

fn cmd_swipe(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let gesture = match args.first().copied() {
        Some("up") => Gesture::Up,
        Some("down") => Gesture::Down,
        Some("left") => Gesture::Left,
        Some("right") => Gesture::Right,
        _ => return ctx.usage("lcd swipe <up|down|left|right>"),
    };
    inject_swipe(gesture);
    let _ = writeln!(ctx, "swipe {gesture}");
    ShellResult::Ok
}

fn cmd_rotate(ctx: &mut Ctx<'_>, args: &[&str]) -> ShellResult {
    let rotation = match args.first().copied() {
        Some("0") => Rotation::R0,
        Some("90") => Rotation::R90,
        Some("180") => Rotation::R180,
        Some("270") => Rotation::R270,
        _ => return ctx.usage("lcd rotate <0|90|180|270>"),
    };
    if !auto_rotate::request_turn(rotation) {
        let _ = writeln!(ctx, "auto-rotation is not running");
        return ShellResult::Failed;
    }
    let _ = writeln!(ctx, "turning to {} degrees", rotation as u16 * 90);
    ShellResult::Ok
}

fn cmd_status(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    let s = stats();
    let _ = writeln!(ctx, "flushes: {}", s.flushes);
    let _ = writeln!(ctx, "rows-sent: {}", s.rows);
    let _ = writeln!(ctx, "vcom-toggles: {}", s.vcom_toggles);
    ShellResult::Ok
}

/// How `lcd dump` reads the screen in the running mode (set by [`init`](super::init) or
/// [`init_paged`](super::init_paged)).
pub(super) static DUMPER: BlockingMutex<ThreadModeRawMutex, Cell<Option<Dumper>>> =
    BlockingMutex::new(Cell::new(None));
type Dumper = fn(&mut Ctx<'_>) -> ShellResult;

fn cmd_dump(ctx: &mut Ctx<'_>, _args: &[&str]) -> ShellResult {
    match DUMPER.lock(|d| d.get()) {
        Some(dump) => dump(ctx),
        None => {
            let _ = writeln!(ctx, "the display is not running");
            ShellResult::Failed
        }
    }
}

/// One row of the dump: its bytes in hex.
fn dump_row(ctx: &mut Ctx<'_>, row: &[u8]) {
    for b in row {
        let _ = write!(ctx, "{b:02x}");
    }
    let _ = ctx.write_str("\n");
}

/// Frame mode's `lcd dump`: the frame.
pub(super) fn dump_frame(ctx: &mut Ctx<'_>) -> ShellResult {
    // Hold drawing for a moment: the host pages the dump out over several requests, each a run
    // of this handler, and they should all see the same frame (an animated screen redraws every
    // few tens of ms). Each run extends the hold; drawing resumes a second after the last.
    DUMP_HOLD.lock(|c| c.set(Instant::now() + Duration::from_millis(1000)));
    // A shell handler is synchronous: it takes the frame only if no flush holds it right now.
    let Ok(f) = FRAME.try_lock() else {
        return ShellResult::Busy;
    };
    for y in 0..ROWS {
        dump_row(ctx, f.frame.row(y));
    }
    ShellResult::Ok
}

/// Page mode's `lcd dump`: the renderer's screen, band by band into a buffer of its own (what
/// [`Lcd::show`](super::Lcd::show) would send; the app's state may change between the requests a dump
/// is paged out over).
pub(super) fn dump_paged(ctx: &mut Ctx<'_>) -> ShellResult {
    let Some(render) = RENDER.lock(|r| r.get()) else {
        return ShellResult::Failed;
    };
    let rotation = rotation_from(ROTATION.load(Ordering::Relaxed));
    // Rows `1 + STRIDE` apart with the pixels at `1..`, the layout `render_band` takes.
    let mut lines = [0u8; CHUNK_LINES * (1 + STRIDE)];
    for band in 0..BANDS {
        render_band(render, &mut lines, 1 + STRIDE, band, rotation);
        for l in 0..CHUNK_LINES {
            let at = l * (1 + STRIDE) + 1;
            dump_row(ctx, &lines[at..at + STRIDE]);
        }
    }
    ShellResult::Ok
}
