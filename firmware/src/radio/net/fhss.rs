//! US 915 **FHSS** (FCC §15.247 frequency hopping). `impl Net` block over
//! [`super::Net`].
//!
//! Star topology, gateway = hop time-master. The gateway runs a free-running hop
//! clock (a crystal-time epoch, see [`Lse`]) and, each 300 ms slot, retunes to that slot's
//! pseudo-random channel and broadcasts a **Beacon** (slot index), then listens.
//! A node blind-rendezvous: it parks on a fixed channel ([`FHSS_RENDEZVOUS_CH`]),
//! and since the permutation visits every channel exactly once per cycle, the
//! gateway sweeps onto the rendezvous channel within ≤ 1 cycle, guaranteed. From
//! the beacon's slot index + arrival time the node reconstructs the gateway's
//! epoch, meets it on the next slot's channel to have that confirmed by a second
//! beacon, then hops in lockstep, re-aligning on each beacon.
//!
//! A sleeping node does that for each of its sends. A node of the **listening** class
//! (docs/firmware/radio.md, "Node classes") follows the schedule all the time, receiving on each
//! slot's channel between its own sends ([`Net::fhss_node_listen`]), and the master sends it a
//! queued downlink in the current slot, after the slot's uplinks had their turn
//! ([`Net::fhss_master_slot`]). The plan of such a slot is the `tower_net::slot` kernel's.
//!
//! **Compliance (sized for margin, not the limit):** 80 channels × 300 ms slot →
//! cycle 24 s > 20 s. The hop permutation is **fixed across cycles** (see
//! [`hop_channel`]), so a channel recurs at the *same* slot offset every cycle and its
//! successive visits are exactly 24 s apart (strictly more than the 20 s averaging
//! window), so it is *tuned* at most once per window = ≤ 0.3 s (25 % under the
//! 0.4 s/20 s limit, strict reading). This spacing is the load-bearing invariant: a
//! *per-cycle-reshuffled* schedule would NOT bound cross-boundary spacing and could
//! double a channel's occupancy inside one window (the defect this design fixes).
//! Occupancy is thus bounded *by the hop schedule*, not a governor; per-channel airtime
//! is still recorded for the compliance histogram / diagnostics. GUARD = 10 ms
//! (measured retune+lock was 762 µs; floor dominates) ≫ the ~30 µs/slot clock drift.
//! (Exact §15.247 numbers are FCC-KDB config to **verify** before any product claim.)

use embassy_time::{Duration, Instant, Timer};

use crate::clock;
// The beacon-epoch acceptance machine (reject-backwards epochs, the two-beacon acquisition
// consistency guard, prediction-slack re-anchoring, the miss/rescan rule) lives in the
// host-testable `tower_net::epoch` kernel, together with its tuning constants
// (`ACQUIRE_SLOT_SLACK`, `FHSS_RESYNC_SLACK`, `REACQUIRE_LIMIT`). This module keeps the radio,
// the crystal-time slot clock and the EEPROM epoch persistence, and delegates each
// accept/reject/lock decision there. Zero behavioural change on target.
use tower_net::epoch::{
    EpochGate, MissVerdict, ScanVerdict, TrackVerdict, next_master_epoch, reacquire_slack_ms,
    tracked_boundary_ms,
};
// The hop-slot plan of a listening node (when in a slot the master sends it a frame of its own,
// and how the node cuts its listening around that time) is the host-testable `tower_net::slot`
// kernel's; this module keeps the clock and the radio, and pins the plan to this slot below.
use tower_net::slot::{MIN_SLICE_MS, SEND_AT_MS, listen_slice_ms};

use super::{
    ACK_TURNAROUND, ACK_WINDOW, Access, KEY_FHSS_EPOCH, NS_NET, Net, Received, SendResult, TX_TIMEOUT,
    read_u32,
};
use crate::radio::ccm::TAG_LEN;
use crate::radio::config::{self, Band, FHSS_N, FHSS_RENDEZVOUS_CH, fhss_freq_hz};
use crate::radio::device::RadioError;
use crate::radio::duty;
use crate::radio::frame::{self, FrameType, HDR_LEN, Header, MAX_FRAME, MAX_PAYLOAD};

/// Slot length (ms). Cycle = `FHSS_N · FHSS_SLOT_MS`; must exceed 20 s so each
/// channel is tuned at most once per compliance window (see module docs).
const FHSS_SLOT_MS: u64 = 300;
/// Per-slot guard (retune lead + clock-skew margin); measured retune ≪ this. Also
/// the lead by which the node opens its beacon RX *before* the slot boundary, so RX
/// is armed before the gateway transmits (covers `rx()` setup latency; without it a
/// late-armed RX can miss the beacon preamble and drop sync).
const GUARD: Duration = Duration::from_millis(10);
/// Time the master leaves its caller between two slots: [`Net::fhss_master_tick`] stops listening
/// this long (plus [`GUARD`]) before the slot ends, so the app's loop (management requests, console
/// writes, housekeeping) runs before the next boundary instead of across it. A loop that ran past
/// the boundary skipped that slot (no beacon, no listening): a product gateway beaconed only ~85 %
/// of its slots with a 10 ms margin, and a node scanning for two consecutive passes over the
/// rendezvous channel lost a whole 24 s cycle per skipped pass. [`Net::fhss_send`]'s slot-straddle
/// rule keeps the same margin, so no exchange runs into the master's cut (and a sender's wait for
/// an ACK that does not come ends there too, [`Net::fhss_ack_window`]).
const MASTER_LOOP_BUDGET: Duration = Duration::from_millis(40);
/// Node RX window for the per-slot beacon: opened `GUARD` early, so it spans
/// `[boundary − GUARD, boundary − GUARD + BEACON_RX_MS]`, generously covering the
/// beacon ToA (~16 ms) + retune/clock jitter (drift ≪ GUARD even across MISS_LIMIT).
const BEACON_RX_MS: u64 = 100;
/// Node park-and-listen window while scanning (> one slot so it can't miss the
/// gateway's pass over the rendezvous channel).
const RENDEZVOUS_RX_MS: u64 = 350;
/// Slots a scanning node follows the schedule its first beacon tells, for the second one that confirms it
/// (`tower_net::epoch`): the next slot's, or one of a few more if that is lost or was no beacon of a
/// schedule at all (a replayed one). Then it is back on the rendezvous channel, where the gateway passes
/// a cycle (24 s) after the first.
const FOLLOW_SLOTS: u32 = 4;
/// How long before a slot's boundary such a node listens. The first beacon's time can only be late (see
/// `tracked_boundary_ms`), by an EEPROM write at worst, and so is the boundary computed from it.
const FOLLOW_EARLY: Duration = Duration::from_millis(60);
// `REACQUIRE_LIMIT` (misses ridden through before rescanning), `ACQUIRE_SLOT_SLACK` (the
// two-beacon acquisition consistency slack) and `FHSS_RESYNC_SLACK` (the tracked-beacon
// prediction slack) moved, docs and all, to `tower_net::epoch` with the decisions they tune.
/// Beacon payload: epoch(4 LE) ‖ cycle(4 LE) ‖ slot_index(1). The leading `epoch` is the
/// gateway's monotonic boot-id (see [`crate::radio::net`]'s `KEY_FHSS_EPOCH`): a node refuses to
/// anchor to an epoch older than the highest it has seen, so a captured beacon replayed from a
/// previous gateway session can't re-sync it.
const BEACON_PL_LEN: usize = 9;
/// Broadcast destination (beacons are network-wide).
const BROADCAST: u32 = 0xFFFF_FFFF;

