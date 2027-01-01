//! FHSS beacon-epoch acceptance machine (moved from `firmware/src/radio/net/fhss.rs`; FCC §15.247
//! hopping, the sync-security half).
//!
//! A beacon proves nothing: it is sealed under a key anyone can compute from the gateway's address
//! (`gateway_network_key`), so it may be a recorded one or a made-up one. What a node can do about that
//! is decided here: while it tracks, only the beacon of the same session (the gateway's **epoch**, its
//! boot-id) and of exactly the slot it expects counts; while it scans, it takes **two consistent
//! beacons**. And nothing a beacon said outlives the schedule it belonged to: one that kept the highest
//! epoch it had ever seen, as this gate did until 2027-01-01, was lost until its next reboot after a single
//! forged beacon of the epoch `u32::MAX`, as every real one counted as an old one from then on. So whoever
//! wants to keep a node from its gateway has to go on sending, as a jammer does.
//!
//! The [`EpochGate`] is the pure decision machine; the firmware keeps the radio, the slot clock (`Instant`
//! anchor) and the EEPROM epoch persistence, and feeds received `(epoch, slot)` pairs plus elapsed-time
//! measurements in.

/// Slots of slack allowed between the slot advance of two acquisition beacons and the real time
/// elapsed between them. During acquisition the node parks on the rendezvous channel until the
/// gateway passes, then meets it on the channels of the next few slots; if it misses those, it
/// hears it one 24 s cycle (`FHSS_N` slots) later. The second beacon's `slot_abs` advance must
/// match the elapsed wall-time (± this slack). A *replayed* capture carries a FIXED `slot_abs`, so
/// a second copy fails this check (its slot didn't advance) and the anchor is never committed:
/// the two-beacon consistency guard.
pub const ACQUIRE_SLOT_SLACK: u32 = 3;

/// Consecutive missed beacons the node rides through on its predicted channel
/// (keeping its clock anchor) before giving up and re-scanning from the rendezvous
/// channel. The anchor's drift over this span (24·300 ms·100 ppm ≈ 720 µs) stays far
/// inside the beacon RX window, so the prediction is still correct and a fade up to
/// ~24·300 ms ≈ 7 s re-locks within one slot once RF returns, *without* a sync loss
/// or a ~1-cycle rendezvous. A genuinely dead/restarted gateway is detected in ~7 s,
/// then recovered via the rendezvous channel.
pub const REACQUIRE_LIMIT: u32 = 24;

/// Worst-case relative drift between a node's and its gateway's slot clocks (ppm): both run off
/// a 32.768 kHz crystal, ±20 ppm at 25 °C plus the parabolic temperature term (about -0.034
/// ppm/°C²: some 70 ppm at -20 °C on an outdoor node against an indoor gateway). 100 ppm covers it.
pub const DRIFT_PPM: u64 = 100;

/// A sleeping node re-acquires the hop schedule by prediction, without the blind rendezvous scan
/// (up to two 24 s cycles): it opens its beacon RX window early and long by the drift its clock
/// may have collected since the last beacon it heard. Returns that slack (ms, each side), or `None`
/// once it exceeds `max_ms` (the slack that still keeps the predicted slot right: half a slot less
/// the guard and the beacon's airtime), when only a rescan can find the schedule.
#[must_use]
pub fn reacquire_slack_ms(since_beacon_ms: u64, max_ms: u64) -> Option<u64> {
    let slack = since_beacon_ms.saturating_mul(DRIFT_PPM).div_ceil(1_000_000);
    (slack <= max_ms).then_some(slack)
}

/// Where a **tracked** beacon puts its slot's boundary on the node's clock (ms): the earlier of
/// what the beacon's receive time says (`measured_ms`) and what the clock predicted from the last
/// anchor (`predicted_ms`), the prediction let later by the drift the clock may have collected in
/// the `since_beacon_ms` since that anchor.
///
/// A receive time is taken when the node's task runs after the radio's interrupt, so it can only
/// be late, never early: by nothing most of the time, by tens of milliseconds when another task
/// holds the processor just then (an EEPROM write). Anchoring on such a stamp moves every later
/// beacon window late by as much; past the window's guard the node hears no beacon any more,
/// cannot correct itself, and rescans (up to 24 s) after [`REACQUIRE_LIMIT`] misses. A node that
/// tracks every beacon (a listening one) met this about once in forty downlinks on the bench.
/// Lateness beyond the drift is therefore not believed; an earlier stamp always is, so one
/// on-time beacon undoes whatever lateness the anchor still holds.
#[must_use]
pub fn tracked_boundary_ms(predicted_ms: u64, measured_ms: u64, since_beacon_ms: u64) -> u64 {
    let drift = since_beacon_ms.saturating_mul(DRIFT_PPM).div_ceil(1_000_000);
    measured_ms.min(predicted_ms.saturating_add(drift))
}

