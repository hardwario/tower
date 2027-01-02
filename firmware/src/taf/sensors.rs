//! The Core Module's sensors, the same in every taf node app: the TMP112's temperature (the
//! common `temperature/system` state, sampled every `sample-period`) and the LIS2DH12's tilt interrupt
//! (the common `tilt` event, armed per the `tilt-sensitivity` setting). The runtime spawns [`task`]; an app
//! that works with the temperature reads it with [`temperature`](super::temperature) or waits for
//! the next sample with [`temperature_sampled`](super::temperature_sampled). An app that asks for it
//! ([`report_vibration`](super::report_vibration)) gets a third report: how strongly the board shakes.
//!
//! Both chips share I²C2 through one [`I2cBus`] handle (each transaction takes the bus), so an app
//! driver on the same bus (the base's `i2c`) needs nothing from this task.

use core::cell::Cell;

use critical_section::Mutex;
use embassy_futures::select::{Either3, select3};
use embassy_stm32::exti::ExtiInput;
use embassy_stm32::mode::Async;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::signal::Signal;
use embassy_time::{Duration, Instant, Timer};
use embedded_hal::i2c::ErrorType;
use log::{info, warn};
use tower_modules::vibration::strength;
use tower_protocol::props::{self, common};

use crate::drivers::lis2dh12::{self, Accel, Lis2dh12, Sensitivity, TiltConfig};
use crate::drivers::tmp112::{self, Tmp112};
use crate::i2c::I2cBus;

/// A setting changed: the task looks at `tilt-sensitivity` again (raised by
/// [`setting_changed`](super::setting_changed)).
pub(super) static SETTINGS_CHANGED: Signal<CriticalSectionRawMutex, ()> = Signal::new();

/// Backoff of the accelerometer interrupt wait after its source register could not be read (an
/// I²C error leaves the latch set, so the line stays high): first 1 s, doubling to 5 min.
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(300);
/// The pause before the next interrupt is taken when the line is high again right after a good
/// read: still moving, no fault; the pause only keeps a line stuck high from spinning the loop.
const REARM: Duration = Duration::from_millis(100);
/// Good reads in a row with nothing to report while the line stayed high: a line stuck high, not
/// motion (real motion yields an event at least every 5 reads); it backs off like a failed read.
const STUCK_READS: u8 = 10;
/// Tilt uplinks go out at most once per this long: continuous motion raises about two a second,
/// ~29 ms/s of airtime against the EU duty budget's 10 ms/s refill. Motion inside the interval is
/// coalesced and its latest face goes when the interval ends.
const UPLINK_MIN: Duration = Duration::from_secs(10);
/// The thermometer counts as gone after this many failed reads in a row: the app is told
/// ([`temperature_lost`](super::temperature_lost)), so a thermostat does not go on heating by the
/// last temperature it had.
const THERMOMETER_GONE: u8 = 3;
/// Until then a failed read is repeated after this long, not after `sample-period`, which may be
/// hours.
const THERMOMETER_RETRY: Duration = Duration::from_secs(20);
/// How long the board settles after a tilt before its face up is read.
const SETTLE: Duration = Duration::from_millis(300);

/// What one accelerometer interrupt turned out to be.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tilt {
    /// Motion to report; the face up after it settled (0 = unknown).
    Event(u8),
    /// Nothing: a spurious edge, or rate-limited by the driver's `min_interval`.
    Nothing,
    /// The interrupt source could not be read (I²C): the latch is still set.
    ReadFailed,
}

/// The tilt threshold of a `tilt-sensitivity` value; `None` for `off`.
fn sensitivity(setting: i32) -> Option<Sensitivity> {
    match setting {
        0 => None,
        1 => Some(Sensitivity::Low),
        3 => Some(Sensitivity::High),
        _ => Some(Sensitivity::Medium),
    }
}

/// How an app has the board's vibration reported. The work is behind pointers, so an app that does not ask for
/// it does not carry its 2 KB.
#[derive(Clone, Copy)]
struct Vibration {
    /// The property, and the setting of its delta.
    id: u8,
    delta: u8,
    start: fn(&mut Lis2dh12<I2cBus>) -> bool,
    finish: fn(Vibration, &mut Lis2dh12<I2cBus>, &mut i32) -> Option<Accel>,
}

static VIBRATION: Mutex<Cell<Option<Vibration>>> = Mutex::new(Cell::new(None));

