//! When a node sends again what did not arrive.

/// Interval (s) until a sleeping node's next periodic uplink after `misses` consecutive
/// undelivered ones: `period_s` doubled per miss, capped at `cap_s` (the heartbeat), never
/// below `period_s` (and at least 1 s). A node whose gateway is gone (switched off, out of
/// range, the node removed) would otherwise send a confirmed uplink with every retransmission
/// and ACK window on every period forever: on the default 60 s period that averages many times
/// the STOP floor's current, and airtime spent for nobody. The caller resets `misses` on a delivery and
/// on a button press (someone is there; try promptly again).
#[must_use]
pub fn uplink_backoff_s(period_s: u64, cap_s: u64, misses: u8) -> u64 {
    let period = period_s.max(1);
    let backed_off = period.saturating_mul(1u64 << misses.min(32));
    backed_off.min(cap_s.max(period))
}

/// How long (ms) until a node sends its round again (its `Info` and everything it reports) of which
/// a frame was lost: `repeats` is how many times it did so already since the last round that
/// arrived whole, `rand` any uniform value.
///
/// 3 to 9 s, then 9 to 27 s, 27 to 81 s and so on, up to a day: soon at first, as what was lost may
/// be the state of a relay, and the host shows the old one until then; ever later for a gateway that
/// is gone. At a random moment, over a spread that grows with the wait: when the mains comes back,
/// every node of the house sends at the same moment, and those that lost their frames to each other
/// would do so again after any fixed wait.
#[must_use]
pub fn repeat_after_ms(repeats: u8, rand: u32) -> u32 {
    const DAY_MS: u32 = 86_400_000;
    let least = 3u32
        .saturating_pow(repeats.min(20) as u32 + 1)
        .saturating_mul(1_000)
        .min(DAY_MS / 3);
    least + rand % (2 * least + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// No miss: the configured period. Each miss doubles it, up to the heartbeat cap, and it never
    /// overflows however many misses pile up.
    #[test]
    fn uplink_backoff_doubles_to_the_cap() {
        assert_eq!(uplink_backoff_s(60, 900, 0), 60);
        assert_eq!(uplink_backoff_s(60, 900, 1), 120);
        assert_eq!(uplink_backoff_s(60, 900, 3), 480);
        assert_eq!(uplink_backoff_s(60, 900, 4), 900);
        assert_eq!(uplink_backoff_s(60, 900, 255), 900);
        assert_eq!(uplink_backoff_s(u64::MAX / 2, u64::MAX, 255), u64::MAX);
    }

    /// A cap below the period (heartbeat shorter than the measuring period) never shortens the
    /// period itself, and a zero period still waits a second.
    #[test]
    fn uplink_backoff_never_below_the_period() {
        assert_eq!(uplink_backoff_s(300, 60, 0), 300);
        assert_eq!(uplink_backoff_s(300, 60, 5), 300);
        assert_eq!(uplink_backoff_s(0, 0, 0), 1);
    }

    #[test]
    fn a_lost_round_goes_again_soon_then_ever_later() {
        for (repeats, from, to) in [
            (0, 3_000, 9_000),
            (1, 9_000, 27_000),
            (2, 27_000, 81_000),
            (8, 19_683_000, 59_049_000),
            (9, 28_800_000, 86_400_000),
            (255, 28_800_000, 86_400_000),
        ] {
            let spread = to - from;
            assert_eq!(repeat_after_ms(repeats, 0), from);
            assert_eq!(repeat_after_ms(repeats, spread), to);
            assert_eq!(repeat_after_ms(repeats, spread + 1), from);
            let any = repeat_after_ms(repeats, u32::MAX);
            assert!((from..=to).contains(&any), "{repeats}: {any}");
        }
    }
}
