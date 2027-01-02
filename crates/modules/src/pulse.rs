//! A pulse counter out of a line's edges: a meter's or a flow sensor's contact, which closes for a moment
//! with every litre or watt-hour.
//!
//! It needs no timer: an edge tells how long the line held the level before it, and a level counts only if
//! it held for the debounce time. So the counting can be done in the edge's interrupt, whatever else the
//! MCU is at, and a contact's bouncing and a spike on a long cable are not pulses.

/// The largest count; the next one after it is 0.
pub const MAX: u32 = i32::MAX as u32;

/// The pulses of one line, closed (low) for the length of each. Times are in any one unit.
#[derive(Clone, Copy, Debug)]
pub struct Counter {
    /// The level that held last: whether the line was open (high).
    held: bool,
    /// The level now, and since when.
    high: bool,
    since: u64,
    count: u32,
}

impl Counter {
    /// From `count`, on a line that is open or closed at `now`. A line that is closed already is in a pulse
    /// that was counted.
    pub const fn new(count: u32, high: bool, now: u64) -> Self {
        Self {
            held: high,
            high,
            since: now,
            count,
        }
    }

    /// An edge at `now`, after which the line is open (`high`) or closed. Two edges so close that they come
    /// as one leave the level what it was: that is a spike, and the level starts to hold anew.
    pub fn edge(&mut self, high: bool, now: u64, debounce: u64) {
        self.settle(now, debounce);
        self.high = high;
        self.since = now;
    }

    /// The pulses until `now`, the one that the line is in among them.
    pub fn count(&mut self, now: u64, debounce: u64) -> u32 {
        self.settle(now, debounce);
        self.count
    }

    /// Go on from `count`; a pulse that the line is in belongs to it.
    pub fn set(&mut self, count: u32, now: u64, debounce: u64) {
        self.settle(now, debounce);
        self.count = count.min(MAX);
    }

    fn settle(&mut self, now: u64, debounce: u64) {
        if self.high != self.held && now.saturating_sub(self.since) >= debounce {
            self.held = self.high;
            if !self.held {
                self.count = if self.count >= MAX { 0 } else { self.count + 1 };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEBOUNCE: u64 = 20;

    /// The count after the line went through `edges` (time, level) and was left alone until `end`.
    fn count(high: bool, edges: &[(u64, bool)], end: u64) -> u32 {
        let mut counter = Counter::new(0, high, 0);
        for &(at, high) in edges {
            counter.edge(high, at, DEBOUNCE);
        }
        counter.count(end, DEBOUNCE)
    }

    #[test]
    fn a_pulse_counts_once_it_held() {
        let pulse = [(100, false), (130, true)];
        assert_eq!(count(true, &pulse, 130), 1, "at its end");
        assert_eq!(count(true, &pulse, 1000), 1);
        assert_eq!(count(true, &pulse[..1], 119), 0, "not yet");
        assert_eq!(count(true, &pulse[..1], 120), 1, "still in it");
        assert_eq!(count(true, &[], 1000), 0);
    }

    #[test]
    fn bouncing_is_one_pulse() {
        let bouncing = [
            (100, false),
            (101, true),
            (103, false),
            (104, true),
            (105, false),
            (150, true),
            (151, false),
            (153, true),
        ];
        assert_eq!(count(true, &bouncing, 1000), 1);
        // And so again: the line has to hold open in between.
        let again: [(u64, bool); 16] =
            core::array::from_fn(|i| (bouncing[i % 8].0 + 200 * (i as u64 / 8), bouncing[i % 8].1));
        assert_eq!(count(true, &again, 1000), 2);
    }

    #[test]
    fn spikes_do_not_count() {
        assert_eq!(
            count(true, &[(100, false), (101, true), (300, false), (305, true)], 900),
            0
        );
        // So short that both edges came as one.
        assert_eq!(count(true, &[(100, true), (300, true)], 900), 0);
        // One in a pulse does not make it two, and only starts its time again.
        assert_eq!(count(true, &[(100, false), (110, false), (131, true)], 900), 1);
        assert_eq!(count(true, &[(100, false), (125, false), (160, true)], 900), 1);
    }

    #[test]
    fn a_fast_meter() {
        // 30 ms closed, 30 ms open: the shortest that a meter's pulse output (DIN 43864) gives.
        let mut counter = Counter::new(7, true, 0);
        for i in 0..1000u64 {
            counter.edge(false, 60 * i + 30, DEBOUNCE);
            counter.edge(true, 60 * i + 60, DEBOUNCE);
        }
        assert_eq!(counter.count(100_000, DEBOUNCE), 1007);
    }

    #[test]
    fn a_line_closed_from_the_start() {
        assert_eq!(count(false, &[], 1000), 0);
        assert_eq!(count(false, &[(100, true), (200, false), (240, true)], 1000), 1);
    }

    #[test]
    fn a_count_that_is_set() {
        let mut counter = Counter::new(7, true, 0);
        counter.edge(false, 100, DEBOUNCE);
        // In the middle of a pulse that held: it is in the new count.
        counter.set(1000, 150, DEBOUNCE);
        assert_eq!(counter.count(160, DEBOUNCE), 1000);
        counter.edge(true, 170, DEBOUNCE);
        counter.edge(false, 300, DEBOUNCE);
        assert_eq!(counter.count(400, DEBOUNCE), 1001);
    }

    #[test]
    fn the_count_goes_round() {
        let mut counter = Counter::new(MAX, true, 0);
        counter.edge(false, 100, DEBOUNCE);
        assert_eq!(counter.count(200, DEBOUNCE), 0);
    }
}