// The hop cycle must exceed the 20 s compliance window (strict-occupancy margin).
const _: () = assert!(FHSS_N as u64 * FHSS_SLOT_MS > 20_000);

/// Where a slot's active window ends for a node: the guard before the next boundary, in ms from
/// the slot's boundary ([`Net::fhss_slot_left`]).
const SLOT_LISTEN_MS: u32 = (FHSS_SLOT_MS - GUARD.as_millis()) as u32;
/// Where a slot's exchanges end: the master's cut ([`MASTER_LOOP_BUDGET`] plus the guard before the
/// next boundary), in ms from the slot's boundary.
const SLOT_CUT_MS: u64 = FHSS_SLOT_MS - GUARD.as_millis() - MASTER_LOOP_BUDGET.as_millis();
/// The least a hopping sender waits for its ACK ([`Net::fhss_ack_window`]): the receiver's
/// turnaround (20 ms), the replay-lane record a node persists before it acknowledges a downlink
/// (15 to 20 ms of EEPROM), sealing and keying the ACK, its preamble and sync word (4 ms; the
/// receiver then takes the frame to its end), and a margin over the 45 ms or so that makes.
const ACK_MIN_WAIT: Duration = Duration::from_millis(70);
/// Room a full-length confirmed exchange needs before the cut: the frame, the receiver's
/// turnaround, its ACK (the arithmetic of [`Net::fhss_send`]'s slot-straddle rule).
const FULL_EXCHANGE_MS: u64 =
    duty::frame_toa_ms(MAX_FRAME) as u64 + ACK_TURNAROUND.as_millis() + beacon_toa_ms();

// The listening node's slot plan (`tower_net::slot`) against this slot. The master sends such a
// node a frame of its own `SEND_AT_MS` into the slot, on the slot's channel, so the frame adds
// neither a channel nor a transmission outside the slot's dwell. Two things make that time work:
// a full-length exchange started then (20 ms allowed for the code before the transmission) ends
// before the cut, so `fhss_send`'s slot-straddle rule always lets it out;
const _: () = assert!(SEND_AT_MS as u64 + 20 + FULL_EXCHANGE_MS <= SLOT_CUT_MS);
// and a tracking node that missed the slot's beacon has left its beacon window (opened a guard
// early) and armed a slice before it, so a lost beacon does not cost the downlink too.
const _: () = assert!(BEACON_RX_MS - GUARD.as_millis() + MIN_SLICE_MS as u64 <= SEND_AT_MS as u64);

/// Which side of the FHSS link this device plays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FhssRole {
    /// Free-running hop clock + per-slot beacon ([`Net::fhss_master_tick`]).
    Master,
    /// Blind-rendezvous follower ([`Net::fhss_node_tick`]).
    Node,
}

/// Node synchronization state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FhssState {
    /// Parked on the rendezvous channel, waiting for a beacon (also the Lost state).
    Scanning,
    /// Locked to the gateway's hop clock; tracking + re-aligning each beacon.
    Synced,
}

/// FHSS configuration.
#[derive(Debug, Clone, Copy, Default)]
pub struct FhssConfig {
    /// Hop-sequence seed shared by both ends. `0` (default) ⇒ derive from the network key.
    pub seed: u32,
    /// The network key beacons are sealed (master) and opened (node) under, and the default
    /// seed is derived from. `None` ⇒ this device's default key. A product node runs registered
    /// peers only with no default key, so it passes its gateway's
    /// ([`gateway_network_key`](super::gateway_network_key)).
    pub network_key: Option<[u8; 16]>,
}

/// A point in crystal time (ms, [`clock::now_ms`]): the slot clock's timebase, one counter through
/// every sleep. A sleeping node's prediction bridges minutes, which the LSE crystal (±20 ppm) can and
/// HSI16 could not (±1 %, 2500 ppm between two boards measured). Waits are embassy timers, on the same
/// crystal ([`timebase`](crate::timebase)), each shorter than a slot ([`wait_until`]).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Lse(u64);

impl Lse {
    fn now() -> Self {
        Lse(clock::now_ms())
    }

    fn saturating_duration_since(self, earlier: Lse) -> Duration {
        Duration::from_millis(self.0.saturating_sub(earlier.0))
    }

    fn checked_sub(self, d: Duration) -> Option<Lse> {
        self.0.checked_sub(d.as_millis()).map(Lse)
    }
}

impl core::ops::Add<Duration> for Lse {
    type Output = Lse;
    fn add(self, d: Duration) -> Lse {
        Lse(self.0 + d.as_millis())
    }
}

impl core::ops::Sub<Duration> for Lse {
    type Output = Lse;
    fn sub(self, d: Duration) -> Lse {
        Lse(self.0.saturating_sub(d.as_millis()))
    }
}

/// Wait until crystal time `t` (at once if it passed), with an embassy timer for the remainder.
async fn wait_until(t: Lse) {
    let rest = t.saturating_duration_since(Lse::now());
    if rest.as_ticks() > 0 {
        Timer::after(rest).await;
    }
}