/// Master epoch bump rule: the next session's epoch is the stored one + 1 (starting from 1 on a
/// virgin store), saturating: another one than any previous session's, so that a node never takes the
/// beacons of two sessions for one schedule.
#[must_use]
pub fn next_master_epoch(stored: Option<u32>) -> u32 {
    stored.unwrap_or(0).saturating_add(1)
}

/// Verdict on a beacon received while tracking (a clock anchor is held).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackVerdict {
    /// The one expected: re-anchor the clock to it (→ Synced, misses reset).
    ReAnchor,
    /// Of another session or another slot: do NOT touch the clock; the caller treats the slot as a
    /// miss ([`EpochGate::beacon_missed`]).
    Ignore,
}

/// Verdict after a slot whose beacon did not re-anchor (missed or ignored).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MissVerdict {
    /// Ride through on the kept anchor (drift ≪ the RX window for many slots).
    KeepPredicting,
    /// The anchor is too stale to trust ([`REACQUIRE_LIMIT`] consecutive misses); drop it, forget the
    /// session ([`EpochGate::reset`] to 0) and fall back to scanning the rendezvous channel.
    Rescan,
}

/// Verdict on a beacon received while scanning (acquisition, no anchor held).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanVerdict {
    /// Keep scanning for a time-consistent successor. `replaced` = this beacon became the held
    /// candidate, so the caller re-stamps its candidate-arrival clock and follows its schedule;
    /// `false` = it is the held one once more (a replayed capture): the clock must NOT move, and the
    /// caller stays on the rendezvous channel, or one capture sent again and again would keep the node
    /// from ever hearing the gateway there.
    Hold { replaced: bool },
    /// Two-beacon consistency satisfied: commit the anchor to THIS beacon (→ Synced).
    Lock,
}

/// The node/master epoch state plus the node's miss counter and acquisition candidate.
///
/// Master: `epoch` is this gateway session's monotonic epoch (boot-id) stamped into every beacon.
/// Node: `epoch` is the session whose schedule it tracks (0 = none, it scans). A gateway that
/// restarted has another one, and another schedule: the node finds it by scanning.
#[derive(Debug, Clone, Copy)]
pub struct EpochGate {
    epoch: u32,
    /// Consecutive tracked slots without an accepted beacon (see [`REACQUIRE_LIMIT`]).
    miss: u32,
    /// Node acquisition scratch: the `(epoch, slot_abs)` of the first beacon seen while
    /// unanchored, held until a second, time-consistent beacon confirms it (see
    /// [`ACQUIRE_SLOT_SLACK`]); its arrival time stays with the caller, which passes the
    /// elapsed slots back in. A replayed capture never produces a consistent successor, so it
    /// can never commit an anchor.
    candidate: Option<(u32, u32)>,
}

impl Default for EpochGate {
    fn default() -> Self {
        Self::new()
    }
}

impl EpochGate {
    /// A gate with no epoch seen (0), no misses, no candidate.
    #[must_use]
    pub fn new() -> Self {
        Self {
            epoch: 0,
            miss: 0,
            candidate: None,
        }
    }

    /// Start over: a master passes its bumped session epoch ([`next_master_epoch`]), a node 0, when it
    /// begins and whenever it gives its anchor up to scan. It keeps nothing of the schedule it had: its
    /// epoch may have come from a forged beacon.
    pub fn reset(&mut self, epoch: u32) {
        self.epoch = epoch;
        self.miss = 0;
        self.candidate = None;
    }

    /// The current epoch (master: stamped into every beacon; node: the session it tracks).
    #[must_use]
    pub fn epoch(&self) -> u32 {
        self.epoch
    }

