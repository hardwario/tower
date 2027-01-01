//! The board's push button: debounced, with click and hold detection.
//!
//! [`init`] starts a task that owns the button's line and turns it into [`Event`]s, which the app
//! takes through a cheap, copyable [`Button`] handle: `button.next_event().await`. While the button is
//! released the task sleeps on the line's interrupt, so the MCU can be in STOP and wakes at the press;
//! it samples the line (every `scan_interval`) only while a press is in progress, and once Hold has
//! fired it sleeps again, until the release.
//!
//! Events (mirrors the HARDWARIO SDK button semantics):
//!   * [`Event::Press`]:   debounced press edge.
//!   * [`Event::Release`]: debounced release edge.
//!   * [`Event::Click`]:   a press+release shorter than `click_timeout` (and not a hold).
//!   * [`Event::Hold`]:    fired once when held continuously for `hold_time`.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use embassy_executor::Spawner;
use embassy_futures::select::{Either, select};
use embassy_stm32::exti::ExtiInput;
use embassy_stm32::mode::Async;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};

/// A debounced button event.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// Debounced press edge.
    Press,
    /// Debounced release edge.
    Release,
    /// Short press: pressed and released within `click_timeout`, no hold fired.
    Click,
    /// Long press: held continuously for `hold_time` (fires once per press).
    Hold,
}

impl core::fmt::Display for Event {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Event::Press => "press",
            Event::Release => "release",
            Event::Click => "click",
            Event::Hold => "hold",
        })
    }
}

/// Button timing configuration.
#[derive(Clone, Copy)]
pub struct Config {
    /// How often the line is sampled while a press is in progress.
    pub scan_interval: Duration,
    /// Input must read pressed this long before a press is accepted.
    pub debounce_press: Duration,
    /// Input must read released this long before a release is accepted.
    pub debounce_release: Duration,
    /// Max press→release duration that still counts as a [`Event::Click`].
    pub click_timeout: Duration,
    /// Continuous-hold duration that triggers [`Event::Hold`].
    pub hold_time: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            scan_interval: Duration::from_millis(5),
            debounce_press: Duration::from_millis(20),
            debounce_release: Duration::from_millis(20),
            click_timeout: Duration::from_millis(500),
            hold_time: Duration::from_millis(1000),
        }
    }
}

/// Depth of the event queue between the task and the [`Button`] handle. A tap queues three
/// events (Press, Release, Click), so 16 holds five taps made while the app is busy (a radio send
/// with retries takes ~1.5 s).
const QUEUE_DEPTH: usize = 16;

/// From the task to the [`Button`] handles.
static EVENTS: Channel<CriticalSectionRawMutex, Event, QUEUE_DEPTH> = Channel::new();
/// The debounced state, kept current by the task even when the queue is full.
static PRESSED: AtomicBool = AtomicBool::new(false);
/// When the last press began, in ms since boot (it wraps after 49 days).
static PRESSED_AT: AtomicU32 = AtomicU32::new(0);
/// [`Config::click_timeout`] and [`Config::hold_time`] in ms, which may change while the app runs
/// ([`set_times`]).
static CLICK_TIMEOUT: AtomicU32 = AtomicU32::new(0);
static HOLD_TIME: AtomicU32 = AtomicU32::new(0);

/// How long a simulated press lasts (ms), for the task. See [`simulate`].
static SIM: Signal<CriticalSectionRawMutex, u32> = Signal::new();

/// Inject a **simulated press held for `ms` milliseconds** into the button scan
/// machine. Unlike feeding a finished event, this drives the *same* debounce / click /
/// hold recognition (and its configured [`Config`] timing) over a synthetic
/// pressed→released profile, so the event(s) it yields are derived exactly as for a
/// real press: a press shorter than `debounce_press` is rejected, one within
/// `click_timeout` yields a click, one past `hold_time` yields a hold, etc. Callable
/// from anywhere (e.g. a shell command) without a [`Button`] handle. The events surface
/// through the normal [`Button::next_event`] stream.
pub fn simulate(ms: u32) {
    SIM.signal(ms);
}

/// Cheap, copyable handle for consuming button events.
#[derive(Clone, Copy)]
pub struct Button(());

impl Button {
    /// Await the next debounced event. If the app falls behind, the newest events past the
    /// queue depth are dropped: decide anything that depends on the button's state now (a long
    /// hold) with [`is_pressed`](Self::is_pressed), not from the events alone.
    pub async fn next_event(&self) -> Event {
        EVENTS.receive().await
    }

