//! radio_motion (TOWER IoT Kit product firmware): what moves, people before a PIR Module and the thing that
//! the board sits on; a sleeping taf node on the radio (`docs/firmware/taf.md`).
//!
//! The PIR Module's detector judges motion itself and wakes the MCU only for an event
//! (`tower::modules::pir`); each detection is a `motion` event on MQTT (`nodes/{addr}/event/motion`). While
//! someone keeps moving, detections within `motion-holdoff` seconds travel as one uplink whose value is
//! how many they were, so a busy room cannot drain the radio's duty budget. `motion-sensitivity` picks
//! the detector's threshold (low, medium, high, very-high: 128, 64, 32, 16 counts), applied at once
//! when set.
//!
//! How strongly the board shakes is `vibration`, in m/s²: of a washing machine, a pump, a door. The Core
//! Module's accelerometer measures it, for a third of a second in every sampling round and as soon as it
//! raised a `tilt` event, and it is news once it changed by `vibration-delta`. Without a PIR Module that is
//! all the app does, and it is a vibration sensor.
//!
//! Everything else (pairing, settings, the remote shell, the heartbeat,
//! the temperature and the accelerometer's `tilt` events) is the taf runtime's.
//!
//!   just run app radio_motion

#![no_std]
#![no_main]

use embassy_futures::select::{Either3, select3};
use embassy_time::{Duration, Instant, Timer};
use log::{info, warn};
use tower::modules::pir::{self, Pir};
use tower::{app, board::Board, shell, taf};
use tower_protocol::props::motion;

static APP: taf::App = tower::taf_app!(motion::KIND);
static COMMANDS: &[shell::Entry] = &[taf::NODE_MENU, taf::BUTTON_MENU];

/// The detector threshold of each `motion-sensitivity` (ADC counts of the band-pass signal); the PIR
/// guide's bench numbers: a still room peaks at 7, a hand at 20 cm at 40 to 230.
const THRESHOLDS: [u8; motion::LEVELS.len()] = [128, 64, 32, 16];

fn config() -> pir::Config {
    pir::Config {
        threshold: THRESHOLDS[taf::setting(motion::SENSITIVITY) as usize],
        ..pir::Config::default()
    }
}

/// Configure the detector for the settings, however long that takes. Without the module there is
/// nothing to detect (the node still pairs and reports, its vibration too), and one that refuses its
/// configuration would run on with an unknown one.
async fn configure(pir: &mut Pir) {
    let mut told = false;
    while let Err(e) = pir.configure(&config()).await {
        // (Once: a node without the module would say it every minute for good.)
        if !core::mem::replace(&mut told, true) {
            warn!(target: "motion", "PIR not configured: {e}; tried again every 60 s");
        }
        Timer::after_secs(60).await;
    }
    info!(target: "motion", "detector ready, {}", config());
}

/// When the holdoff that starts now is over.
fn holdoff() -> Instant {
    Instant::now() + Duration::from_secs(taf::setting(motion::HOLDOFF) as u64)
}

#[embassy_executor::task]
async fn detector(mut pir: Pir) {
    configure(&mut pir).await;
    // Detections since the last uplink, and when the holdoff ends (none running: `None`).
    let mut pending: u32 = 0;
    let mut holdoff_end: Option<Instant> = None;
    loop {
        let quiet = async {
            match holdoff_end {
                Some(t) => Timer::at(t).await,
                None => core::future::pending().await,
            }
        };
        match select3(pir.wait_motion(), taf::next_change(), quiet).await {
            Either3::First(()) => {
                if taf::led_on()
                    && let Some(led) = taf::led()
                {
                    led.flash(100);
                }
                if holdoff_end.is_some() {
                    pending += 1;
                } else {
                    info!(target: "motion", "motion");
                    taf::event(motion::MOTION, 1);
                    holdoff_end = Some(holdoff());
                }
            }
            Either3::Second(taf::Change::Setting { id }) => match id {
                motion::SENSITIVITY => configure(&mut pir).await,
                // A shorter one holds from now on, not once the old one is over.
                motion::HOLDOFF => holdoff_end = holdoff_end.map(|end| end.min(holdoff())),
                _ => {}
            },
            Either3::Second(taf::Change::Control { .. }) => {} // it has none
            Either3::Third(()) => {
                holdoff_end = None;
                if pending > 0 {
                    info!(target: "motion", "motion ({} in the holdoff)", pending);
                    taf::event(motion::MOTION, pending.min(65_535) as i32);
                    pending = 0;
                    // Still moving: the next holdoff starts now.
                    holdoff_end = Some(holdoff());
                }
            }
        }
    }
}

async fn run(b: Board) {
    b.spawner.spawn(detector(Pir::new(b.pir)).unwrap());
    taf::report_vibration(motion::VIBRATION, motion::VIBRATION_DELTA);
    taf::run(tower::taf_base!(b), &APP).await
}

app!(run, commands: COMMANDS, settings: APP.settings);