    /// Offer a beacon received while tracking (anchor held), against the node's
    /// `predicted_slot`. Re-anchor only to a beacon of (a) the session the node tracks and (b) exactly
    /// the predicted slot. That is the only one a real gateway can send there: the node listens on the
    /// predicted slot's channel, and the gateway is back on that one a cycle later. A restarted gateway
    /// has another epoch and a slot near 0; it is recovered via the rescan path
    /// ([`beacon_missed`](Self::beacon_missed) → [`MissVerdict::Rescan`]), and so is a node that
    /// tracks a forged schedule.
    pub fn offer_tracked(&mut self, epoch: u32, slot_abs: u32, predicted_slot: u32) -> TrackVerdict {
        if epoch == self.epoch && slot_abs == predicted_slot {
            self.miss = 0; // re-anchored
            TrackVerdict::ReAnchor
        } else {
            TrackVerdict::Ignore
        }
    }

    /// A tracked slot passed without an accepted beacon (missed, or it failed
    /// [`offer_tracked`](Self::offer_tracked)): count it, and decide whether the anchor is
    /// still trustworthy ([`MissVerdict::KeepPredicting`]) or too stale
    /// ([`MissVerdict::Rescan`], after [`REACQUIRE_LIMIT`] consecutive misses).
    pub fn beacon_missed(&mut self) -> MissVerdict {
        self.miss += 1;
        if self.miss >= REACQUIRE_LIMIT {
            MissVerdict::Rescan
        } else {
            MissVerdict::KeepPredicting
        }
    }