pub(super) fn report_vibration(id: u8, delta: u8) {
    let vibration = Vibration {
        id,
        delta,
        start: |accel| accel.start_burst().is_ok(),
        finish: finish_burst,
    };
    critical_section::with(|cs| VIBRATION.borrow(cs).set(Some(vibration)));
}

fn vibration() -> Option<Vibration> {
    critical_section::with(|cs| VIBRATION.borrow(cs).get())
}

/// [`Vibration::finish`], once the burst that `start` started is there: report how strongly the board shook
/// if that is more than `strongest`, what it was so far in this round ([`NO_SHAKE`] at its start). Returns
/// the last sample. The chip is left without its interrupt: [`set_up`] it again.
fn finish_burst(v: Vibration, accel: &mut Lis2dh12<I2cBus>, strongest: &mut i32) -> Option<Accel> {
    let burst = accel.read_burst(|samples| {
        let &[x, y, z] = samples.last()?;
        Some((strength(samples)?, Accel { x, y, z }))
    });
    let burst = burst.ok().flatten();
    match burst {
        Some((strength, _)) if strength > *strongest => {
            *strongest = strength;
            super::report_delta(v.id, strength, super::setting(v.delta) as u16);
        }
        // The heartbeat would repeat the last one as if it were measured.
        None if *strongest == NO_SHAKE => super::forget(v.id),
        _ => {}
    }
    burst.map(|(_, sample)| sample)
}

/// Less than any vibration.
const NO_SHAKE: i32 = -1;

/// Set the chip up for the `tilt-sensitivity` value: its interrupt, or nothing at all.
fn set_up(accel: &mut Lis2dh12<I2cBus>, setting: i32) -> Result<(), <I2cBus as ErrorType>::Error> {
    match sensitivity(setting) {
        Some(s) => {
            accel.init()?;
            accel.enable_tilt(TiltConfig::new(s))
        }
        None => {
            accel.disable_tilt()?;
            accel.shutdown()
        }
    }
}

/// Arm the tilt interrupt for the `tilt-sensitivity` value, or power the accelerometer down for
/// `off` (its register state persists while powered, so this runs at start and on a change).
fn arm(accel: &mut Lis2dh12<I2cBus>, setting: i32) {
    let name = props::SENSITIVITY.get(setting as usize).copied().unwrap_or("?");
    match sensitivity(setting) {
        Some(_) => match set_up(accel, setting) {
            Ok(()) => info!(target: "accel", "tilt detection armed, {}", name),
            Err(_) => warn!(target: "accel", "tilt detection not armed (I2C error)"),
        },
        None => {
            let _ = set_up(accel, setting);
            info!(target: "accel", "tilt detection off");
        }
    }
}

/// Send a tilt event now and start the uplink interval.
fn send_tilt(face: u8, hold: &mut Option<Instant>) {
    super::event(common::TILT, i32::from(face));
    *hold = Some(Instant::now() + UPLINK_MIN);
}

/// Tilt interrupt: clear the latched source, let the board settle, read the face up. With `burst`, the time
/// it settles is measured for how strongly it shakes ([`finish_burst`]).
async fn read_tilt(
    accel: &mut Lis2dh12<I2cBus>,
    setting: i32,
    burst: Option<Vibration>,
    strongest: &mut i32,
) -> Tilt {
    match accel.tilt_triggered() {
        Ok(true) => {}
        Ok(false) => return Tilt::Nothing,
        Err(_) => return Tilt::ReadFailed,
    }
    let burst = burst.filter(|v| (v.start)(accel));
    Timer::after(if burst.is_some() {
        lis2dh12::BURST_TIME
    } else {
        SETTLE
    })
    .await;
    let sample = match burst {
        Some(v) => {
            let last = (v.finish)(v, accel, strongest);
            let _ = set_up(accel, setting);
            last
        }
        None => accel.read().ok(),
    };
    Tilt::Event(sample.and_then(|s| s.dice()).unwrap_or(0))
}

/// The `sample-period` setting.
fn period() -> Duration {
    Duration::from_secs(super::setting(common::SAMPLE_PERIOD) as u64)
}