    /// The next queued event, if any, without waiting.
    pub fn try_event(&self) -> Option<Event> {
        EVENTS.try_receive().ok()
    }

    /// Whether the button is down now (debounced), whatever the queue holds.
    pub fn is_pressed(&self) -> bool {
        PRESSED.load(Ordering::Relaxed)
    }

    /// How long the button has been down, if it is now. Counted from the press itself, which an app
    /// that was busy may hear of late.
    pub fn pressed_for(&self) -> Option<Duration> {
        let now = Instant::now().as_millis() as u32;
        let since = now.wrapping_sub(PRESSED_AT.load(Ordering::Relaxed));
        self.is_pressed().then(|| Duration::from_millis(since.into()))
    }
}

/// Change the [`click_timeout`](Config::click_timeout) and the [`hold_time`](Config::hold_time) of a
/// running button: from now on, also for a press in progress.
pub fn set_times(click_timeout: Duration, hold_time: Duration) {
    CLICK_TIMEOUT.store(click_timeout.as_millis() as u32, Ordering::Relaxed);
    HOLD_TIME.store(hold_time.as_millis() as u32, Ordering::Relaxed);
}

/// Spawn the task of the board's button ([`Board::button`](crate::board::Board::button): a press drives
/// the line high) and return the handle to its events. Once per app.
pub fn init(spawner: Spawner, line: ExtiInput<'static, Async>, config: Config) -> Button {
    set_times(config.click_timeout, config.hold_time);
    spawner.spawn(scan_task(line, config).unwrap());
    Button(())
}

#[embassy_executor::task]
async fn scan_task(mut line: ExtiInput<'static, Async>, config: Config) {
    let mut pressed = false; // debounced state
    let mut candidate_since: Option<Instant> = None; // when raw first differed
    let mut press_instant = Instant::now(); // start of the debounced press
    let mut hold_fired = false;
    let mut sim_until: Option<Instant> = None; // active simulated press ends at this instant
    // Whether the press that began at `since` has lasted for one of the times that may change.
    let lasted = |now: Instant, since: Instant, time: &AtomicU32| {
        now.saturating_duration_since(since) >= Duration::from_millis(time.load(Ordering::Relaxed).into())
    };

    loop {
        let now = Instant::now();
        // A simulated press reads as "pressed" until its window ends; then it clears and
        // the physical pin takes over again (which, off the bench, reads released), so
        // the machine debounces the synthetic release and fires Release/Click naturally.
        if matches!(sim_until, Some(until) if now >= until) {
            sim_until = None;
        }
        let raw = match sim_until {
            Some(_) => true,
            None => line.is_high(),
        };

        if raw != pressed {
            // Candidate transition: require the new level to hold long enough.
            let threshold = if raw {
                config.debounce_press
            } else {
                config.debounce_release
            };
            let since = *candidate_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= threshold {
                pressed = raw;
                candidate_since = None;
                if pressed {
                    PRESSED_AT.store(now.as_millis() as u32, Ordering::Relaxed);
                }
                PRESSED.store(pressed, Ordering::Relaxed);
                if pressed {
                    press_instant = now;
                    hold_fired = false;
                    let _ = EVENTS.try_send(Event::Press);
                } else {
                    let _ = EVENTS.try_send(Event::Release);
                    if !hold_fired && !lasted(now, press_instant, &CLICK_TIMEOUT) {
                        let _ = EVENTS.try_send(Event::Click);
                    }
                }
            }
        } else {
            // Stable: drop any pending candidate, and check the hold threshold.
            candidate_since = None;
            if pressed && !hold_fired && lasted(now, press_instant, &HOLD_TIME) {
                hold_fired = true;
                let _ = EVENTS.try_send(Event::Hold);
            }
        }

        if !pressed && !raw && candidate_since.is_none() && sim_until.is_none() {
            // Released and stable: sleep until the line rises or a simulated press is asked for, which the
            // machine then recognises like a real one.
            if let Either::Second(ms) = select(line.wait_for_high(), SIM.wait()).await {
                sim_until = Some(Instant::now() + Duration::from_millis(ms.into()));
            }
        } else if pressed && raw && hold_fired && candidate_since.is_none() && sim_until.is_none() {
            // Held past Hold (physically): nothing more can happen until the release, so sleep on
            // its edge instead of polling every scan interval for as long as the button stays
            // down: a button held, or stuck, for hours woke the node 200 times a second.
            line.wait_for_low().await;
        } else {
            // A press (real or simulated) is in progress; keep polling.
            Timer::after(config.scan_interval).await;
        }
    }
}