    /// Offer a beacon received while scanning (no anchor). `elapsed_slots` is the wall-clock
    /// time since the held candidate's arrival, in whole slots (`elapsed_ms / FHSS_SLOT_MS`,
    /// measured by the caller; `None` when no candidate is held).
    ///
    /// Two-beacon consistency: commit an anchor only once a SECOND beacon of the SAME epoch
    /// advances its slot in step with the real time elapsed since the first. A replayed capture
    /// repeats one fixed `slot_abs`, so a second copy's slot didn't advance: the check fails and
    /// no anchor is committed. A real gateway's beacons advance one slot per 300 ms, whether the
    /// node hears the next one or that of the next rendezvous pass (`FHSS_N` slots later).
    pub fn offer_scanning(&mut self, epoch: u32, slot_abs: u32, elapsed_slots: Option<u32>) -> ScanVerdict {
        let consistent = match (self.candidate, elapsed_slots) {
            (Some((e0, s0)), Some(time_adv)) => {
                e0 == epoch && slot_abs > s0 && (slot_abs - s0).abs_diff(time_adv) <= ACQUIRE_SLOT_SLACK
            }
            _ => false,
        };
        if consistent {
            self.candidate = None;
            self.epoch = epoch; // the session we've now locked to
            self.miss = 0; // locked: misses reset
            ScanVerdict::Lock
        } else {
            // Any beacon but the held one once more becomes the candidate. None may be held against the
            // others for good: until 2027-01-01 a lower epoch, or a lower slot of the same one, could not
            // take the place of the candidate, so one forged beacon far ahead of the gateway's held that
            // place until the node rebooted. The repeated one is a replayed capture; see
            // [`ScanVerdict::Hold`].
            let replaced = self.candidate != Some((epoch, slot_abs));
            if replaced {
                self.candidate = Some((epoch, slot_abs));
            }
            ScanVerdict::Hold { replaced }
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn reacquire_slack_grows_with_the_sleep_and_gives_up_past_the_bound() {
        use super::reacquire_slack_ms;
        assert_eq!(reacquire_slack_ms(0, 120), Some(0));
        // A beacon a slot ago: under a millisecond either way.
        assert_eq!(reacquire_slack_ms(300, 120), Some(1));
        // The node's 15 min resync: 90 ms either way, inside the bound.
        assert_eq!(reacquire_slack_ms(900_000, 120), Some(90));
        assert_eq!(reacquire_slack_ms(1_200_000, 120), Some(120));
        // Longer, and the predicted slot may be the wrong one: rescan.
        assert_eq!(reacquire_slack_ms(1_200_001, 120), None);
        assert_eq!(reacquire_slack_ms(u64::MAX, 120), None);
    }

    /// A beacon stamped late (the task ran late) must not move the slot clock late; one stamped
    /// earlier than predicted is believed; real drift is followed.
    #[test]
    fn a_late_stamp_does_not_move_the_tracked_boundary() {
        // On time, one slot after the anchor: the measurement stands (within the drift's 1 ms).
        assert_eq!(tracked_boundary_ms(10_300, 10_300, 300), 10_300);
        assert_eq!(tracked_boundary_ms(10_300, 10_301, 300), 10_301);
        // Stamped 40 ms late (an EEPROM write held the processor): the prediction is kept, let
        // later by one slot's drift only.
        assert_eq!(tracked_boundary_ms(10_300, 10_340, 300), 10_301);
        // Earlier than predicted (the anchor itself was late, or the clocks drift apart the
        // other way): taken as it is.
        assert_eq!(tracked_boundary_ms(10_300, 10_288, 300), 10_288);
        // After a sleep the clock may have drifted far: 15 minutes allow 90 ms either way.
        assert_eq!(tracked_boundary_ms(900_000, 900_050, 900_000), 900_050);
        assert_eq!(tracked_boundary_ms(900_000, 900_200, 900_000), 900_090);
        // A run of late stamps walks the boundary by the drift only, a millisecond a slot at
        // most, and the first on-time beacon takes it back.
        let mut anchor = 0u64;
        for slot in 1..=5u64 {
            anchor = tracked_boundary_ms(anchor + 300, slot * 300 + 40, 300);
        }
        assert_eq!(anchor, 5 * 300 + 5);
        assert_eq!(tracked_boundary_ms(anchor + 300, 6 * 300, 300), 6 * 300);
        // No overflow at the ends.
        assert_eq!(tracked_boundary_ms(u64::MAX, u64::MAX, u64::MAX), u64::MAX);
        assert_eq!(tracked_boundary_ms(0, 0, 0), 0);
    }

    use super::*;

    /// FHSS channel count the firmware uses (`config::FHSS_N`), mirrored so the acquisition
    /// tests exercise realistic one-cycle slot advances without importing the firmware crate.
    const FHSS_N: u32 = 80;

    /// `true` if a verdict is a Hold (of either `replaced` flavour), for the many asserts that
    /// only care that acquisition hasn't locked/rejected yet, not which beacon is the candidate.
    fn held(v: ScanVerdict) -> bool {
        matches!(v, ScanVerdict::Hold { .. })
    }

    /// Acquire a fresh node gate onto `epoch`, starting at `slot`: first beacon held, second
    /// one cycle later (consistent) locks. Returns the locked gate.
    fn locked_gate(epoch: u32, slot: u32) -> EpochGate {
        let mut g = EpochGate::new();
        g.reset(0);
        assert!(held(g.offer_scanning(epoch, slot, None)));
        assert_eq!(
            g.offer_scanning(epoch, slot + FHSS_N, Some(FHSS_N)),
            ScanVerdict::Lock
        );
        g
    }

    // --- master epoch bump -----------------------------------------------------------------

    #[test]
    fn master_epoch_bumps_monotonically() {
        assert_eq!(next_master_epoch(None), 1); // virgin store → first session is epoch 1
        assert_eq!(next_master_epoch(Some(1)), 2);
        assert_eq!(next_master_epoch(Some(41)), 42);
        // Saturates rather than wrapping back to an old (replayable) epoch.
        assert_eq!(next_master_epoch(Some(u32::MAX)), u32::MAX);
    }

    // --- acquisition (scanning) ------------------------------------------------------------

    /// Two consistent beacons of the same epoch, one cycle apart, lock; the gate then holds
    /// that session's epoch.
    #[test]
    fn two_consistent_beacons_lock() {
        let g = locked_gate(5, 1000);
        assert_eq!(g.epoch(), 5);
    }

    /// The node meets the gateway again in one of the slots after the first beacon: that one confirms
    /// it as well. (300 ms may measure as no whole slot.) The first beacon sent once more does not.
    #[test]
    fn the_next_slots_beacon_locks() {
        for (slots, elapsed) in [(1, 0), (1, 1), (2, 1), (4, 4)] {
            let mut g = EpochGate::new();
            assert!(held(g.offer_scanning(5, 1000, None)));
            assert_eq!(
                g.offer_scanning(5, 1000, Some(elapsed)),
                ScanVerdict::Hold { replaced: false }
            );
            assert_eq!(
                g.offer_scanning(5, 1000 + slots, Some(elapsed)),
                ScanVerdict::Lock
            );
        }
    }

    /// A single beacon NEVER locks, whatever its epoch or slot. The two-beacon guard means a
    /// single replayed capture can't anchor the node.
    #[test]
    fn single_beacon_never_locks() {
        for (epoch, slot) in [(1u32, 0u32), (5, 1000), (u32::MAX, u32::MAX)] {
            let mut g = EpochGate::new();
            assert!(held(g.offer_scanning(epoch, slot, None)));
        }
    }

    /// A replayed capture repeats one fixed slot_abs: however often it is replayed, and whatever
    /// real time elapses between copies, the slot never advances (`slot_abs > s0` fails); the
    /// anchor is never committed. Crucially each replay returns `replaced: false`, so it does NOT
    /// evict the genuine held candidate: the #5 DoS fix. (Before it, a periodic replay reset the
    /// candidate, and the caller's elapsed-time clock, every time, denying acquisition forever.)
    #[test]
    fn replayed_fixed_capture_never_anchors() {
        let mut g = EpochGate::new();
        assert_eq!(
            g.offer_scanning(7, 500, None),
            ScanVerdict::Hold { replaced: true }
        ); // first: held
        for elapsed in [0u32, 1, FHSS_N, 10 * FHSS_N] {
            assert_eq!(
                g.offer_scanning(7, 500, Some(elapsed)),
                ScanVerdict::Hold { replaced: false }, // does not displace the genuine candidate
                "elapsed {elapsed}"
            );
        }
    }

    /// A capture sent again and again between the gateway's beacons does not deny acquisition: whichever
    /// of the two came last is the candidate, and the gateway's next slots confirm its own.
    #[test]
    fn replay_does_not_deny_acquisition() {
        let mut g = EpochGate::new();
        for (epoch, slot) in [(5, 700), (4, 9000), (5, 50_000)] {
            assert_eq!(
                g.offer_scanning(epoch, slot, Some(3)),
                ScanVerdict::Hold { replaced: true }
            );
            assert_eq!(
                g.offer_scanning(epoch, slot, Some(3)),
                ScanVerdict::Hold { replaced: false }
            );
            // The gateway comes by, and the node meets it in the next slot.
            let mut g = g;
            assert_eq!(
                g.offer_scanning(5, 1000, Some(3)),
                ScanVerdict::Hold { replaced: true }
            );
            assert_eq!(g.offer_scanning(5, 1001, Some(1)), ScanVerdict::Lock);
            assert_eq!(g.epoch(), 5);
        }
    }

    /// Nor does a single forged beacon, whatever session and slot it names: the gateway's own takes its
    /// place, with a lower epoch and a lower slot as well.
    #[test]
    fn one_forged_beacon_does_not_deny_acquisition() {
        for (epoch, slot) in [(u32::MAX, 1000), (u32::MAX, u32::MAX), (5, u32::MAX), (0, 0)] {
            let mut g = EpochGate::new();
            assert!(held(g.offer_scanning(epoch, slot, None)));
            assert_eq!(
                g.offer_scanning(5, 1000, Some(20)),
                ScanVerdict::Hold { replaced: true },
                "epoch {epoch} slot {slot}"
            );
            assert_eq!(g.offer_scanning(5, 1001, Some(1)), ScanVerdict::Lock);
        }
    }

    /// Two of them, consistent, lock the node to a schedule nobody keeps (no gate can tell): it misses its
    /// beacons, and a gate that starts over finds the gateway, whose epoch is lower.
    #[test]
    fn a_forged_schedule_ends_with_its_beacons() {
        let mut g = locked_gate(u32::MAX, 1000);
        for _ in 1..REACQUIRE_LIMIT {
            assert_eq!(g.beacon_missed(), MissVerdict::KeepPredicting);
        }
        assert_eq!(g.beacon_missed(), MissVerdict::Rescan);
        g.reset(0);
        assert!(held(g.offer_scanning(5, 2000, None)));
        assert_eq!(g.offer_scanning(5, 2001, Some(1)), ScanVerdict::Lock);
        assert_eq!(g.epoch(), 5);
    }

    /// The everyday loss of sync: a fade, not a gateway restart. The node rescans and hears the
    /// SAME session again: held, and its consistent successor locks.
    #[test]
    fn same_session_relocks_after_a_rescan() {
        let mut g = locked_gate(5, 1000);
        for _ in 0..REACQUIRE_LIMIT {
            let _ = g.beacon_missed();
        }
        g.reset(0);
        assert_eq!(
            g.offer_scanning(5, 9000, None),
            ScanVerdict::Hold { replaced: true }
        );
        assert_eq!(
            g.offer_scanning(5, 9000 + FHSS_N, Some(FHSS_N)),
            ScanVerdict::Lock
        );
        assert_eq!(g.epoch(), 5);
    }

    /// Equal-epoch beacons must advance the slot in step with elapsed time, within
    /// ACQUIRE_SLOT_SLACK (the exact boundary: |slot_adv − time_adv| == SLACK locks,
    /// SLACK + 1 holds).
    #[test]
    fn acquire_slot_slack_exact_boundary() {
        for (delta, locks) in [
            (0u32, true),
            (ACQUIRE_SLOT_SLACK, true),
            (ACQUIRE_SLOT_SLACK + 1, false),
        ] {
            // Slot advanced by FHSS_N while time advanced FHSS_N ± delta.
            for time_adv in [FHSS_N - delta, FHSS_N + delta] {
                let mut g = EpochGate::new();
                assert!(held(g.offer_scanning(3, 100, None)));
                let v = g.offer_scanning(3, 100 + FHSS_N, Some(time_adv));
                if locks {
                    assert_eq!(v, ScanVerdict::Lock, "±{delta}");
                } else {
                    assert!(held(v), "±{delta}");
                }
            }
        }
    }

    /// The slot must advance strictly forwards: an equal or *backwards* slot never locks even
    /// if the elapsed time is tiny (slot_abs > s0 is required, not just slack-consistency).
    #[test]
    fn acquire_requires_forward_slot() {
        let mut g = EpochGate::new();
        assert_eq!(
            g.offer_scanning(3, 100, None),
            ScanVerdict::Hold { replaced: true }
        ); // first
        // Neither locks; the equal one is the candidate once more, the other takes its place.
        assert_eq!(
            g.offer_scanning(3, 100, Some(0)),
            ScanVerdict::Hold { replaced: false }
        ); // equal
        assert_eq!(
            g.offer_scanning(3, 99, Some(0)),
            ScanVerdict::Hold { replaced: true }
        ); // backwards
    }

    /// Beacons of two sessions can't lock, however well their slots agree; the second replaces the
    /// candidate, and a consistent successor of the SAME epoch then locks.
    #[test]
    fn epoch_mismatch_replaces_candidate() {
        let mut g = EpochGate::new();
        assert!(held(g.offer_scanning(3, 100, None)));
        // A newer session appears mid-acquisition: held instead (e0 == epoch fails → Hold).
        assert!(held(g.offer_scanning(4, 101, Some(1))));
        assert!(held(g.offer_scanning(4, 20, Some(FHSS_N))));
        assert_eq!(g.offer_scanning(4, 20 + FHSS_N, Some(FHSS_N)), ScanVerdict::Lock);
        assert_eq!(g.epoch(), 4);
    }

    /// An inconsistent pair replaces the candidate with the newest beacon (the guard restarts
    /// from it); a following beacon consistent with the NEW candidate locks.
    #[test]
    fn inconsistent_pair_restarts_from_newest() {
        let mut g = EpochGate::new();
        assert!(held(g.offer_scanning(3, 100, None)));
        // Slot jumped far more than time elapsed → inconsistent, becomes the new candidate.
        assert!(held(g.offer_scanning(3, 100 + 10 * FHSS_N, Some(FHSS_N))));
        // Consistent with the NEW candidate (not the old one) → locks.
        let s = 100 + 10 * FHSS_N;
        assert_eq!(g.offer_scanning(3, s + FHSS_N, Some(FHSS_N)), ScanVerdict::Lock);
    }

    /// After a gateway restart (epoch bump), a locked-then-lost node re-locks onto the NEW
    /// session, and tracks that one only.
    #[test]
    fn epoch_bump_relocks_onto_the_new_session() {
        let mut g = locked_gate(5, 1000);
        g.reset(0);
        assert!(held(g.offer_scanning(6, 10, None)));
        assert_eq!(g.offer_scanning(6, 10 + FHSS_N, Some(FHSS_N)), ScanVerdict::Lock);
        assert_eq!(g.epoch(), 6);
        assert_eq!(g.offer_tracked(5, 1000, 1000), TrackVerdict::Ignore);
    }

    // --- tracking (anchored) ---------------------------------------------------------------

    /// While tracking, only the predicted slot's beacon re-anchors: one slot off is no beacon a gateway
    /// sends on that channel then.
    #[test]
    fn only_the_predicted_slot_re_anchors() {
        let mut g = locked_gate(5, 1000);
        for slot in [0, 1999, 2001, 2000 + FHSS_N, u32::MAX] {
            assert_eq!(
                g.offer_tracked(5, slot, 2000),
                TrackVerdict::Ignore,
                "slot {slot}"
            );
        }
        assert_eq!(g.offer_tracked(5, 2000, 2000), TrackVerdict::ReAnchor);
    }

    /// Nor does the predicted slot's beacon of any other session, older or newer: a node that took a
    /// newer one for its own (until 2027-01-01) was led away by a single forged beacon.
    #[test]
    fn only_the_tracked_session_re_anchors() {
        let mut g = locked_gate(5, 1000);
        for epoch in [0, 4, 6, u32::MAX] {
            assert_eq!(
                g.offer_tracked(epoch, 2000, 2000),
                TrackVerdict::Ignore,
                "epoch {epoch}"
            );
            assert_eq!(g.epoch(), 5);
        }
        assert_eq!(g.offer_tracked(5, 2000, 2000), TrackVerdict::ReAnchor);
    }

    /// A restarted gateway (higher epoch, slot near 0) fails the prediction check while an
    /// anchor is held; it must be recovered via misses → rescan, never by yanking the clock.
    #[test]
    fn tracked_ignores_restarted_gateway_off_prediction() {
        let mut g = locked_gate(5, 100_000);
        assert_eq!(g.offer_tracked(6, 3, 101_000), TrackVerdict::Ignore);
    }

    /// Misses accrue to REACQUIRE_LIMIT before the anchor is given up: 23 misses ride through,
    /// the 24th rescans. A re-anchor resets the run.
    #[test]
    fn miss_limit_exact() {
        let mut g = locked_gate(5, 1000);
        for i in 1..REACQUIRE_LIMIT {
            assert_eq!(g.beacon_missed(), MissVerdict::KeepPredicting, "miss {i}");
        }
        assert_eq!(g.beacon_missed(), MissVerdict::Rescan);

        // Fresh lock → the counter starts over.
        let mut g = locked_gate(5, 1000);
        for _ in 0..10 {
            assert_eq!(g.beacon_missed(), MissVerdict::KeepPredicting);
        }
        assert_eq!(g.offer_tracked(5, 2000, 2000), TrackVerdict::ReAnchor); // resets misses
        for i in 1..REACQUIRE_LIMIT {
            assert_eq!(
                g.beacon_missed(),
                MissVerdict::KeepPredicting,
                "miss {i} after re-anchor"
            );
        }
        assert_eq!(g.beacon_missed(), MissVerdict::Rescan);
    }

    /// An ignored beacon does not itself count a miss (the caller counts the slot once, via
    /// beacon_missed); pin the split so double-counting can't creep in.
    #[test]
    fn ignored_beacon_does_not_count_twice() {
        let mut g = locked_gate(5, 1000);
        for _ in 0..(REACQUIRE_LIMIT - 1) {
            assert_eq!(g.offer_tracked(4, 2000, 2000), TrackVerdict::Ignore); // replay attempt…
            assert_eq!(g.beacon_missed(), MissVerdict::KeepPredicting); // …counted once by the caller
        }
        assert_eq!(g.beacon_missed(), MissVerdict::Rescan);
    }

    // --- session reset ---------------------------------------------------------------------

    /// `reset` re-arms the gate for a new session: node (epoch 0) accepts any epoch again;
    /// master carries its bumped boot-id.
    #[test]
    fn reset_rearms_the_gate() {
        let mut g = locked_gate(9, 1000);
        g.reset(0); // node re-enables FHSS: no gateway epoch seen yet this session
        assert_eq!(g.epoch(), 0);
        assert!(held(g.offer_scanning(1, 10, None))); // low epoch OK again
        g.reset(next_master_epoch(Some(9))); // master session
        assert_eq!(g.epoch(), 10);
    }
}
