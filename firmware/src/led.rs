//! Non-blocking blink dispatcher of the board's LED.
//!
//! The LED runs in its own task that owns the pin and plays patterns over time,
//! so the application never blocks on `Timer`s just to flash a LED. The app
//! drives it through a cheap, copyable [`Led`] handle whose methods are
//! fire-and-forget (they never block or await).
//!
//! Two layers, with a clear priority:
//!   * a **background** pattern that loops forever (a status/heartbeat
//!     indication), and
//!   * **instant** sequences that take priority: each preempts the background,
//!     plays once, and then the background resumes.
//!
//! When an instant sequence interrupts a *running* background, the LED is first
//! held off for a short, API-settable gap ([`Led::set_switch_delay`]) so the
//! instant indication reads as distinct from the background blinking rather than
//! blending into it.
//!
//! ```ignore
//! static HEARTBEAT: led::Pattern = &[led::Step::on(30), led::Step::off(2970)];
//! static OK: led::Pattern = &[led::Step::on(40), led::Step::off(60), led::Step::on(40)];
//!
//! let led = led::init(b.spawner, b.led);
//! led.set_background(Some(HEARTBEAT));
//! led.play(OK); // preempts the heartbeat after the switch gap, then it resumes
//! ```

use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_stm32::Peri;
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::peripherals::PH1;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Timer};

/// One step of a blink pattern: hold the LED on/off for `ms` milliseconds.
#[derive(Clone, Copy)]
pub struct Step {
    pub on: bool,
    pub ms: u32,
}

impl Step {
    /// LED on for `ms` milliseconds.
    pub const fn on(ms: u32) -> Self {
        Self { on: true, ms }
    }
    /// LED off for `ms` milliseconds.
    pub const fn off(ms: u32) -> Self {
        Self { on: false, ms }
    }
}

/// A blink pattern: a `'static` slice of [`Step`]s. As a background it loops; as
/// an instant sequence it plays once. Define patterns as `static` items.
pub type Pattern = &'static [Step];

/// Default background→instant switch gap; override with [`Led::set_switch_delay`].
const DEFAULT_SWITCH_DELAY: Duration = Duration::from_millis(250);

/// Depth of the command queue between an [`Led`] handle and its task.
const QUEUE_DEPTH: usize = 8;

enum Command {
    /// Set (or clear, with `None`) the looping background pattern.
    Background(Option<Pattern>),
    /// Play a one-shot sequence at priority over the background.
    Play(Pattern),
    /// Play a one-shot pulse train `[on `on_ms`, off `off_ms`] × count`, a
    /// [`Pattern`] whose timings are known only at runtime (e.g. a configurable
    /// button-feedback flash), which a `'static` [`Pattern`] can't express.
    Pulse { on_ms: u32, off_ms: u32, count: u16 },
    /// Change the background→instant switch gap.
    SwitchDelay(Duration),
}

/// From the [`Led`] handles to the task.
static COMMANDS: Channel<CriticalSectionRawMutex, Command, QUEUE_DEPTH> = Channel::new();

/// Cheap, copyable handle the application uses to drive a LED. Every method is
/// best-effort fire-and-forget: it enqueues a command and returns immediately,
/// dropping the command only if the queue is somehow full.
#[derive(Clone, Copy)]
pub struct Led(());

impl Led {
    /// Play `seq` once, at priority over the background pattern.
    pub fn play(&self, seq: Pattern) {
        let _ = COMMANDS.try_send(Command::Play(seq));
    }

    /// Play a one-shot pulse train (`[on `on_ms`, off `off_ms`] × count`) at
    /// priority over the background. Unlike [`play`](Self::play), the timings are
    /// runtime values (for a configurable flash), so no `'static` [`Pattern`] is
    /// needed. `count == 0` is a no-op.
    pub fn pulse(&self, on_ms: u32, off_ms: u32, count: u16) {
        let _ = COMMANDS.try_send(Command::Pulse { on_ms, off_ms, count });
    }

    /// One-shot single flash: LED on for `ms`. Shorthand for a 1-count [`pulse`](Self::pulse).
    pub fn flash(&self, ms: u32) {
        self.pulse(ms, 0, 1);
    }

    /// Set the looping background pattern, or `None` to turn the background off.
    pub fn set_background(&self, pattern: Option<Pattern>) {
        let _ = COMMANDS.try_send(Command::Background(pattern));
    }

    /// Set the off-gap inserted when an instant sequence preempts a running
    /// background (visual separation). Default is 250 ms.
    pub fn set_switch_delay(&self, delay: Duration) {
        let _ = COMMANDS.try_send(Command::SwitchDelay(delay));
    }
}

/// Spawn the dispatcher for the board's LED ([`Board::led`](crate::board::Board::led), lit by a high
/// level) and return the handle that drives it. Once per app.
pub fn init(spawner: Spawner, pin: Peri<'static, PH1>) -> Led {
    let pin = Output::new(pin, Level::Low, Speed::Low);
    spawner.spawn(dispatcher(pin).unwrap());
    Led(())
}

#[embassy_executor::task]
async fn dispatcher(mut pin: Output<'static>) {
    let mut background: Option<Pattern> = None;
    let mut switch_delay = DEFAULT_SWITCH_DELAY;

    loop {
        // Run the background (preemptible by any command) or idle until one.
        let cmd = match background {
            Some(pattern) => run_background(&mut pin, pattern).await,
            None => {
                apply(&mut pin, false);
                COMMANDS.receive().await
            }
        };

        match cmd {
            // Ignore an empty pattern so the background loop always makes progress.
            Command::Background(p) => background = p.filter(|pat| !pat.is_empty()),
            Command::SwitchDelay(d) => switch_delay = d,
            Command::Play(seq) => {
                // Separate the instant sequence from a *running* background only.
                if background.is_some() {
                    apply(&mut pin, false);
                    Timer::after(switch_delay).await;
                }
                play(&mut pin, seq).await;
                apply(&mut pin, false);
            }
            Command::Pulse { on_ms, off_ms, count } => {
                if background.is_some() {
                    apply(&mut pin, false);
                    Timer::after(switch_delay).await;
                }
                for _ in 0..count {
                    apply(&mut pin, true);
                    Timer::after_millis(on_ms as u64).await;
                    apply(&mut pin, false);
                    if off_ms > 0 {
                        Timer::after_millis(off_ms as u64).await;
                    }
                }
                apply(&mut pin, false);
            }
        }
    }
}

fn apply(pin: &mut Output<'static>, on: bool) {
    if on {
        pin.set_high();
    } else {
        pin.set_low();
    }
}

/// Play a sequence once, start to finish.
async fn play(pin: &mut Output<'static>, seq: Pattern) {
    for step in seq {
        apply(pin, step.on);
        Timer::after_millis(step.ms as u64).await;
    }
}

/// Loop `pattern` (assumed non-empty) until a command arrives; return it. The
/// command preempts the current step immediately rather than waiting it out.
async fn run_background(pin: &mut Output<'static>, pattern: Pattern) -> Command {
    loop {
        for step in pattern {
            apply(pin, step.on);
            match select(Timer::after_millis(step.ms as u64), COMMANDS.receive()).await {
                Either::First(()) => {}
                Either::Second(cmd) => return cmd,
            }
        }
    }
}