/// FHSS runtime state, held on [`Net`] (inert unless `access == Fhss`).
pub(crate) struct Fhss {
    role: FhssRole,
    /// FHSS was enabled (and may be suspended for a fixed-channel exchange, see
    /// [`Net::fhss_suspend`]).
    enabled: bool,
    seed: u32,
    /// The network key beacons are sealed / opened under ([`FhssConfig::network_key`]).
    key: [u8; 16],
    state: FhssState,
    /// Slot-clock anchor `(slot, boundary_instant)`: slot `anchor.0` started at
    /// `anchor.1` on *this device's* clock. Re-anchored each beacon (node) or set
    /// once at enable (master, anchor = `(0, epoch)`). Using an anchor of small
    /// time-deltas (rather than an absolute epoch reconstructed by subtracting
    /// `slot·SLOT`) avoids underflow when the gateway's slot count far
    /// exceeds the node's uptime.
    anchor: Option<(u32, Lse)>,
    last_beacon: Lse,
    cur_channel: u8,
    /// The slot a node's radio is tuned for (`cur_channel` is its channel): set wherever the node
    /// retunes on the schedule, `u32::MAX` once anything else moved the radio (a pairing off the
    /// schedule). A listening node checks it before each receive slice
    /// ([`Net::fhss_node_listen`]): time alone does not say where the receiver is.
    tuned: u32,
    /// The epoch/freshness decision machine (`tower_net::epoch`): the session epoch
    /// (master boot-id / node highest-seen), the miss counter, and the `(epoch, slot)` of the
    /// held acquisition candidate.
    gate: EpochGate,
    /// The gate's held acquisition candidate on this device's clock, as `anchor`: its slot and that
    /// slot's boundary (the kernel is time-free, so the time stays here; elapsed slots are measured
    /// against it and passed in). `Some` iff the gate holds a candidate.
    candidate: Option<(u32, Lse)>,
    /// Per-channel transmitted airtime (ms) accumulated this session: a light
    /// *measurement* for the §15.247 compliance histogram. Occupancy itself is
    /// bounded *structurally* (N=80, cycle 24 s > 20 s ⇒ each channel tuned ≤ once
    /// per 20 s ⇒ ≤ one 300 ms slot), so no per-channel enforcement governor is
    /// needed. (A `[DutyGovernor; 80]` here cost 1.6 KB and overflowed the L0
    /// during deep async poll; this `[u16; 80]` is 160 B.)
    airtime_ms: [u16; FHSS_N as usize],
}

impl Fhss {
    pub(crate) fn disabled() -> Self {
        Self {
            role: FhssRole::Node,
            enabled: false,
            seed: 0,
            key: [0; 16],
            state: FhssState::Scanning,
            anchor: None,
            last_beacon: Lse(0),
            cur_channel: FHSS_RENDEZVOUS_CH,
            tuned: u32::MAX,
            gate: EpochGate::new(),
            candidate: None,
            airtime_ms: [0; FHSS_N as usize],
        }
    }
}

/// One master slot result: the channel beaconed on and any uplink caught + ACKed.
pub struct MasterSlot {
    pub channel: u8,
    pub slot: u32,
    pub received: Option<Received>,
}

/// One node slot result: current sync state, channel, slot index, and whether the
/// slot's beacon was heard (a re-alignment).
pub struct NodeSlot {
    pub state: FhssState,
    pub channel: u8,
    pub slot: u32,
    pub got_beacon: bool,
}

/// Channel for slot index `i` (0..[`FHSS_N`)) of `cycle` under `seed`: a seeded
/// Fisher-Yates shuffle of `0..FHSS_N` → a perfect permutation (every channel exactly
/// once ⇒ equal use, by construction), deterministic at both ends.
///
/// The permutation is **fixed across cycles**: it is seeded from `seed` alone and does
/// **not** mix in `cycle`. This is a §15.247 compliance requirement, not a stylistic
/// choice: a fresh per-cycle shuffle gives *no* minimum spacing across a cycle boundary,
/// so a channel could fall in the last slot of one cycle and the first slot of the next
/// (~300 ms apart) and thus be occupied twice inside a single 20 s averaging window,
/// exceeding the 0.4 s/20 s per-channel limit. With one fixed permutation every channel
/// recurs at the *same* slot offset each cycle, exactly one cycle
/// (`FHSS_N · FHSS_SLOT_MS` = 24 s > 20 s) apart, so it is tuned at most once per window
/// by construction. `cycle` is kept in the signature (both ends still pass it) for
/// call-site symmetry with the slot decomposition and to leave room for a future
/// schedule that re-keys per cycle *without* reintroducing the adjacency hazard.
#[must_use]
pub fn hop_channel(seed: u32, cycle: u32, i: u8) -> u8 {
    // The permutation math lives in the host-testable `tower_radio` leaf crate (generic
    // over the channel count), where the perfect-permutation + fixed-cycle-spacing §15.247
    // properties are unit-tested; here we just bind it to this radio's `FHSS_N`. No behavioural
    // change: the algorithm (seeded xorshift32 Fisher-Yates, cycle-invariant) is identical.
    tower_radio::hop_channel::<{ FHSS_N as usize }>(seed, cycle, i)
}

/// Beacon time-on-air (ms): a sealed beacon is HDR_LEN + payload + tag bytes.
const fn beacon_toa_ms() -> u64 {
    duty::frame_toa_ms(HDR_LEN + BEACON_PL_LEN + TAG_LEN) as u64
}

impl<const P: usize> Net<P> {
    /// Enable US 915 FHSS at runtime (mutually exclusive with other access modes).
    /// `Master` starts the free-running hop clock now; `Node` starts Scanning. The
    /// seed defaults to a key-derived value so both ends agree without sending it.
    pub async fn enable_fhss(&mut self, role: FhssRole, cfg: FhssConfig) -> Result<(), RadioError> {
        let key = cfg.network_key.unwrap_or(self.default_key);
        let seed = if cfg.seed != 0 {
            cfg.seed
        } else {
            u32::from_le_bytes([key[0], key[1], key[2], key[3]]) | 1
        };
        self.fhss.role = role;
        self.fhss.enabled = true;
        self.fhss.seed = seed;
        self.fhss.key = key;
        self.fhss.candidate = None;
        self.fhss.airtime_ms = [0; FHSS_N as usize];
        self.access = Access::Fhss;
        match role {
            FhssRole::Master => {
                // Bump + persist the monotonic epoch so this session's beacons are strictly newer
                // than any previous session's; nodes reject the older ones as replays. Best
                // effort: if the write fails we still advance in RAM (a reboot might then reuse the
                // epoch, only weakening replay protection, never breaking sync). The bump rule is
                // the kernel's (`next_master_epoch`); the EEPROM read/write is ours.
                let nkv = self.kv.scope(NS_NET);
                let next = next_master_epoch(read_u32(nkv, KEY_FHSS_EPOCH));
                let _ = nkv.set_bytes(KEY_FHSS_EPOCH, &next.to_le_bytes());
                self.fhss.gate.reset(next);
                self.fhss.state = FhssState::Synced;
                self.fhss.anchor = Some((0, Lse::now()));
            }
            FhssRole::Node => {
                self.fhss.gate.reset(0); // no gateway epoch seen yet this session
                self.fhss.state = FhssState::Scanning;
                self.fhss.anchor = None;
                self.fhss.cur_channel = FHSS_RENDEZVOUS_CH;
                self.fhss.tuned = u32::MAX;
            }
        }
        Ok(())
    }

