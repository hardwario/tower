//! What a board does before its app's own code, the same for every app: [`app!`](crate::app) makes the
//! program's entry, which awaits [`start`]. The simulated board (`crates/sim`) starts with it too.

use embassy_executor::Spawner;
use embassy_stm32::Peri;
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::peripherals::PH1;
use embassy_time::Timer;

use crate::board::Board;
use crate::rt::outlined::Outlined;
use crate::settings::{self, Setting};
use crate::shell::{self, Entry};
use crate::{console, rt::stack, storage};

/// Bring the SDK up and return the board's resources for the app. `name` is the program's, for the
/// console's `Hello`; without `commands` there is no [`shell`], and the app owns the console's
/// receiving side.
pub fn start(
    spawner: Spawner,
    name: &'static str,
    commands: Option<&'static [Entry]>,
    settings: &'static [Setting],
) -> impl Future<Output = Board> {
    // In a stack frame of its own: what the start needs there would otherwise be room that the frame
    // of the app's main task keeps for good.
    Outlined(async move {
        // First, from the shallow boot frame, so that `system stack status` can later report a measured
        // high-water mark (one sentinel fill of unused RAM). It reads the PREVIOUS boot's paint before
        // (RAM survives a warm reset): a watchdog reset with the paint consumed to the bottom files a
        // `stack-overflow` crash record, the only trace a flip-link overflow (core lockup, no handler)
        // can leave. Before `Board::take`, whose `board::init` clears the reset-cause flags it reads.
        stack::paint();
        let mut board = Board::take(spawner);
        // EEPROM maintenance in the background (incremental compaction, pre-blanking of the dead half),
        // so that the multi-second synchronous flip stall can't land mid-operation
        // (docs/firmware/storage.md). Event-driven: an idle node pays no wake for it.
        storage::spawn_maintenance(spawner, board.kv);
        // Count the boot (the `Hello`'s session id) before the console sends its first `Hello`: its
        // manager runs at the first await below. The spawner is for the boot-loop guard's task.
        console::init_session(board.kv, spawner);
        console::boot_banner(name);
        // A panic or HardFault of the previous boot left its record in RAM: one ERROR frame now, and
        // kept for `system crash status`.
        console::emit_crash_report();
        settings::init(board.kv, settings);
        // Before the app runs, so that the shell has the console's receiving side.
        if let Some(commands) = commands {
            shell::serve(spawner, board.kv, commands);
        }
        indicate(board.led.reborrow()).await;
        board
    })
}

/// The supply settles first: a battery can bounce on its contacts when it goes in, and a brown-out in
/// this time starts over cleanly, not in the middle of the app.
const SETTLE_MS: u64 = 500;
/// "Powered, booting".
const ON_MS: u64 = 2000;
/// A clear gap before the app takes the LED.
const TAIL_MS: u64 = 500;

/// The power-on signature that every TOWER board shows whatever it runs: 500 ms dark, the LED on for
/// 2 s, 500 ms dark. It holds up only the app: the console comes up meanwhile and sends the boot's logs.
async fn indicate(led: Peri<'_, PH1>) {
    let mut led = Output::new(led, Level::Low, Speed::Low);
    Timer::after_millis(SETTLE_MS).await;
    led.set_high();
    Timer::after_millis(ON_MS).await;
    led.set_low();
    Timer::after_millis(TAIL_MS).await;
}
