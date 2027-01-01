//! thermometer: log the TMP112 temperature every 2 s.
//!
//! The board has set up the console and the I2C bus the TMP112 is on, so the app is just the sensor
//! and its read loop. Watch it with `tower logs`.
//!
//!   just flash example thermometer

#![no_std]
#![no_main]

use embassy_time::Timer;
use log::{error, info};
use tower::drivers::tmp112::{self, Tmp112};
use tower::{app, board::Board};
use tower_protocol::props::Fixed;

async fn run(b: Board) {
    let mut tmp112 = Tmp112::new(b.i2c, tmp112::ADDR_VPLUS);
    loop {
        match tmp112.measure().await {
            // Hundredths of a degree, shown with two decimals.
            Ok(centi) => info!(target: "tmp112", "{} °C", Fixed(centi.into(), 2)),
            Err(e) => error!(target: "tmp112", "read failed (I2C {:?})", e),
        }
        Timer::after_secs(2).await;
    }
}

app!(run);