    /// Leave FHSS → plain duty mode. The caller selects the next band via `set_band`.
    pub async fn disable_fhss(&mut self) -> Result<(), RadioError> {
        self.access = Access::Duty;
        self.fhss.enabled = false;
        self.set_band(Band::Eu868, 0).await // with the band's duty governor
    }

    /// Step out of hopping for a short fixed-channel exchange (OTA pairing on US 915, at
    /// §15.249 power: see [`Net::set_tx_power`]): plain duty mode on `band` channel 0, which on
    /// US 915 is the rendezvous carrier (915.0 MHz, [`FHSS_RENDEZVOUS_CH`]). The hop state is
    /// kept: the master's clock runs on, and [`fhss_resume`](Self::fhss_resume) carries on with
    /// the same schedule, so nodes that were asleep meanwhile still find it by prediction. No-op
    /// unless FHSS is enabled and active.
    pub async fn fhss_suspend(&mut self, band: Band) -> Result<(), RadioError> {
        if !self.fhss.enabled || self.access != Access::Fhss {
            return Ok(());
        }
        self.access = Access::Duty;
        self.set_band(band, 0).await
    }

    /// Back to hopping after [`fhss_suspend`](Self::fhss_suspend). The next tick retunes (a
    /// listening node's next slice ticks first: the radio is tuned for no slot now).
    pub fn fhss_resume(&mut self) {
        if self.fhss.enabled {
            self.access = Access::Fhss;
            self.fhss.tuned = u32::MAX;
        }
    }

    /// Whether FHSS is enabled (active, or suspended by [`fhss_suspend`](Self::fhss_suspend)).
    #[must_use]
    pub fn fhss_enabled(&self) -> bool {
        self.fhss.enabled
    }

    /// Time left in the current slot's active window (to its end less the guard): how long a
    /// node may listen for a downlink on the channel it just sent on. Zero without a clock.
    #[must_use]
    pub fn fhss_slot_left(&self) -> Duration {
        self.fhss_left_to(SLOT_LISTEN_MS)
    }

    /// The current slot on this device's slot clock and the time (ms) into it; `None` without a
    /// clock.
    fn fhss_now(&self) -> Option<(u32, u32)> {
        // The anchor is a slot's boundary, so the time since it divides into whole slots and the
        // time into the current one: one division (a listening node asks between any two slices).
        let (slot, boundary) = self.fhss.anchor?;
        let since = Lse::now().0.saturating_sub(boundary.0);
        Some((
            slot.wrapping_add((since / FHSS_SLOT_MS) as u32),
            (since % FHSS_SLOT_MS) as u32,
        ))
    }

    /// Time left until `end_ms` into the current slot. Zero past it, and without a clock.
    fn fhss_left_to(&self, end_ms: u32) -> Duration {
        let left = self.fhss_now().map_or(0, |(_, into)| end_ms.saturating_sub(into));
        Duration::from_millis(left.into())
    }

    /// How long ago this node last heard a beacon it re-anchored on, while it holds a clock
    /// anchor (`None` before acquisition and after an anchor went stale), in crystal time. A
    /// sleeping node schedules its resync from it: past [`reacquire_slack_ms`]'s bound only a
    /// rescan finds the schedule.
    #[must_use]
    pub fn fhss_since_beacon(&self) -> Option<Duration> {
        (self.fhss.role == FhssRole::Node && self.fhss.anchor.is_some())
            .then(|| Lse::now().saturating_duration_since(self.fhss.last_beacon))
    }

    /// Current FHSS sync state (diagnostics).
    #[must_use]
    pub fn fhss_state(&self) -> FhssState {
        self.fhss.state
    }

    /// Current FHSS channel index (diagnostics).
    #[must_use]
    pub fn fhss_current_channel(&self) -> u8 {
        self.fhss.cur_channel
    }

    /// Transmitted airtime accumulated on channel `ch` this session (ms), for the
    /// compliance histogram.
    #[must_use]
    pub fn fhss_channel_airtime_ms(&self, ch: u8) -> u32 {
        // `.get`, not `[]`: a caller-supplied `ch >= FHSS_N` must return 0, not panic
        // (a panic on this public diagnostic getter is a HardFault reset on the L0).
        self.fhss.airtime_ms.get(ch as usize).map_or(0, |&v| v as u32)
    }

    /// Channel for slot `slot_abs` under `seed`.
    fn fhss_channel_for(seed: u32, slot_abs: u32) -> u8 {
        hop_channel(seed, slot_abs / FHSS_N as u32, (slot_abs % FHSS_N as u32) as u8)
    }

    /// Current absolute slot index from the anchor `(slot, time)` at `now`
    /// (`anchor.slot + elapsed_since_anchor / SLOT`). Small deltas only.
    fn fhss_cur_slot(anchor: (u32, Lse), now: Lse) -> u32 {
        let elapsed_ms = now.saturating_duration_since(anchor.1).as_millis();
        anchor.0 + (elapsed_ms / FHSS_SLOT_MS) as u32
    }

    /// Boundary instant of slot `slot_abs` (≥ `anchor.slot`) from the anchor.
    fn fhss_slot_start(anchor: (u32, Lse), slot_abs: u32) -> Lse {
        anchor.1 + Duration::from_millis((slot_abs - anchor.0) as u64 * FHSS_SLOT_MS)
    }