/// The sensors: the temperature every `sample-period`, tilt events as they come.
#[embassy_executor::task]
pub(super) async fn task(mut int: ExtiInput<'static, Async>, bus: I2cBus) {
    let mut accel = Lis2dh12::new(bus, lis2dh12::ADDR);
    let mut armed = super::setting(common::TILT_SENSITIVITY);
    arm(&mut accel, armed);
    let mut next_temp = Instant::now();
    let mut unread: u8 = 0;
    let mut quiet: Option<Instant> = None;
    let mut backoff = BACKOFF_MIN;
    let mut empty_highs: u8 = 0;
    // The tilt uplink rate limit: none before `hold`, and the face coalesced meanwhile.
    let mut hold: Option<Instant> = None;
    let mut pending: Option<u8> = None;
    // How strongly the board shook in this round, for the app that reports it.
    let mut strongest = NO_SHAKE;
    loop {
        let due = match pending {
            Some(_) => next_temp.min(hold.unwrap_or(Instant::MIN)),
            None => next_temp,
        };
        let tilt_wait = async {
            if let Some(t) = quiet {
                Timer::at(t).await;
            }
            int.wait_for_high().await
        };
        match select3(Timer::at(due), tilt_wait, SETTINGS_CHANGED.wait()).await {
            Either3::First(()) => {
                let now = Instant::now();
                if now >= next_temp {
                    let burst = vibration().filter(|v| (v.start)(&mut accel));
                    let sample = Tmp112::new(bus, tmp112::ADDR_VPLUS).measure().await;
                    if let Some(v) = burst {
                        Timer::at(now + lis2dh12::BURST_TIME).await;
                        strongest = NO_SHAKE;
                        let _ = (v.finish)(v, &mut accel, &mut strongest);
                        let _ = set_up(&mut accel, armed);
                    }
                    // The round starts with the sample in hand, read or not: an app measuring
                    // with the runtime (`taf::round`) goes on without the thermometer.
                    super::begin_round();
                    let mut next = period();
                    match sample {
                        Ok(centi) => {
                            unread = 0;
                            super::sampled(centi.into());
                        }
                        Err(_) => {
                            // (Gone, it is still tried, every `sample-period` and without a word.)
                            if unread < THERMOMETER_GONE {
                                unread += 1;
                                warn!(target: "node", "thermometer not read (I2C), {} in a row", unread);
                                if unread == THERMOMETER_GONE {
                                    super::temperature_lost();
                                } else {
                                    next = next.min(THERMOMETER_RETRY);
                                }
                            }
                        }
                    }
                    next_temp = Instant::now() + next;
                }
                if hold.is_none_or(|t| now >= t)
                    && let Some(face) = pending.take()
                {
                    send_tilt(face, &mut hold);
                }
            }
            Either3::Second(()) => {
                quiet = None;
                // (A machine that runs on is measured with the events that go up, not with every one.)
                let held = hold.is_some_and(|t| Instant::now() < t);
                let burst = vibration().filter(|_| !held);
                let tilt = read_tilt(&mut accel, armed, burst, &mut strongest).await;
                if let Tilt::Event(face) = tilt {
                    info!(target: "accel", "motion, face {}", face);
                    if held {
                        pending = Some(face);
                    } else {
                        send_tilt(face, &mut hold);
                    }
                }
                // `wait_for_high` returns at once on a high line: a failed read (latch still set)
                // backs off, growing; after a good read a high line is new motion: a short pause.
                let high = int.is_high();
                empty_highs = match tilt {
                    Tilt::Nothing if high => empty_highs.saturating_add(1),
                    _ => 0,
                };
                let stuck = empty_highs >= STUCK_READS;
                if tilt == Tilt::ReadFailed || stuck {
                    if backoff == BACKOFF_MIN {
                        let why = if stuck {
                            "line stuck high (reads succeed)"
                        } else {
                            "source unreadable (I2C)"
                        };
                        warn!(target: "accel", "interrupt {}, backing off", why);
                    }
                    quiet = Some(Instant::now() + backoff);
                    backoff = (backoff * 2).min(BACKOFF_MAX);
                } else {
                    backoff = BACKOFF_MIN;
                    if high {
                        quiet = Some(Instant::now() + REARM);
                    }
                }
            }
            // A setting changed: `tilt-sensitivity` takes effect at once, and so does a shorter
            // `sample-period` (the old one may have hours to go); the others are read where used.
            Either3::Third(()) => {
                next_temp = next_temp.min(Instant::now() + period());
                let setting = super::setting(common::TILT_SENSITIVITY);
                if setting != armed {
                    armed = setting;
                    arm(&mut accel, setting);
                    quiet = None;
                    backoff = BACKOFF_MIN;
                    empty_highs = 0;
                }
            }
        }
    }
}
