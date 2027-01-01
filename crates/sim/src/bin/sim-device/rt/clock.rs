//! In place of `firmware/src/rt/clock.rs`: the RTC runs on the board's crystal, through every reset.

use tower_sim::device;

const COUNTS_PER_SECOND: u64 = 1024;

pub fn now_ms() -> u64 {
    device::rtc(COUNTS_PER_SECOND) * 1000 / COUNTS_PER_SECOND
}