    /// **Master:** run one slot: retune to the next slot's channel during the
    /// guard, beacon exactly at the slot boundary, then listen the rest of the slot
    /// for an uplink (decoded + auto-ACKed via [`recv`](Self::recv)). Call in a loop.
    ///
    /// Returns `None` if FHSS master mode is not active (no clock anchor), e.g. called
    /// before `enable_fhss(FhssRole::Master, …)` or on a node-role `Net`. This mirrors the
    /// typed refusal of [`send`](Self::send) (`WrongMode`) / [`fhss_send`](Self::fhss_send)
    /// (`NotSynced`) rather than panicking the device on API misuse.
    pub async fn fhss_master_tick(&mut self) -> Option<MasterSlot> {
        self.fhss_master_slot(false).await
    }

    /// **Master:** one slot, as [`fhss_master_tick`](Self::fhss_master_tick), or with `to_send`
    /// one in which the master has a frame of its own for a node that listens on the schedule all
    /// the time (a listening node's queued downlink, docs/firmware/radio.md "Node classes"). Then
    /// it listens only until [`SEND_AT_MS`] into the slot and returns at that time: an uplink
    /// that followed the beacon has started by then and is received to its end and ACKed
    /// (`received`: the master's frame waits for the next slot); with nothing received the
    /// caller [`fhss_send`](Self::fhss_send)s now, on this slot's channel. The node is well
    /// inside a receive slice at that time, whenever it began listening
    /// (`tower_net::slot`), and the exchange ends inside the slot (checked at compile time
    /// above), so the slot keeps its one channel and its dwell: per-channel occupancy stays
    /// bounded by the schedule, and the frames spread over the channels as their slots do.
    pub async fn fhss_master_slot(&mut self, to_send: bool) -> Option<MasterSlot> {
        if self.fhss.role != FhssRole::Master {
            return None;
        }
        let seed = self.fhss.seed;
        let anchor = self.fhss.anchor?;
        let now = Lse::now();
        let slot = Self::fhss_cur_slot(anchor, now) + 1; // beacon the upcoming slot at its boundary
        let ch = Self::fhss_channel_for(seed, slot);
        let t_start = Self::fhss_slot_start(anchor, slot);

        // Retune during the guard, then beacon at the exact boundary.
        let _ = config::set_freq_hz(&mut self.radio, fhss_freq_hz(ch)).await;
        self.fhss.cur_channel = ch;
        self.fhss_tx_beacon(slot, ch, t_start).await;

        // Listen for the rest of the slot's active window for an uplink. (`rx` lets a frame whose
        // sync word arrived before `listen_until` finish, at most `device::SYNC_HOLD` ≈ 55 ms
        // past it. A node never starts a frame that late: `fhss_send`'s slot-straddle rule makes
        // its DATA + turnaround + ACK end ≥ GUARD before the slot does, so legitimate uplinks are
        // complete well inside the window and only a foreign frame can stretch it. The existing
        // ACK path (turnaround + ACK after a late frame) already had a comparable tail.)
        let listen_ms = if to_send { SEND_AT_MS as u64 } else { SLOT_CUT_MS };
        let listen_until = t_start + Duration::from_millis(listen_ms);
        let now = Lse::now();
        let received = if listen_until > now {
            self.recv(listen_until.saturating_duration_since(now)).await
        } else {
            None
        };
        // (The uplink is handed on before the wait below, not kept across it: RAM.)
        if let Some(rx) = received {
            return Some(MasterSlot {
                channel: ch,
                slot,
                received: Some(rx),
            });
        }
        if to_send {
            // A frame that was not an uplink (foreign, corrupt) ended the listening early: the
            // send still waits for its time in the slot, which the node's slices are cut around.
            wait_until(listen_until).await;
        }
        Some(MasterSlot {
            channel: ch,
            slot,
            received: None,
        })
    }

