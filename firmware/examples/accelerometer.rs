//! accelerometer: LIS2DH12 dice orientation + tilt alert
//! ([`lis2dh12`](tower::drivers::lis2dh12) block).
//!
//! Reports which die face is up (1-6) as you turn the board, like a digital die.
//! Opposite faces sum to 7. Watch with `just run example accelerometer`.
//!
//! Tilt detection is **opt-in** via the `TILT` constant below: set it to a
//! [`Sensitivity`](tower::drivers::lis2dh12::Sensitivity) to have the accelerometer's
//! hardware interrupt (INT1 → PB6) flag any manipulation (logged as `tilt detected` and
//! flashed on the LED), or `None` to disable it.
//!
//! The accelerometer shares the I²C2 bus with the TMP112: `b.i2c` is a handle that each driver gets a
//! copy of.
//!
//!   just run example accelerometer

#![no_std]
#![no_main]

use embassy_futures::select::{Either, select};
use embassy_time::{Duration, Timer};
use log::{error, info};
use tower::drivers::lis2dh12::{Lis2dh12, Sensitivity, TiltConfig};
use tower::{app, board::Board, drivers::lis2dh12, led};

/// Tilt / manipulation detection: `Some(config)` to enable, `None` to skip.
/// `min_interval` rate-limits reported tilts so one shake is a single event.
const TILT: Option<TiltConfig> = Some(TiltConfig {
    sensitivity: Sensitivity::Medium,
    min_interval: Duration::from_millis(500),
});

/// How often orientation is sampled (matches the 10 Hz ODR).
const SAMPLE_MS: u64 = 100;

/// Quick triple-blink shown when a tilt is detected.
static ALERT: led::Pattern = &[
    led::Step::on(50),
    led::Step::off(50),
    led::Step::on(50),
    led::Step::off(50),
    led::Step::on(50),
];

async fn run(b: Board) {
    let led = led::init(b.spawner, b.led);

    let mut int1 = b.accel_int;
    let mut accel = Lis2dh12::new(b.i2c, lis2dh12::ADDR);

    if !accel.present() {
        error!(target: "accel", "no LIS2DH12 answers");
    }
    if let Err(e) = accel.init() {
        error!(target: "accel", "init failed (I2C {:?})", e);
    }

    if let Some(cfg) = TILT {
        match accel.enable_tilt(cfg) {
            Ok(()) => info!(target: "accel", "tilt detection enabled"),
            Err(e) => error!(target: "accel", "tilt detection not enabled (I2C {:?})", e),
        }
    }

    info!(target: "accel", "turn the board to roll the dice (the face up, 1 to 6)");

    let mut last: Option<u8> = None;
    loop {
        // Wait for the next sample tick, or (when enabled) a tilt interrupt. INT1
        // is latched and active-high, so `wait_for_high` also catches an edge we
        // missed while busy: it stays high until `tilt_triggered` clears it.
        let tilted = if TILT.is_some() {
            matches!(
                select(Timer::after_millis(SAMPLE_MS), int1.wait_for_high()).await,
                Either::Second(())
            )
        } else {
            Timer::after_millis(SAMPLE_MS).await;
            false
        };

        if tilted {
            if accel.tilt_triggered().unwrap_or(false) {
                info!(target: "accel", "tilt detected");
                led.play(ALERT);
            }
            continue;
        }

        match accel.read() {
            // Report only settled face changes; ignore transient "moving" states.
            Ok(sample) => {
                if let Some(face) = sample.dice()
                    && last != Some(face)
                {
                    info!(target: "accel", "face {} up", face);
                    last = Some(face);
                }
            }
            Err(e) => error!(target: "accel", "read failed (I2C {:?})", e),
        }
    }
}

app!(run);
