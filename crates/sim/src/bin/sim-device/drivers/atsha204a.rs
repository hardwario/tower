//! In place of `firmware/src/drivers/atsha204a.rs`: no crypto chip.

use embassy_time::Duration;
use embedded_hal::i2c::I2c;

pub const WAKE_DELAY: Duration = Duration::from_millis(3);

pub fn fitted() -> bool {
    false
}

pub fn sleep_once<B: I2c>(_bus: &mut B) -> bool {
    true
}
