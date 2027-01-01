//! EU duty-cycle governor (docs/firmware/radio.md).
//!
//! A token-bucket over **transmitted airtime**: the bucket holds up to `cap_ms`
//! of airtime and refills at `permil`‰ of wall-clock (10‰ = 1 %). A TX is allowed
//! only if its time-on-air fits the bucket; otherwise it's deferred/refused
//! (`DutyLimited`). This approximates a rolling-hour 1 % limit (cap = 1 % of an
//! hour = 36 000 ms) and counts **all** TX: data, ACK, bulk, retransmits, JOIN.
//! The gateway is governed too (regulatory, independent of mains power).
//!
//! The arithmetic is [`tower_radio::DutyGovernor`], tested on the host; this file reads the clock for it.

use embassy_time::Instant;

/// The EU 868 airtime budget, refilled from the clock.
pub struct DutyGovernor {
    core: tower_radio::DutyGovernor,
    last: Instant,
}

impl DutyGovernor {
    /// EU governor (1 %, 36 s cap), its bucket full.
    pub fn eu() -> Self {
        Self {
            core: tower_radio::DutyGovernor::eu(),
            last: Instant::now(),
        }
    }

    /// Refill from real elapsed time, then try to consume `toa_ms` of airtime.
    /// Returns `false` (don't transmit) if the budget is insufficient.
    pub fn try_tx(&mut self, toa_ms: u32) -> bool {
        let now = Instant::now();
        let elapsed = now.saturating_duration_since(self.last).as_millis() as u32;
        self.last = now;
        self.core.refill_ms(elapsed);
        self.core.try_consume(toa_ms)
    }

    /// Remaining airtime budget (ms).
    #[must_use]
    pub fn budget_ms(&self) -> u32 {
        self.core.budget_ms()
    }
}