    /// **Node:** run one slot. Whenever a clock anchor is held (Synced, or riding
    /// through a transient), predict this slot's channel, open RX a guard before the
    /// boundary, and catch the beacon to re-align. A missed beacon **keeps the anchor
    /// and keeps predicting**: drift stays ≪ the RX window for many slots, so a fade
    /// of up to [`REACQUIRE_LIMIT`](tower_net::epoch::REACQUIRE_LIMIT) slots is
    /// ridden through and re-locks within one slot once RF returns (it is *not* a sync
    /// loss). Only after the anchor is too
    /// stale to trust (the gap exceeds that, e.g. the gateway restarted onto a new
    /// epoch) is the anchor dropped and the node falls back to parking on the fixed
    /// rendezvous channel (the gateway's permutation sweeps onto it once per cycle).
    /// After this returns Synced with `got_beacon`, the gateway is listening on
    /// `channel` for the rest of the slot, so the caller may
    /// [`fhss_send`](Self::fhss_send) now.
    pub async fn fhss_node_tick(&mut self) -> NodeSlot {
        let seed = self.fhss.seed;

        // A sleeping node ticks only when it has something to send (or its periodic resync), so
        // its clock may have drifted since the last beacon: widen the window by that drift, or
        // drop an anchor too stale to predict the right slot and rescan (`reacquire_slack_ms`).
        let slack = self.fhss.anchor.and_then(|_| {
            let since = Lse::now().saturating_duration_since(self.fhss.last_beacon);
            let max = (FHSS_SLOT_MS / 2).saturating_sub(GUARD.as_millis() + beacon_toa_ms());
            reacquire_slack_ms(since.as_millis(), max)
        });
        if slack.is_none() && self.fhss.anchor.is_some() {
            self.fhss_rescan();
        }

        if let (Some(anchor), Some(slack)) = (self.fhss.anchor, slack) {
            // Track by prediction (initial Synced *and* fast re-acquire after a fade or a sleep).
            let now = Lse::now();
            let slot = Self::fhss_cur_slot(anchor, now) + 1;
            let ch = Self::fhss_channel_for(seed, slot);
            let t_start = Self::fhss_slot_start(anchor, slot);
            let slack = Duration::from_millis(slack);

            let _ = config::set_freq_hz(&mut self.radio, fhss_freq_hz(ch)).await;
            self.fhss.cur_channel = ch;
            self.fhss.tuned = slot;
            // Open RX a guard *before* the boundary so it's armed before the gateway
            // transmits (covers rx() setup latency), earlier still by the drift slack.
            let open = t_start.checked_sub(GUARD + slack).unwrap_or(t_start);
            wait_until(open).await;

            // Re-anchor only to a beacon the gate accepts ([`EpochGate::offer_tracked`]): not
            // from an older gateway session (a replayed capture is ignored) and consistent with
            // our prediction, so a stale replay can't yank our clock; see the kernel docs for
            // the full argument. A genuinely restarted gateway carries a higher epoch but a slot
            // near 0, so it fails the prediction check here and is recovered via the rescan path
            // (below).
            if let Some((epoch, slot_abs, t_rx)) = self
                .fhss_rx_beacon(Duration::from_millis(BEACON_RX_MS) + slack + slack)
                .await
                && self.fhss.gate.offer_tracked(epoch, slot_abs, slot) == TrackVerdict::ReAnchor
            {
                self.fhss_lock(slot_abs, t_rx); // → Synced, re-anchored (gate reset the misses)
                return NodeSlot {
                    state: FhssState::Synced,
                    channel: ch,
                    slot,
                    got_beacon: true,
                };
            }

            // Missed this slot's beacon (or it failed the gate's checks above):
            // keep predicting on the (drift-tracked)
            // anchor. Stay Synced through a fade; only give up the anchor once it's
            // too stale to trust (the gate counts the misses), then re-scan from the
            // rendezvous channel.
            if self.fhss.gate.beacon_missed() == MissVerdict::Rescan {
                self.fhss_rescan();
                return NodeSlot {
                    state: FhssState::Scanning,
                    channel: ch,
                    slot,
                    got_beacon: false,
                };
            }
            return NodeSlot {
                state: FhssState::Synced,
                channel: ch,
                slot,
                got_beacon: false,
            };
        }

        // No anchor: initial acquisition or post-restart. Until a beacon is heard, park on the
        // rendezvous channel and listen a wide window for the gateway's once-per-cycle pass. That
        // beacon tells the schedule already, but one is not enough to believe it (the gate wants a
        // second, consistent one), so go and meet the gateway in the slots after it.
        let now = Lse::now();
        let follow = self
            .fhss
            .candidate
            .map(|c| (c, Self::fhss_cur_slot(c, now + FOLLOW_EARLY) + 1))
            .filter(|((heard, _), next)| next - heard <= FOLLOW_SLOTS);
        let (slot, ch, window) = match follow {
            Some((_, next)) => (
                next,
                Self::fhss_channel_for(seed, next),
                FOLLOW_EARLY.as_millis() + BEACON_RX_MS,
            ),
            None => (0, FHSS_RENDEZVOUS_CH, RENDEZVOUS_RX_MS),
        };
        let _ = config::set_freq_hz(&mut self.radio, fhss_freq_hz(ch)).await;
        self.fhss.cur_channel = ch;
        if let Some((c, next)) = follow {
            wait_until(Self::fhss_slot_start(c, next) - FOLLOW_EARLY).await;
        }
        let scanning = NodeSlot {
            state: FhssState::Scanning,
            channel: ch,
            slot,
            got_beacon: false,
        };
        let Some((epoch, slot_abs, t_rx)) = self.fhss_rx_beacon(Duration::from_millis(window)).await else {
            return scanning;
        };
        // The reject/hold/lock decision (the older-session replay reject and the two-beacon
        // consistency guard) is the gate's ([`EpochGate::offer_scanning`]; see the kernel docs
        // for the full argument). We measure the elapsed wall-time since the held candidate in
        // whole slots and keep its time here (the kernel is time-free).
        let boundary = Self::fhss_boundary(t_rx);
        let elapsed_slots = self
            .fhss
            .candidate
            .map(|(_, t0)| (boundary.saturating_duration_since(t0).as_millis() / FHSS_SLOT_MS) as u32);
        match self.fhss.gate.offer_scanning(epoch, slot_abs, elapsed_slots) {
            ScanVerdict::Reject => scanning,
            ScanVerdict::Lock => {
                // The candidate is the first anchor: this beacon's time, too, may be late, and is
                // held against what the candidate predicts.
                self.fhss.anchor = self.fhss.candidate.take();
                self.fhss_lock(slot_abs, t_rx);
                // The radio is on this slot's channel (the beacon came in on it).
                self.fhss.tuned = slot_abs;
                NodeSlot {
                    state: FhssState::Synced,
                    channel: ch,
                    slot: slot_abs,
                    got_beacon: true,
                }
            }
            ScanVerdict::Hold { replaced } => {
                // Re-stamp the candidate-arrival clock ONLY if this beacon became the held
                // candidate. A beacon behind the held one (`replaced == false`, e.g. a periodic
                // replay) must not reset the reference, or the elapsed-time consistency check
                // never converges and acquisition is denied. (Nor is it followed: a replayed
                // capture takes the node off the rendezvous channel once at most.)
                if replaced {
                    self.fhss.candidate = Some((slot_abs, boundary));
                }
                NodeSlot {
                    slot: slot_abs,
                    ..scanning
                }
            }
        }
    }

    /// **Node:** forget the schedule: the next tick scans for it. For a caller that knows better than
    /// to wait until [`REACQUIRE_LIMIT`](tower_net::epoch::REACQUIRE_LIMIT) beacons were missed.
    pub fn fhss_rescan(&mut self) {
        self.fhss.anchor = None;
        self.fhss.state = FhssState::Scanning;
    }

    /// **Node:** send one frame on the *current* slot's channel (call right after a
    /// Synced [`fhss_node_tick`](Self::fhss_node_tick): the gateway is listening on
    /// that channel). Refuses (`DutyLimited`) if the slot has too little time left for
    /// the exchange (slot-straddle rule), or `NotSynced` if not locked. Per-channel
    /// occupancy is bounded structurally (the hop schedule), so no airtime governor
    /// gates the TX; consumed airtime is recorded for the compliance histogram. One
    /// TX counter is consumed.
    pub fn fhss_send(&mut self, dest: u32, data: &[u8], confirmed: bool) -> impl Future<Output = SendResult> {
        self.fhss_send_frame(dest, data, if confirmed { frame::flags::CONFIRMED } else { 0 })
    }

