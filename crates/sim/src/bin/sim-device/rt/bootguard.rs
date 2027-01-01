//! In place of `firmware/src/rt/bootguard.rs`, whose count of fast resets is in RAM that a reset leaves: the
//! world counts them here.

use embassy_executor::Spawner;
use tower_sim::device;

const BOOT_LOOP_THRESHOLD: u32 = 8;

pub fn on_boot(_spawner: Spawner) -> u32 {
    consecutive_resets()
}

pub fn consecutive_resets() -> u32 {
    device::resets()
}

pub fn is_looping() -> bool {
    consecutive_resets() >= BOOT_LOOP_THRESHOLD
}