    /// [`fhss_send`](Self::fhss_send) with the header's `flags` ([`frame::flags`]).
    pub(crate) async fn fhss_send_frame(&mut self, dest: u32, data: &[u8], flags: u8) -> SendResult {
        let confirmed = flags & frame::flags::CONFIRMED != 0;
        // As in `send`: an earlier send's ACK must not answer for this one. (A stale pending
        // flag held a node in receive for a downlink nobody announced.)
        self.last_ack = None;
        if self.txc.locked() {
            return SendResult::Error(RadioError::NonceLocked); // fail closed (nonce safety)
        }
        if self.access != Access::Fhss {
            return SendResult::WrongMode;
        }
        if self.fhss.state != FhssState::Synced {
            return SendResult::NotSynced;
        }
        if data.len() > MAX_PAYLOAD {
            return SendResult::Error(RadioError::TooLong);
        }
        if !self.may_send_to(dest) {
            return SendResult::Error(RadioError::NotRegistered); // registered peers only
        }
        let anchor = match self.fhss.anchor {
            Some(a) => a,
            None => return SendResult::NotSynced,
        };

        // Slot-straddle rule: only transmit if data (+ACK turnaround +ACK) + GUARD
        // finishes before this slot's active window ends. Checked BEFORE the counter is
        // allocated (the sealed length is fixed: header + payload + tag), so a "no room, retry
        // next slot" refusal burns no counter.
        let n = HDR_LEN + data.len() + TAG_LEN;
        let now = Lse::now();
        let cur = Self::fhss_cur_slot(anchor, now);
        let ch = Self::fhss_channel_for(self.fhss.seed, cur);
        let slot_end = Self::fhss_slot_start(anchor, cur + 1);
        let room = slot_end.saturating_duration_since(now);
        let data_toa = duty::frame_toa_ms(n) as u64;
        let need = if confirmed {
            data_toa + 20 + beacon_toa_ms()
        } else {
            data_toa
        } + GUARD.as_millis()
            + MASTER_LOOP_BUDGET.as_millis();
        if room.as_millis() < need {
            return SendResult::DutyLimited; // no room this slot; caller retries next slot
        }

        // Consumed now, before the retune/TX/ACK awaits (see `Net::alloc_counter`): this used
        // to advance only after the ACK wait, so a cancelled fhss_send left the counter for the
        // next transfer to seal a different payload under the same nonce.
        let Some(counter) = self.alloc_counter() else {
            return SendResult::Error(RadioError::NonceLocked); // fail closed (nonce safety)
        };
        let key = self.key_for(dest);
        let hdr = Header {
            frame_type: FrameType::Data,
            flags,
            src: self.addr,
            dest,
            counter,
            bulk_index: None,
        };
        let mut buf = [0u8; MAX_FRAME];
        let n = match frame::seal_frame(&mut self.ccm, &key, &hdr, data, &mut buf) {
            Ok(n) => n,
            Err(_) => return SendResult::Error(RadioError::TooLong),
        };

        let _ = config::set_freq_hz(&mut self.radio, fhss_freq_hz(ch)).await;
        self.fhss.cur_channel = ch;
        self.fhss.tuned = cur;
        self.fhss.airtime_ms[ch as usize] =
            self.fhss.airtime_ms[ch as usize].saturating_add(duty::frame_toa_ms(n) as u16);
        match self.radio.tx(&buf[..n], false, TX_TIMEOUT).await {
            // Unconfirmed → delivered once sent; confirmed → wait for the ACK (to the slot's cut
            // at the latest, `fhss_ack_window`).
            Ok(()) if !confirmed || self.await_ack(dest, counter).await => SendResult::Delivered,
            Ok(()) => {
                self.unanswered(dest);
                SendResult::NotDelivered
            }
            Err(e) => SendResult::Error(e),
        }
    }

    /// How long a hopping sender waits for its ACK: [`ACK_WINDOW`], or to the slot's cut if that
    /// comes first, but never less than [`ACK_MIN_WAIT`]. An ACK that does not come must not
    /// hold the sender past the slot: a master that waited the whole window for a node that was
    /// not there (a listening node's downlink goes out unasked) ran into the next slot and
    /// skipped its beacon. An ACK that does come is heard: a frame sent early in the slot (an
    /// uplink after the beacon, a listening node's downlink at its send time) leaves more than
    /// the minimum before the cut, and one that [`fhss_send`](Self::fhss_send)'s slot-straddle
    /// rule let out late (the rule counts the receiver's turnaround and the ACK, not the time a
    /// node takes to persist its replay lane first) is waited for that minimum, past the cut if
    /// it must be. Read by `await_ack` itself, not passed to it: an argument would be kept in
    /// its future, which is part of every node app's largest await chain (docs/firmware/taf.md,
    /// "RAM").
    pub(super) fn fhss_ack_window(&self) -> Duration {
        self.fhss_left_to(SLOT_CUT_MS as u32)
            .max(ACK_MIN_WAIT)
            .min(ACK_WINDOW)
    }

    /// **Node, listening class:** one receive slice on the schedule's current channel. Called in
    /// a loop between the node's own sends (which keep following the schedule themselves,
    /// [`fhss_node_tick`](Self::fhss_node_tick) then [`fhss_send`](Self::fhss_send)), it keeps
    /// the node on its gateway's hop schedule all the time: when the slot is over it hops
    /// (`fhss_node_tick`: the next slot's channel, re-aligned on its beacon, a missed beacon
    /// ridden through by prediction) and listens on. So the node hears a frame the gateway sends
    /// it in any slot, without a fixed channel (FCC §15.247: it receives, and answers, only where
    /// the schedule is).
    ///
    /// The slice's length is the `tower_net::slot` plan's (at most about 80 ms, its ends placed
    /// away from the time the gateway sends at); with `hold` it runs to the slot's cut (the
    /// gateway's ACK announced a downlink for this slot). The node listens to the cut, after
    /// which the master sends it nothing, and hops then: what is left of the slot is the margin
    /// for the caller's loop to come back in. `None`: nothing for this node in the slice, or no
    /// schedule: the node scans for it (one rendezvous window per call) and the caller reads
    /// [`fhss_state`](Self::fhss_state).
    pub async fn fhss_node_listen(&mut self, hold: bool) -> Option<Received> {
        let slice = match self.fhss_listen_slice(hold) {
            Some(ms) => ms,
            None => {
                if self.fhss_node_tick().await.state != FhssState::Synced {
                    return None;
                }
                self.fhss_listen_slice(false)?
            }
        };
        self.recv(Duration::from_millis(slice.into())).await
    }

    /// The next receive slice of [`fhss_node_listen`](Self::fhss_node_listen) in the current
    /// slot (ms). `None`: hop first. The slot's listening is over, the node holds no clock
    /// anchor, or the radio is not tuned for the current slot: the caller came back after the
    /// slot's end (the receiver is still on the last slot's channel), or a pairing took the radio
    /// off the schedule.
    fn fhss_listen_slice(&self, hold: bool) -> Option<u32> {
        let (slot, into) = self.fhss_now()?;
        if slot != self.fhss.tuned {
            return None;
        }
        listen_slice_ms(into, SLOT_CUT_MS as u32, hold)
    }

    /// **Node:** back off before retrying an unacknowledged [`fhss_send`](Self::fhss_send): let a
    /// random 0..=3 slots pass (ticking, so the clock stays aligned). Nodes synced to one schedule
    /// all send right after the slot's beacon, so two with something to say in the same slot
    /// collide, and would collide again on every retry, as after a gateway restart when every node
    /// locks onto the same rendezvous pass. (In duty mode: [`set_retry_spread`](Self::set_retry_spread).)
    pub async fn fhss_retry_backoff(&mut self) {
        for _ in 0..(self.rand_u32() % 4) {
            let _ = self.fhss_node_tick().await;
        }
    }

    /// Lock/re-align the node clock from a beacon for `slot_abs` received at `t_rx`:
    /// the beacon was sent at that slot's boundary, so the boundary instant on the
    /// node's clock is `t_rx − beacon_toa`. Anchor at `(slot_abs, boundary)`: small
    /// subtraction only, never `slot·SLOT` (which would underflow). (The miss counter
    /// was already reset by the gate decision that admitted this beacon.)
    fn fhss_lock(&mut self, slot_abs: u32, t_rx: Lse) {
        let mut boundary = Self::fhss_boundary(t_rx);
        // `t_rx` is when this task ran after the radio's interrupt, late by whatever
        // held the processor meanwhile (an EEPROM write: tens of ms). A boundary that much later
        // than the clock predicted is not believed (`tracked_boundary_ms`): anchored on it, every
        // later beacon window would open after its beacon began, and the node would hear none.
        if let Some(anchor) = self.fhss.anchor
            && slot_abs >= anchor.0
        {
            let predicted = Self::fhss_slot_start(anchor, slot_abs);
            let since = t_rx.saturating_duration_since(anchor.1);
            boundary = Lse(tracked_boundary_ms(predicted.0, boundary.0, since.as_millis()));
        }
        self.fhss.anchor = Some((slot_abs, boundary));
        self.fhss.state = FhssState::Synced;
        self.fhss.last_beacon = t_rx;
    }

    /// The boundary of the slot whose beacon was received at `t_rx`.
    fn fhss_boundary(t_rx: Lse) -> Lse {
        t_rx - Duration::from_millis(beacon_toa_ms())
    }

    /// Build the beacon for `slot_abs` (already tuned to `ch`), sealed under the network
    /// (default) key so every node can sync, and transmit it at the slot's boundary `t_start`;
    /// dwell-metered. It is ready before that: every so many frames the counter's watermark goes
    /// to the EEPROM, which would make the beacon late.
    async fn fhss_tx_beacon(&mut self, slot_abs: u32, ch: u8, t_start: Lse) {
        if self.txc.locked() {
            wait_until(t_start).await;
            return; // fail closed: can't safely allocate a beacon counter (nonce safety)
        }
        let cycle = slot_abs / FHSS_N as u32;
        let i = (slot_abs % FHSS_N as u32) as u8;
        let mut pl = [0u8; BEACON_PL_LEN];
        pl[..4].copy_from_slice(&self.fhss.gate.epoch().to_le_bytes());
        pl[4..8].copy_from_slice(&cycle.to_le_bytes());
        pl[8] = i;
        let Some(counter) = self.alloc_counter() else {
            return; // fail closed (nonce safety)
        };
        let hdr = Header {
            frame_type: FrameType::Beacon,
            flags: 0,
            src: self.addr,
            dest: BROADCAST,
            counter,
            bulk_index: None,
        };
        let mut buf = [0u8; MAX_FRAME];
        let key = self.fhss.key;
        if let Ok(n) = frame::seal_frame(&mut self.ccm, &key, &hdr, &pl, &mut buf) {
            self.fhss.airtime_ms[ch as usize] =
                self.fhss.airtime_ms[ch as usize].saturating_add(duty::frame_toa_ms(n) as u16);
            wait_until(t_start).await;
            let _ = self.radio.tx(&buf[..n], false, TX_TIMEOUT).await;
        }
    }

    /// Receive + authenticate a beacon under the network key (broadcast dest OK). CCM auth proves
    /// the beacon is genuine but NOT fresh (a captured beacon replayed later still authenticates),
    /// so the caller enforces freshness via the monotonic `epoch` (reject-backwards) and the
    /// two-beacon acquisition consistency check. Listens until a valid beacon arrives or the
    /// window elapses, ignoring any non-beacon frame in between (so a stray frame in the
    /// widened/early window doesn't count as a miss). Returns `(epoch, slot_abs, t_rx)`.
    async fn fhss_rx_beacon(&mut self, timeout: Duration) -> Option<(u32, u32, Lse)> {
        let deadline = Instant::now().checked_add(timeout)?;
        let key = self.fhss.key;
        let mut buf = [0u8; MAX_FRAME];
        loop {
            let remaining = deadline.checked_duration_since(Instant::now())?;
            let (len, _) = match self.radio.rx(&mut buf, remaining).await {
                Ok(frame) => frame,
                // A damaged frame, a foreign one as well as the beacon: the window goes on.
                Err(RadioError::CrcError | RadioError::FifoError) => continue,
                Err(_) => return None,
            };
            let t_rx = Lse::now();
            // Only a frame that parses, is a Beacon, and CCM-opens counts; otherwise
            // keep listening for the rest of the window.
            if let Ok((peek, _)) = frame::Header::parse(&buf[..len])
                && peek.frame_type == FrameType::Beacon
                && let Ok((_, range)) = frame::open_frame(&mut self.ccm, &key, &mut buf[..len])
                && range.len() >= BEACON_PL_LEN
            {
                let pl = &buf[range];
                let epoch = u32::from_le_bytes([pl[0], pl[1], pl[2], pl[3]]);
                let cycle = u32::from_le_bytes([pl[4], pl[5], pl[6], pl[7]]);
                let slot_abs = cycle * FHSS_N as u32 + pl[8] as u32;
                return Some((epoch, slot_abs, t_rx));
            }
        }
    }
}
