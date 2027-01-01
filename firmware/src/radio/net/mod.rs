//! Network layer: confirmed delivery, ACK, retransmit and replay protection
//! over the secured frame codec (docs/firmware/radio.md).
//!
//! `Net` owns the radio + CCM and serializes one transfer at a time (docs/firmware/radio.md). A
//! *node* `send(confirmed)` transmits a DATA frame then opens a 200 ms ACK
//! window, retransmitting the byte-identical frame on timeout (random
//! backoff, 1-10 reps). A *receiver* `recv()` authenticates the frame, applies
//! the counter/replay rule, and auto-ACKs a confirmed frame, caching the ACK so
//! a retransmit re-sends the identical bytes without re-delivering.
//!
//! Keys are per-peer: [`Net::add_peer`] binds a peer address to its own AES key and
//! replay lane (star ≤16 / P2P ≤8, docs/firmware/radio.md); any unregistered peer falls back to the
//! [`NetConfig::key`] default lane (the single-link case), unless the device runs
//! **registered peers only** ([`Net::set_default_lane`]`(false)`, what a gateway must do), in
//! which case an unregistered sender is dropped before any CCM work or ACK. The TX counter and
//! each lane's last-seen are EEPROM-persisted (reserve-ahead watermark / lazy-persist,
//! docs/firmware/radio.md); every TX path takes its counter from the one allocator,
//! `Net::alloc_counter`, *before* it awaits anything.
//!
//! This module holds the core (peer table + confirmed unicast). The two larger
//! sub-protocols live alongside it as `impl Net` blocks: [`bulk`] (pull-based bulk
//! transfer, docs/firmware/radio.md) and [`pairing`] (OTA pairing by X25519 key agreement, and the keyed
//! join, docs/firmware/radio.md).

mod afa;
mod bulk;
mod fhss;
mod pairing;

pub use afa::{AfaConfig, AfaRole};
pub use bulk::{BULK_CHUNK, BulkSink, BulkSource};
pub use fhss::{FhssConfig, FhssRole, FhssState, MasterSlot, NodeSlot, hop_channel};

/// A gateway's network key, derived from its address. **Public, never a secret:** the address
/// rides in clear in every frame and the derivation is a fixed constant, so anyone can compute
/// it. The product gateway passes it as its `NetConfig::key` and runs registered peers only, so it
/// never opens a data frame. Its one use is US 915 hopping: FHSS beacons are sealed under it (the
/// gateway's default key, and a node's [`FhssConfig::network_key`]), so a node that knows its
/// gateway's address can follow the schedule, and the hop seed derives from it. Beacons therefore
/// prove nothing cryptographically: forged ones can lead a node onto a wrong schedule until its
/// misses send it back to rescan. What a node believes, and that nothing of it stays, is
/// `tower_net::epoch`'s to decide.
#[must_use]
pub fn gateway_network_key(addr: u32) -> [u8; 16] {
    let mut k = [0u8; 16];
    for (i, chunk) in k.chunks_mut(4).enumerate() {
        chunk.copy_from_slice(&(addr ^ (0x9E37_79B9u32.rotate_left(i as u32 * 8))).to_le_bytes());
    }
    k
}
pub use pairing::{
    HOST_HANDSHAKE_TIME, JOIN_FRAME_KEY, JoinError, PAIRING_WINDOW, PEER_KEX_TIME, PairedPeer, PairingHost,
    WindowHeard, key_agreement, trng_ephemeral,
};
/// The joiner's commit round after [`Net::join`] (docs/firmware/radio.md "OTA pairing"): the key stays
/// provisional until a confirmed uplink under it is acknowledged.
pub use tower_net::pairing::{COMMIT_SETTLE_MS, CommitStep, commit_step};

use core::ops::Range;

use embassy_time::{Duration, Instant, Timer};
// The security-critical *decision* kernels (replay rule, TX-counter watermark/fail-closed,
// ACK resolution) live in the host-testable `tower_net` leaf crate; this module keeps the
// radio/EEPROM flow and delegates each decision there. Zero behavioural change on target.
pub use tower_net::ack::AckMeta;
use tower_net::ack::{ACK_LEN, AckVerdict, AckWait, ack_flags, ack_meta};
/// Reserved-address rules shared by pairing, the gateway's `NodeAdd`, a node's `Provision` and
/// [`Net::add_peer`] (docs/firmware/radio.md "Reserved IDs").
pub use tower_net::addr::{ADDR_BROADCAST, ADDR_UNASSIGNED, is_reserved_addr, peer_addr_valid};
use tower_net::renewal::{NodeKeys, Opened};
/// Confirmed-send repetition ceiling (`reps` is clamped to `1..=MAX_REPS`); also bounds the
/// receiver's re-ACKs per counter (`tower_net::replay::MAX_REACKS`).
pub use tower_net::replay::MAX_REPS;
use tower_net::replay::{LaneRecord, ReplayLane, ReplayVerdict, assign_lane};
use tower_net::txctr::TxCounter;

use super::ccm::{Ccm, TAG_LEN};
use super::config::{self, Band, RfConfig, SignalQuality};
use super::device::{RadioError, Spirit1};
use super::duty::{self, DutyGovernor};
use super::frame::{self, FrameType, Header, MAX_FRAME, MAX_PAYLOAD, flags};
use crate::storage::{NS_NET, Nv, Scoped};

/// How far apart retries are spread ([`Net::set_retry_spread`]).
pub use tower_radio::RetrySpread;

/// ACK window the sender waits for an acknowledgement (docs/firmware/radio.md). The measured ACK
/// round-trip is ~35 ms (turnaround + ACK ToA + RX set-up), so 200 ms is ample.
const ACK_WINDOW: Duration = Duration::from_millis(200);
/// Turnaround the receiver waits before sending the ACK, so the sender has
/// finished switching TX→RX and is listening (the ACK window is 200 ms, so
/// there's ample room). Without this the ACK preamble races the sender's RX
/// set-up (to_ready + flush + mask + strobe, several SPI ops) and is missed.
/// Shared by bulk + pairing for the same TX→RX turnaround reason.
pub(crate) const ACK_TURNAROUND: Duration = Duration::from_millis(20);
/// Per-TX timeout (CSMA + ToA budget); generous for a ≤96 B frame at 19.2 kbps.
pub(crate) const TX_TIMEOUT: Duration = Duration::from_millis(120);
/// Airtime of an ACK, as `send_ack` builds it.
const ACK_TOA_MS: u32 = duty::frame_toa_ms(frame::HDR_LEN + ACK_LEN + TAG_LEN);
/// Default confirmed-delivery repetitions.
pub const DEFAULT_REPS: u8 = 3;
/// Minimum spacing (s) between two rate-limited net-layer warnings of one class (replay drops,
/// keyed-join refusals): a replay or request storm must not flood the console.
const NET_LOG_INTERVAL_S: u32 = 10;

/// Rate limit for one class of net-layer warning: at most one line per [`NET_LOG_INTERVAL_S`],
/// counting the events in between so the line that does go out says how many it stands for.
#[derive(Clone, Copy)]
struct LogLimit {
    /// Uptime (s) of the last line; `u32::MAX` = never.
    last_s: u32,
    /// Events since the last line.
    count: u16,
}

impl LogLimit {
    const fn new() -> Self {
        Self {
            last_s: u32::MAX,
            count: 0,
        }
    }

    /// Count one event. `Some(n)` = log it now, `n` = events since the previous line (this one
    /// included); `None` = suppressed.
    fn hit(&mut self) -> Option<u16> {
        self.count = self.count.saturating_add(1);
        let now = Instant::now().as_secs() as u32;
        if self.last_s != u32::MAX && now.wrapping_sub(self.last_s) < NET_LOG_INTERVAL_S {
            return None;
        }
        let n = self.count;
        self.last_s = now;
        self.count = 0;
        Some(n)
    }
}

// The TX-counter reserve block (`RESERVE` = 1024) and the receiver lazy-persist period
// (`P` = 32) live with their kernels in `tower_net` (`txctr::RESERVE`, `replay::P`).
/// EEPROM local keys (within `NS_NET`) for the persisted counter state.
const KEY_WATERMARK: u8 = 0x00;
const KEY_LASTSEEN: u8 = 0x01;
/// FHSS gateway epoch (boot-id): a master bumps + persists it each session, so that a node never
/// takes the beacons of two sessions for one schedule (`tower_net::epoch`). `0x02` is free (peer lanes start at `KEY_LASTSEEN_BASE`).
const KEY_FHSS_EPOCH: u8 = 0x02;

/// Peer-table capacity. A gateway in a star holds up to 16 nodes; a P2P device
/// holds up to 8 peers (docs/firmware/radio.md). One table size covers both: the topology
/// is a usage policy, not a different type. Sized at 16 (was 64, then 32): the
/// table (`[Option<Peer>; MAX_PEERS]`, ~52 B/slot) lives in every Net app's
/// statically-allocated future, and with flip-link each slot is stack headroom the
/// 20 KB part loses; the gateway product's boot peak is what forced the last
/// halving (2026-07-11: 32 slots left it ~0.7 KB under the ~9 KB measured Net-app
/// stack peak → HardFault loop before the first Hello). 16 also halves the
/// replay-lane KV-key census (tower_kv::MAX_KEYS = 64 is a global budget).
pub const MAX_PEERS: usize = 16;
/// Local base (within `NS_NET`) for per-peer last-seen lanes (slot `i` → `KEY_LASTSEEN_BASE + i`,
/// `i < MAX_PEERS = 16`, so lanes occupy locals `0x10..=0x1F`). Record layout: see
/// [`lane_record`].
const KEY_LASTSEEN_BASE: u8 = 0x10;

/// A peer's key on trial ([`Net::try_peer_key`]): the key and the replay lane it had before, `None`
/// if it was not registered.
#[must_use = "end the trial if the peer does not take the key"]
pub struct KeyTrial {
    peer_addr: u32,
    before: Option<(NodeKeys, ReplayLane)>,
}

/// A registered peer: its address, per-peer AES key, and replay state (docs/firmware/radio.md).
#[derive(Clone, Copy)]
struct Peer {
    addr: u32,
    /// The peer's key and, on a gateway while that key is being renewed, the new one next to it.
    keys: NodeKeys,
    /// The peer's replay lane (last-seen + lazy-persist cadence, `tower_net::replay`).
    lane: ReplayLane,
    /// KV local (`NS_NET`) where this peer's replay lane is persisted. Bound by *peer addr*
    /// (`assign_lane`), NOT the table slot, so the lane survives a slot shift when an
    /// earlier peer is removed and the table compacts (see [`add_peer`](Net::add_peer)).
    lane_local: u8,
    /// A downlink is queued for this peer (app-maintained via [`Net::set_pending`]);
    /// advertised in the flags byte of every ACK we send it. Must be set *before* the
    /// uplink that should learn it arrives: the ACK goes out inside [`Net::recv`],
    /// before the app sees the frame.
    pending: bool,
    /// It proved its new key, and the app does not know yet ([`Net::take_renewed`]). Per peer: two can
    /// prove theirs between two asks, one by a frame and one by an ACK.
    renewed: bool,
}

/// Outcome of a [`Net::send`]. Inspect it: a `NotDelivered`/`Busy`/`DutyLimited`
/// result is a delivery failure the caller must handle, not silently drop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[must_use]
pub enum SendResult {
    /// Confirmed and ACKed (or unconfirmed and transmitted).
    Delivered,
    /// Confirmed but no ACK after all repetitions.
    NotDelivered,
    /// CSMA reported the channel busy.
    Busy,
    /// The duty governor refused the TX (would exceed the airtime budget), or in
    /// LBT+AFA mode every channel was busy/in-off-time (couldn't transmit politely).
    DutyLimited,
    /// A mode-specific send was called in the wrong [`Access`] mode (e.g. `afa_send`
    /// outside AFA mode), or a plain `send` was attempted while a hopping/agility
    /// mode owns the channel schedule.
    WrongMode,
    /// FHSS `fhss_send` was called while the node has not locked to the gateway's
    /// hop schedule (not Synced).
    NotSynced,
    /// A local error (bad length, radio fault).
    Error(RadioError),
}

impl core::fmt::Display for SendResult {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            SendResult::Delivered => f.write_str("delivered"),
            SendResult::NotDelivered => f.write_str("not delivered (no ACK)"),
            SendResult::Busy => f.write_str("channel busy"),
            SendResult::DutyLimited => f.write_str("duty-cycle limited"),
            SendResult::WrongMode => f.write_str("wrong access mode"),
            SendResult::NotSynced => f.write_str("not synced to hop schedule"),
            SendResult::Error(e) => write!(f, "{e}"),
        }
    }
}

/// Spectrum-access mode (mutually exclusive, runtime-switchable like `set_band`).
/// The default [`Duty`](Access::Duty) path is unchanged; AFA/FHSS add polite,
/// region-specific access on top (EU LBT+AFA / US FHSS).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Plain channel access governed by the band duty cycle (EU 1 %). Default.
    Duty,
    /// EU 868 Listen-Before-Talk + Adaptive Frequency Agility (EN 300 220).
    Afa,
    /// US 915 frequency hopping (FCC §15.247). Plain `send` is refused in this mode
    /// (a static-channel TX while hopping would violate the hopping requirement);
    /// use [`Net::fhss_send`].
    Fhss,
}

/// A received, authenticated application message.
pub struct Received {
    pub src: u32,
    pub counter: u32,
    pub rssi: i16,
    /// Link/packet quality indicator (the SPIRIT1's PQI) for this reception.
    pub lqi: u8,
    /// Whether the sender requested confirmation (an ACK was sent back).
    pub confirmed: bool,
    /// The payload is a message of a key renewal (`tower_net::renewal`), not the application's.
    pub renewal: bool,
    len: usize,
    buf: [u8; MAX_PAYLOAD],
}

impl Received {
    /// The decrypted payload bytes.
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

/// Network configuration for this device.
pub struct NetConfig {
    /// This device's 32-bit address (rides in the clear header).
    pub addr: u32,
    /// Default AES-128 key, used for any peer not explicitly registered via
    /// [`Net::add_peer`]. In a single-link setup this is the link key; in a star
    /// it is the gateway's own/fallback key (each node is registered with its
    /// per-node key).
    pub key: [u8; 16],
    pub band: Band,
    pub channel: u8,
    /// The store holds **persisted keys** from an earlier boot (a provisioning record, a
    /// non-empty node registry; the products ask [`radio_keys_stored`](crate::storage::radio_keys_stored),
    /// which finds the keys of either firmware). Then a store without a TX watermark is not a fresh device but
    /// a damaged one: the boot fails closed (TX locked) instead of starting the counter at 1
    /// under the old keys. Those records are written once and early in the EEPROM log, while
    /// the watermark and the lanes are rewritten often and sit late in it, so one corrupt
    /// record can orphan every network record at once and leave only the keys standing.
    /// `false` for compiled-in keys (the examples), where a first boot and a lost store look
    /// the same.
    pub keys_stored: bool,
}

/// The network layer over one SPIRIT1 radio.
pub struct Net<const P: usize = MAX_PEERS> {
    radio: Spirit1,
    ccm: Ccm,
    addr: u32,
    /// Default key for unregistered peers (see [`NetConfig::key`]).
    default_key: [u8; 16],
    /// Whether unregistered senders are served on the default lane (`true`, the single-link
    /// default) or dropped before CCM ("registered peers only",
    /// [`set_default_lane`](Self::set_default_lane)).
    default_lane_enabled: bool,
    /// Per-peer (addr, key, last-seen) table; a registered peer overrides the
    /// default key and gets its own replay lane (docs/firmware/radio.md).
    peers: [Option<Peer>; P],
    /// Replay lane for senders not in the peer table (the single-link lane).
    default_lane: ReplayLane,
    /// Lazy-persist period of every replay lane ([`set_lane_persist_period`](Self::set_lane_persist_period)).
    lane_persist: u8,
    /// The TX-counter kernel: monotonic counter + reserve-ahead watermark + the fail-closed
    /// lock (`tower_net::txctr`: the CCM nonce anti-reuse invariant lives there; this
    /// module owns its EEPROM persistence). See [`alloc_counter`](Self::alloc_counter)
    /// and `RadioError::NonceLocked`.
    txc: TxCounter,
    /// EEPROM-backed counter persistence (shared handle).
    kv: Nv,
    /// EU duty-cycle governor (airtime budget for all TX).
    duty: DutyGovernor,
    /// xorshift32 state of the retransmit backoff (`tower_radio::backoff_seed`).
    rng: u32,
    /// How far apart the retries are spread ([`set_retry_spread`](Self::set_retry_spread)).
    retry_spread: RetrySpread,
    /// Active spectrum-access mode (Duty default; AFA/FHSS switch at runtime).
    access: Access,
    /// EU LBT+AFA state (inert unless `access == Afa`).
    afa: afa::Afa,
    /// US FHSS state (inert unless `access == Fhss`).
    fhss: fhss::Fhss,
    /// Metadata of the ACK that resolved the most recent confirmed [`send`](Self::send)
    /// (receiver-side RSSI + the pending-downlink flag). Cleared at the start of each
    /// send; `None` after an unconfirmed or failed one.
    last_ack: Option<AckMeta>,
    /// Replay-drop warning rate limit.
    replay_log: LogLimit,
    /// The peer whose keyed join (E4) [`recv`](Self::recv) answered last, until taken.
    keyed_join: Option<u32>,
    /// The keyed-join responder [`recv`](Self::recv) calls for a keyed JOIN_REQ: `None` until
    /// [`set_keyed_join`](Self::set_keyed_join) installs it. A function pointer, not code inlined
    /// into `recv`, so an image that never calls `set_keyed_join` (every node) does not link it.
    keyed_responder: Option<pairing::KeyedResponder<P>>,
    /// The operator's switch for an installed responder ([`set_keyed_join`](Self::set_keyed_join)).
    keyed_join_enabled: bool,
    /// Keyed-join refusal warning rate limit.
    keyed_log: LogLimit,
    /// OTA join refusal warning rate limit (a refused joiner retries for its whole window).
    pair_log: LogLimit,
}

impl Net {
    /// Bring the network layer up with the full peer table ([`MAX_PEERS`], what a gateway or a P2P
    /// node needs); see [`with_peers`](Net::with_peers) for a node that talks to one gateway.
    pub async fn new(radio: Spirit1, kv: Nv, cfg: NetConfig) -> Result<Self, RadioError> {
        Self::with_peers(radio, kv, cfg).await
    }
}

impl<const P: usize> Net<P> {
    /// Bring the radio up, apply the RF config, and initialise counters from
    /// EEPROM (`kv`): resume the TX counter at the persisted reserve watermark and
    /// reserve the next block, and restore the default-lane last-seen (per-peer
    /// lanes are restored when their peer is registered via [`add_peer`](Self::add_peer)).
    pub async fn with_peers(mut radio: Spirit1, kv: Nv, cfg: NetConfig) -> Result<Self, RadioError> {
        radio.exit_shutdown().await?;
        radio.read_device_id()?;
        config::apply(
            &mut radio,
            &RfConfig {
                band: cfg.band,
                channel: cfg.channel,
            },
        )
        .await?;

        // Reserve-ahead TX counter: resume *at* the persisted watermark (1 on the very first
        // boot, since 0 = "never sent"), then reserve the next block. The resume/fail-closed
        // decision (incl. the lost-watermark corruption case) is `tower_net::txctr`;
        // see `TxCounter::resume` for the full rationale.
        let nkv = kv.scope(NS_NET); // our namespaced view; the raw `kv` is kept for `Net::kv()`
        let stored_watermark = read_u32(nkv, KEY_WATERMARK);
        let last_seen = read_u32(nkv, KEY_LASTSEEN).unwrap_or(0);
        // Evidence of prior network use = ANY other NS_NET record: each is written only by a Net
        // that already booted (and so persisted a watermark first). The products run on peer
        // lanes alone (the gateway disables the default lane), so counting only the default-lane
        // last-seen (the original rule) left "watermark lost → fail closed" dead exactly where
        // it matters: a lost watermark there resumed at counter 1 under the same keys (nonce
        // reuse). `has_record` takes any length, so a malformed record still counts.
        // The app's stored keys count too (`NetConfig::keys_stored`): they can outlive every
        // network record, and resuming at 1 under them would reuse their nonces.
        let prior_use = cfg.keys_stored
            || has_record(nkv, KEY_LASTSEEN)
            || has_record(nkv, KEY_FHSS_EPOCH)
            || (0..MAX_PEERS as u8).any(|l| has_record(nkv, KEY_LASTSEEN_BASE + l));
        let (mut txc, boot_watermark) = TxCounter::resume(stored_watermark, prior_use);
        if let Some(watermark) = boot_watermark {
            // Persist the reserve watermark AND verify it read back. TX is only nonce-safe while a
            // watermark strictly greater than any counter we will ever send is durably stored. If
            // the write fails or does not read back (EEPROM full/faulted), start TX **locked**:
            // the device can still receive, but sending would risk resuming at a stale watermark
            // after a reboot and reusing a CCM nonce. (Fail closed; see `TxCounter`.)
            let persisted = nkv.set_bytes(KEY_WATERMARK, &watermark.to_le_bytes()).is_ok();
            if !(persisted && read_u32(nkv, KEY_WATERMARK) == Some(watermark)) {
                txc.lock();
            }
        }

        // Duty policy follows the band: EU 1 %, US 915 unrestricted (docs/firmware/radio.md).
        let duty = match cfg.band {
            Band::Eu868 => DutyGovernor::eu(),
            Band::Us915 => DutyGovernor::us915(),
        };

        Ok(Self {
            radio,
            ccm: Ccm::new(),
            addr: cfg.addr,
            default_key: cfg.key,
            default_lane_enabled: true,
            peers: [None; P],
            default_lane: ReplayLane::new(last_seen),
            lane_persist: tower_net::replay::P as u8,
            txc,
            kv,
            duty,
            rng: tower_radio::backoff_seed(cfg.addr, stored_watermark.unwrap_or(0)),
            retry_spread: RetrySpread::Wide,
            access: Access::Duty,
            afa: afa::Afa::disabled(),
            fhss: fhss::Fhss::disabled(),
            last_ack: None,
            replay_log: LogLimit::new(),
            keyed_join: None,
            keyed_responder: None,
            keyed_join_enabled: false,
            keyed_log: LogLimit::new(),
            pair_log: LogLimit::new(),
        })
    }

    /// Serve unregistered senders on the default lane (`true`, the default: the single-link
    /// case every `net_*` example relies on) or accept **registered peers only** (`false`).
    ///
    /// With the default lane off, [`recv`](Self::recv) drops a frame from any `src` not in the
    /// peer table on its clear header: before any CCM work, before any ACK, and without
    /// touching the default lane's EEPROM record. A **gateway must run this way.** Its
    /// [`NetConfig::key`] is not a secret (the product derives it from its own address, which
    /// rides in clear in every frame), so with the default lane on, anyone could seal a DATA
    /// frame from an unregistered `src` (say, a removed node's address) under it: the frame
    /// authenticated, was ACKed, and was forwarded to the host as a genuine uplink. The same
    /// door let a CONFIRMED flood drain the EU duty budget through ACKs and grind the EEPROM
    /// via the default lane's lazy persist.
    pub fn set_default_lane(&mut self, enabled: bool) {
        self.default_lane_enabled = enabled;
    }

    /// Persist every replay lane once per `period` accepted frames (default
    /// [`P`](tower_net::replay::P) = 32; rounded to a power of two in `1..=P`). A receiver
    /// restored from EEPROM after a reboot is up to `period - 1` frames behind, so that many
    /// recorded frames replay into it as fresh. `1` closes that window at one small EEPROM
    /// record per accepted frame: what a **sleeping node** wants (it hears a handful of
    /// downlinks per boot, so a lazy lane would never be persisted at all and a recorded
    /// `system reboot` downlink could be replayed after every reboot). A gateway keeps the
    /// default: its lanes see every uplink, and per-frame writes would wear the part
    /// (docs/firmware/storage.md); its host drops replayed uplinks by counter instead.
    pub fn set_lane_persist_period(&mut self, period: u8) {
        self.lane_persist = tower_net::replay::persist_period(period);
    }

    /// The active spectrum-access mode ([`Access::Duty`] unless AFA/FHSS was enabled).
    #[must_use]
    pub fn access(&self) -> Access {
        self.access
    }

    /// This device's own address.
    #[must_use]
    pub fn addr(&self) -> u32 {
        self.addr
    }

    /// The shared (unscoped) EEPROM handle, for application-level persistence. The network
    /// layer owns the `NS_NET` namespace; for your own keys take a [`Scoped`] view of a different
    /// namespace, e.g. `net.kv().scope(NS_APP)` (see [`Nv::scope`](crate::storage::Nv::scope)).
    pub fn kv(&self) -> Nv {
        self.kv
    }

    /// Current live TX counter (for diagnostics / persistence demos).
    #[must_use]
    pub fn tx_counter(&self) -> u32 {
        self.txc.counter()
    }

    /// Current persisted reserve watermark.
    #[must_use]
    pub fn reserve_watermark(&self) -> u32 {
        self.txc.reserve_limit()
    }

    /// This device's TX counter floor: every counter it has sent, under any key, is below it
    /// (`u32::MAX` = unknown, after a lost watermark). It travels with an exported key (the
    /// gateway's `NodeRevealKey`), see [`raise_tx_floor`](Self::raise_tx_floor).
    #[must_use]
    pub fn tx_floor(&self) -> u32 {
        self.txc.floor()
    }

    /// Raise the TX counter to at least `floor`, **durably** (watermark written and read back),
    /// before a key that another device (or this one, before its store was lost) already used is
    /// installed: the counter is per device and the nonce is `src ‖ counter ‖ …`, so a key
    /// installed where the counter restarted would repeat its old nonces. Returns `false` when
    /// the floor could not be made durable (TX is then locked): do NOT install the key, a
    /// reboot would resume below the floor. The decision is [`TxCounter::raise_to`].
    pub fn raise_tx_floor(&mut self, floor: u32) -> bool {
        let nkv = self.kv.scope(NS_NET);
        self.txc.raise_to(floor, |watermark| {
            nkv.set_bytes(KEY_WATERMARK, &watermark.to_le_bytes()).is_ok()
                && read_u32(nkv, KEY_WATERMARK) == Some(watermark)
        })
    }

    /// Raise a registered peer's replay lane to `seen` (the last-seen an exported key carried):
    /// none of that peer's recorded frames at or below it is accepted any more. Never lowers a
    /// lane; persists it when it moved. `false` if the peer is not registered.
    pub fn raise_peer_floor(&mut self, peer_addr: u32, seen: u32) -> bool {
        let Some(i) = self.peer_slot(peer_addr) else {
            return false;
        };
        if self.peers[i].as_mut().unwrap().lane.raise(seen) {
            self.store_lane(i);
        }
        true
    }

    /// Store the replay lane of the peer in slot `i` as it is now. `false` = the write failed.
    fn store_lane(&mut self, i: usize) -> bool {
        let p = self.peers[i].as_ref().unwrap();
        let (addr, local, seen, key) = (p.addr, p.lane_local, p.lane.last_seen(), *p.keys.current());
        // The KCV is recomputed (one AES block per record written) rather than kept resident:
        // 4 B × MAX_PEERS of statics is stack the gateway can't spare.
        let kcv = self.ccm.key_check(&key);
        self.kv
            .scope(NS_NET)
            .set_bytes(local, &lane_record(addr, seen, kcv))
            .is_ok()
    }

    /// Current last-seen counter on the default lane (single-link diagnostics).
    #[must_use]
    pub fn last_seen(&self) -> u32 {
        self.default_lane.last_seen()
    }

    /// Register (or re-key) a peer: an explicit `peer_addr` → per-peer `key` binding with
    /// its own replay lane. The peer's persisted last-seen is restored, **only if it was
    /// tracked under this same key** (the lane record carries the key's check value; see
    /// [`lane_record`]). Returns `false` if the table is full (and the peer is new), or if
    /// `peer_addr` is reserved or our own address ([`peer_addr_valid`]: a peer sharing our
    /// address would collide CCM nonces). Check the return in production code. Up to
    /// [`MAX_PEERS`] peers (star ≤16 / P2P ≤8 by policy, docs/firmware/radio.md).
    pub fn add_peer(&mut self, peer_addr: u32, key: &[u8; 16]) -> bool {
        self.bind_peer(peer_addr, NodeKeys::new(*key), true)
    }

    /// [`add_peer`](Self::add_peer) for a gateway that boots with a key renewal unfinished: `next` is
    /// the new key it had saved next to `key`, and the peer may have either.
    pub fn restore_peer(&mut self, peer_addr: u32, key: &[u8; 16], next: Option<[u8; 16]>) -> bool {
        self.bind_peer(peer_addr, NodeKeys::restored(*key, next), true)
    }

    /// Gateway: the new key of a renewal is **in the EEPROM** next to the peer's present one. From
    /// now on its frames are taken under either, until one opens under the new key
    /// ([`take_renewed`](Self::take_renewed)). `false` if the peer is not registered.
    pub fn next_key_saved(&mut self, peer_addr: u32, next: [u8; 16]) -> bool {
        self.peer_slot(peer_addr)
            .map(|i| self.peers[i].as_mut().unwrap().keys.saved(next))
            .is_some()
    }

    /// Gateway: a peer that proved its new key, each told once: the old key is gone from here, and is
    /// to go from the EEPROM (`tower_gateway::registry::promote` with [`peer_key`](Self::peer_key)).
    /// Ask on every turn of the loop.
    pub fn take_renewed(&mut self) -> Option<u32> {
        let p = self.peers.iter_mut().flatten().find(|p| p.renewed)?;
        p.renewed = false;
        Some(p.addr)
    }

    /// The key of a registered peer: the one a renewal goes out from.
    #[must_use]
    pub fn peer_key(&self, peer_addr: u32) -> Option<[u8; 16]> {
        self.peer_slot(peer_addr)
            .map(|i| *self.peers[i].as_ref().unwrap().keys.current())
    }

    /// Node: a renewal gave the peer a new key, and it is **in the EEPROM** in place of the old one.
    /// Unlike a re-pairing it does not touch the replay lane: the peer's counter goes on, and a lane
    /// put back to 0 would only open it to what the peer sends from here on. `false` if the peer is
    /// not registered.
    pub fn renew_peer_key(&mut self, peer_addr: u32, key: &[u8; 16]) -> bool {
        let Some(i) = self.peer_slot(peer_addr) else {
            return false;
        };
        self.peers[i].as_mut().unwrap().keys = NodeKeys::new(*key);
        // The record names the key it belongs to. Without this write (or if the power goes before it)
        // the next boot starts the lane at 0: harmless, as nothing was sent under the new key yet.
        self.store_lane(i);
        true
    }

    /// The peer in slot `i` was heard under key `by`. Under the new one of a renewal, that key is the
    /// peer's from here on; returns that, for the lane's record to be written under it.
    fn key_heard(&mut self, i: usize, by: Opened) -> bool {
        let p = self.peers[i].as_mut().unwrap();
        let renewed = p.keys.accepted(by);
        p.renewed |= renewed;
        renewed
    }

    /// Use `key` for a peer without a trace of it in the EEPROM, until the peer has proved it
    /// holds it (a node's commit round after a pairing). Keep the key by dropping the
    /// [`KeyTrial`]: its lane is stored with the first frame accepted under it. Go back with
    /// [`end_key_trial`](Self::end_key_trial). `None` where [`add_peer`](Self::add_peer) refuses.
    ///
    /// With `add_peer` in its place, a pairing that failed reopened the replay window of the key
    /// it fell back to: both changes of the key put the lane at 0, in the EEPROM too, and every
    /// recorded downlink under the old key was fresh again; so did a reset in the middle.
    pub fn try_peer_key(&mut self, peer_addr: u32, key: &[u8; 16]) -> Option<KeyTrial> {
        let before = self.peer_slot(peer_addr).map(|i| {
            let p = self.peers[i].as_ref().unwrap();
            (p.keys, p.lane)
        });
        self.bind_peer(peer_addr, NodeKeys::new(*key), false)
            .then_some(KeyTrial { peer_addr, before })
    }

    /// The peer did not take the key: back to the key and the replay lane it had before, or out of
    /// the table if it was not in it.
    pub fn end_key_trial(&mut self, trial: KeyTrial) {
        match (self.peer_slot(trial.peer_addr), trial.before) {
            (Some(i), Some((keys, lane))) => {
                let p = self.peers[i].as_mut().unwrap();
                // A frame accepted during the trial stored its lane over this one's record.
                let stored = p.keys.current() != keys.current() && p.lane.last_seen() != 0;
                (p.keys, p.lane) = (keys, lane);
                if stored {
                    self.store_lane(i);
                }
            }
            (slot, _) => {
                if let Some(i) = slot {
                    self.peers[i] = None;
                }
            }
        }
    }

    /// [`add_peer`](Self::add_peer); `store` off leaves the lane records in the EEPROM alone.
    fn bind_peer(&mut self, peer_addr: u32, keys: NodeKeys, store: bool) -> bool {
        if !peer_addr_valid(peer_addr, self.addr) {
            return false;
        }
        let kcv = self.ccm.key_check(keys.current());
        if let Some(i) = self.peer_slot(peer_addr) {
            // Re-key in place. A *changed* key is a disjoint CCM nonce space (docs/firmware/radio.md:
            // "a re-key resets both ends"), so the old last-seen is meaningless, and if the
            // re-keyed peer restarts its counter (a re-pair), a stale-high lane would reject
            // its fresh frames as replays. Reset + persist the lane on a key change so a reboot
            // doesn't restore the pre-re-key value. An idempotent re-add with the SAME key
            // (e.g. the boot mirror then a NodeAdd of an already-known peer) keeps the lane;
            // resetting it there would needlessly reopen the replay window.
            // So does the new key of a renewal the peer has not proved yet: it may have either.
            let p = self.peers[i].as_mut().unwrap();
            let changed = p.keys.current() != keys.current();
            if changed {
                p.keys = keys;
                p.lane = ReplayLane::new(0);
            }
            if changed && store {
                self.store_lane(i);
            }
            return true;
        }
        let Some(slot) = self.peers.iter().position(|p| p.is_none()) else {
            return false; // table full
        };
        let nkv = self.kv.scope(NS_NET);
        // Bind the replay lane by peer *addr*, not by table slot. Snapshot the persisted lane
        // records and the locals already held by live peers, then let `assign_lane` decide
        // (restore this peer's own record wherever it sits, if it was tracked under this key,
        // else claim a never-written local, evicting a removed peer's record only as a last
        // resort). This is why a survivor keeps its replay window when an earlier peer is
        // removed and the table compacts: its slot shifts but its lane record is found by addr.
        let mut records = [None; MAX_PEERS];
        for (l, rec) in records.iter_mut().enumerate() {
            *rec = read_lane_record(nkv, KEY_LASTSEEN_BASE + l as u8);
        }
        let used = self
            .peers
            .iter()
            .flatten()
            .fold(0u32, |m, p| m | 1 << (p.lane_local - KEY_LASTSEEN_BASE));
        // The lane of a peer with an unfinished renewal is on record under either of its keys.
        let next_kcv = keys.next().map_or(kcv, |next| self.ccm.key_check(next));
        // A free table slot guarantees a free local (≤ MAX_PEERS-1 live peers here), so
        // `assign_lane` returns Some, but fail closed to no-op if that ever changes.
        let Some(bind) = assign_lane(peer_addr, &[kcv, next_kcv], &records, used) else {
            return false;
        };
        let local = KEY_LASTSEEN_BASE + bind.index as u8;
        if bind.fresh && store {
            // Claim the local for (addr, key): one small append, only on a bind change.
            let _ = nkv.set_bytes(local, &lane_record(peer_addr, bind.seen, kcv));
        }
        self.peers[slot] = Some(Peer {
            addr: peer_addr,
            keys,
            lane: ReplayLane::new(bind.seen),
            lane_local: local,
            pending: false,
            renewed: false,
        });
        true
    }

    /// Remove a peer. Returns whether it was present. (Its last-seen record stays in EEPROM,
    /// tagged with its addr and key-check value; re-adding the *same* peer under the *same* key
    /// (even into a different slot) resumes its replay window, while a re-add under a new key, or
    /// a different peer, starts fresh at 0. A new peer takes a never-written lane local before it
    /// evicts a removed peer's record. See [`add_peer`](Self::add_peer).)
    pub fn remove_peer(&mut self, peer_addr: u32) -> bool {
        if let Some(i) = self.peer_slot(peer_addr) {
            // The record is up to `P` accepts old, and the RAM's count goes now: without this, a
            // node added again under its key would have its last frames accepted once more.
            if self.peers[i].as_ref().unwrap().lane.last_seen() != 0 {
                self.store_lane(i);
            }
            self.peers[i] = None;
            true
        } else {
            false
        }
    }

    /// Number of registered peers.
    #[must_use]
    pub fn peer_count(&self) -> usize {
        self.peers.iter().filter(|p| p.is_some()).count()
    }

    /// Mark whether a downlink is queued for a registered peer, advertised in the
    /// flags byte of every ACK sent to it, so a sleeping node knows to hold an RX
    /// window open after its uplink. Set it **before** the uplink that should learn
    /// it: the ACK goes out inside [`recv`](Self::recv), before the app sees the
    /// frame. Returns `false` if the peer isn't registered.
    pub fn set_pending(&mut self, peer_addr: u32, pending: bool) -> bool {
        match self.peer_slot(peer_addr) {
            Some(i) => {
                self.peers[i].as_mut().unwrap().pending = pending;
                true
            }
            None => false,
        }
    }

    /// Metadata of the ACK that resolved the most recent confirmed [`send`](Self::send):
    /// the receiver-side RSSI it reported, and whether it advertises a queued downlink
    /// for us (the sleeping-node RX-window cue). `None` after an unconfirmed, failed,
    /// or not-yet-attempted send.
    #[must_use]
    pub fn last_ack(&self) -> Option<AckMeta> {
        self.last_ack
    }

    /// The registered peer whose keyed join (E4, docs/firmware/radio.md) [`recv`](Self::recv) answered
    /// since the last call, if any: for the host's log / UI. `recv` answers keyed joins
    /// inline and never returns them as an uplink.
    pub fn take_keyed_join(&mut self) -> Option<u32> {
        self.keyed_join.take()
    }

    /// Act as a keyed-join host (E4, docs/firmware/radio.md): answer keyed joins of registered peers
    /// inside [`recv`](Self::recv) (`true`) or refuse them (`false`: the request is dropped
    /// before any CCM work and the refusal is logged, rate-limited). The gateway calls it at boot
    /// and whenever its `keyed-join` setting (default on: the exchange is mutually authenticated
    /// under the node's own key) is re-read; that setting is the operator's switch for a
    /// deployment that only admits nodes through its own procedure.
    ///
    /// Until the first call, `recv` ignores keyed JOIN_REQs silently, and an image that never
    /// calls this links none of the responder (~1.2 KB of flash a node image doesn't need).
    pub fn set_keyed_join(&mut self, enabled: bool) {
        self.keyed_responder = Some(Self::prepare_keyed_answer);
        self.keyed_join_enabled = enabled;
    }

    /// Last-seen counter for a registered peer (`None` if not registered).
    #[must_use]
    pub fn peer_last_seen(&self, peer_addr: u32) -> Option<u32> {
        self.peer_slot(peer_addr)
            .map(|i| self.peers[i].as_ref().unwrap().lane.last_seen())
    }

    /// Table slot holding `peer_addr`, if registered.
    fn peer_slot(&self, peer_addr: u32) -> Option<usize> {
        self.peers
            .iter()
            .position(|p| matches!(p, Some(pe) if pe.addr == peer_addr))
    }

    /// Whether a frame may be sealed for `dest`: a registered peer, or anyone while the default
    /// lane serves unregistered peers. Registered-peers-only holds in both directions: with the
    /// default lane off the default key is no link key (a gateway derives it from its public
    /// address; a node's is all-zero), and a frame sealed under it for an unregistered `dest`
    /// (a peer `add_peer` refused, e.g. one at our own address) would be readable by anyone,
    /// or collide with that address's own nonces.
    fn may_send_to(&self, dest: u32) -> bool {
        self.default_lane_enabled || self.peer_slot(dest).is_some()
    }

    /// AES key to seal a frame for `peer_addr` with, and to open its answer: the peer's key if
    /// registered (of the two during a renewal, the one it is taken to have), else the default key.
    fn key_for(&self, peer_addr: u32) -> [u8; 16] {
        match self.peer_slot(peer_addr) {
            Some(i) => *self.peers[i].as_ref().unwrap().keys.sealing(),
            None => self.default_key,
        }
    }

    /// Open a frame from `src` in place: under the peer's key, or its new one while a renewal is
    /// unfinished, or the default key of a sender that is not registered. With which of the two.
    fn open_from(&mut self, src: u32, buf: &mut [u8]) -> Option<(Header, Range<usize>, Opened)> {
        let ccm = &mut self.ccm;
        let keys = match self.peers.iter().flatten().find(|p| p.addr == src) {
            Some(p) => &p.keys,
            None => &NodeKeys::new(self.default_key),
        };
        keys.open(|key| frame::open_frame(ccm, key, buf).ok())
            .map(|((hdr, range), by)| (hdr, range, by))
    }

    /// A confirmed frame to `dest` got no acknowledgement: with two keys held, the peer may have the
    /// other one ([`NodeKeys::unanswered`]).
    fn unanswered(&mut self, dest: u32) {
        if let Some(i) = self.peer_slot(dest) {
            self.peers[i].as_mut().unwrap().keys.unanswered();
        }
    }

    /// The replay lane for `src` (peer lane if registered, else default): a copy, for the
    /// pure [`classify`](ReplayLane::classify) decision.
    fn lane(&self, src: u32) -> ReplayLane {
        match self.peer_slot(src) {
            Some(i) => self.peers[i].as_ref().unwrap().lane,
            None => self.default_lane,
        }
    }

    /// Record acceptance of `counter` from `src`: advance that lane's last-seen
    /// and lazy-persist the first accept of a boot and every `P` after it (replay window ≤ P across
    /// a reboot, docs/firmware/radio.md), or every [`set_lane_persist_period`](Self::set_lane_persist_period) accepts.
    /// The cadence decision is the lane kernel's ([`ReplayLane::accept_every`]); the EEPROM
    /// write is ours.
    fn lane_accept(&mut self, src: u32, counter: u32) {
        let every = self.lane_persist;
        match self.peer_slot(src) {
            Some(i) => {
                let p = self.peers[i].as_mut().unwrap();
                if p.lane.accept_every(counter, every) && !self.store_lane(i) {
                    self.peers[i].as_mut().unwrap().lane.persist_failed();
                }
            }
            None => {
                if self.default_lane.accept_every(counter, every)
                    && self
                        .kv
                        .scope(NS_NET)
                        .set_bytes(KEY_LASTSEEN, &counter.to_le_bytes())
                        .is_err()
                {
                    self.default_lane.persist_failed();
                }
            }
        }
    }

    /// Allocate the TX counter for **one transfer**: the single allocator every TX path uses
    /// (DATA, ACK, beacon, bulk announce/session/request, JOIN frames). Call it *before* the
    /// first await of the transfer: the returned value is already consumed, so a future dropped
    /// mid-TX/mid-ACK-window (a `select(send, Timer)` timing out, an abandoned bulk) can never
    /// leave it to be re-read by the next transfer and sealed over a different plaintext; a
    /// reused `(key, nonce)` is a full CCM break. (`fhss_send`, `afa_send` and bulk used to
    /// advance only *after* their awaits.) Retransmissions re-send the already-sealed frame and
    /// never allocate again.
    ///
    /// `None` = TX is locked (fail closed: the watermark could not be persisted, or the 2³²−1
    /// ceiling); the caller must not seal anything. The arithmetic is [`TxCounter::alloc`]
    /// (see its docs for the full nonce-reuse argument); here we only execute the watermark
    /// persist it requests: if the write lands, the reservation is committed; if it fails, TX
    /// locks for the *next* allocation (the counter already returned stays nonce-safe: it is
    /// below the last durable watermark). Landed means read back: a write to a worn cell can
    /// report success and leave the record before it the newest, from which the next boot would
    /// hand out up to `RESERVE` counters a second time.
    ///
    /// Latency note: this write (once per `RESERVE` = 1024 transfers) would absorb the whole
    /// ~5 s compaction stall if it happened to fill the KV half. With the default
    /// `storage::maintenance` task the store compacts incrementally ahead of time, so the
    /// persist stays a single small append; the synchronous flip is only the fallback path
    /// (docs/firmware/storage.md).
    pub(crate) fn alloc_counter(&mut self) -> Option<u32> {
        let (counter, persist) = self.txc.alloc()?;
        if let Some(next) = persist {
            let kv = self.kv.scope(NS_NET);
            match kv.set_bytes(KEY_WATERMARK, &next.to_le_bytes()) {
                Ok(()) if read_u32(kv, KEY_WATERMARK) == Some(next) => self.txc.reserve_persisted(next),
                _ => self.txc.lock(),
            }
        }
        Some(counter)
    }

    /// Send `data` to `dest`. Confirmed sends open an ACK window and retransmit
    /// the byte-identical frame up to `reps` times; unconfirmed sends transmit
    /// once. The transfer consumes exactly one TX counter value (docs/firmware/radio.md).
    pub fn send(
        &mut self,
        dest: u32,
        data: &[u8],
        confirmed: bool,
        reps: u8,
    ) -> impl Future<Output = SendResult> {
        self.send_frame(dest, data, if confirmed { flags::CONFIRMED } else { 0 }, reps)
    }

    /// Send a message of a key renewal (`tower_net::renewal`), confirmed: up to `reps` times, or,
    /// hopping (US 915), once in the current slot ([`fhss_send`](Self::fhss_send)).
    pub async fn send_renewal(&mut self, dest: u32, message: &[u8], reps: u8) -> SendResult {
        const FLAGS: u8 = flags::CONFIRMED | flags::KEY_RENEWAL;
        if self.access == Access::Fhss {
            self.fhss_send_frame(dest, message, FLAGS).await
        } else {
            self.send_frame(dest, message, FLAGS, reps).await
        }
    }

    /// [`send`](Self::send) with the header's `flags` ([`frame::flags`]).
    pub(crate) async fn send_frame(&mut self, dest: u32, data: &[u8], flags: u8, reps: u8) -> SendResult {
        let confirmed = flags & flags::CONFIRMED != 0;
        self.last_ack = None; // stale ACK metadata must not outlive its send
        if self.txc.locked() {
            return SendResult::Error(RadioError::NonceLocked); // fail closed (nonce safety)
        }
        // In FHSS mode a static-channel TX would break the hopping requirement;
        // callers must use fhss_send (which hops). AFA still allows plain send.
        if self.access == Access::Fhss {
            return SendResult::WrongMode;
        }
        if data.len() > MAX_PAYLOAD {
            return SendResult::Error(RadioError::TooLong); // MTU: use bulk for >74 B (docs/firmware/radio.md)
        }
        if !self.may_send_to(dest) {
            return SendResult::Error(RadioError::NotRegistered); // registered peers only
        }
        // Consume the counter NOW, before sealing, before anything goes on air or awaits.
        // The nonce is derived from `counter`, so the counter must be spent even if this
        // send-future is later cancelled (a `select(send, Timer)` dropped mid-window):
        // otherwise the next send would read the same value and reuse the (key, nonce) pair:
        // a full CCM break. Retransmits below reuse the already-sealed `frame_buf`, not a fresh
        // counter. A never-transmitted counter (duty-limited first rep) just leaves a harmless
        // hole in the monotonic sequence.
        let Some(counter) = self.alloc_counter() else {
            return SendResult::Error(RadioError::NonceLocked); // fail closed (nonce safety)
        };
        let hdr = Header {
            frame_type: FrameType::Data,
            flags,
            src: self.addr,
            dest,
            counter,
            bulk_index: None,
        };
        let key = self.key_for(dest);
        let mut frame_buf = [0u8; MAX_FRAME];
        let n = match frame::seal_frame(&mut self.ccm, &key, &hdr, data, &mut frame_buf) {
            Ok(n) => n,
            Err(_) => return SendResult::Error(RadioError::TooLong),
        };

        let toa = duty::frame_toa_ms(n);
        let reps = if confirmed { reps.clamp(1, MAX_REPS) } else { 1 };
        let mut result = SendResult::NotDelivered;
        for attempt in 0..reps {
            if attempt > 0 {
                // A random backoff before a retransmit (docs/firmware/radio.md).
                Timer::after(self.retry_backoff(toa, attempt)).await;
            }
            // Duty governor: every TX (incl. retransmits) counts (docs/firmware/radio.md).
            if !self.duty.try_tx(toa) {
                result = SendResult::DutyLimited;
                break;
            }
            match self.radio.tx(&frame_buf[..n], false, TX_TIMEOUT).await {
                Ok(()) => {}
                Err(RadioError::Busy) => {
                    result = SendResult::Busy;
                    continue;
                }
                Err(e) => {
                    result = SendResult::Error(e);
                    break;
                }
            }
            if !confirmed {
                result = SendResult::Delivered;
                break;
            }
            // Open the ACK window and look for our ACK.
            if self.await_ack(dest, counter).await {
                result = SendResult::Delivered;
                break;
            }
        }
        if confirmed && matches!(result, SendResult::NotDelivered) {
            self.unanswered(dest);
        }
        result
    }

    /// Receive one frame (up to `timeout`). Authenticates it, applies the
    /// counter/replay rule, auto-ACKs a confirmed frame, and returns the message
    /// for a freshly-accepted frame (`None` for a replay, retransmit, frame not
    /// addressed to us, auth failure, or timeout).
    pub async fn recv(&mut self, timeout: Duration) -> Option<Received> {
        let mut buf = [0u8; MAX_FRAME];
        let (len, q) = self.radio.rx(&mut buf, timeout).await.ok()?;
        self.received(&mut buf[..len], q).await
    }

    /// The rest of [`recv`](Self::recv), with the frame on hand (a pairing window hears them too:
    /// [`open_pairing`](Self::open_pairing)).
    async fn received(&mut self, buf: &mut [u8], q: SignalQuality) -> Option<Received> {
        // Peek the clear header (AAD) to learn the src, then CCM-open with that
        // peer's key: a registered peer uses its own key, others the default.
        let (peek, _) = frame::Header::parse(buf).ok()?;
        if peek.frame_type == FrameType::JoinReq && peek.flags & flags::KEYED != 0 && peek.dest == 0 {
            // A keyed join (E4) from a registered peer: answered inline, like an ACK, and never
            // surfaced as an uplink (pairing.rs). The responder checks, advances the lane,
            // allocates the counter and seals the answer synchronously (logging any refusal);
            // only the sealed bytes cross the turnaround and TX awaits.
            if let Some(prepare) = self.keyed_responder
                && let Some(answer) = prepare(self, buf)
            {
                Timer::after(ACK_TURNAROUND).await;
                if self.radio.tx(answer.frame(), false, TX_TIMEOUT).await.is_ok() {
                    self.keyed_join = Some(answer.peer);
                } else if let Some(n) = self.keyed_log.hit() {
                    log::warn!(target: "net", "keyed join from 0x{:08x}: response not sent ({} since the last report)", answer.peer, n);
                }
            }
            return None;
        }
        if peek.dest != self.addr {
            return None; // not for us
        }
        // Only DATA surfaces here (see the authenticated check below); skip the CCM work for
        // anything else up front. (The type is in the AAD, so a frame lying about it would fail
        // CCM anyway; this only saves the AES time, it decides nothing.)
        if peek.frame_type != FrameType::Data {
            return None;
        }
        let registered = self.peer_slot(peek.src).is_some();
        if !registered && !self.default_lane_enabled {
            // Registered peers only (`set_default_lane(false)`): an unregistered sender is
            // dropped on its clear header: no CCM, no ACK, no default-lane EEPROM write.
            return None;
        }
        // CCM-verify first (authenticates the header incl. counter), then decide. The
        // counter/replay rule is the lane kernel's (`tower_net::replay`); see its docs
        // for why classification must only ever run on an authenticated frame.
        let (hdr, range, by) = self.open_from(peek.src, buf)?;

        // Only application DATA frames surface here. An authenticated ACK / Join / Bulk /
        // Beacon addressed to us (e.g. a node's ACK arriving *after* our send's window
        // closed) must NOT advance the replay lane or be returned as an "uplink": those
        // types are owned by await_ack / pairing / bulk / fhss, each with its own rx path.
        // (Before this filter, a late ACK's own counter would be classified Fresh, advance
        // the src's lane, and be forwarded by the gateway as a 6-byte bogus uplink.)
        if hdr.frame_type != FrameType::Data {
            return None;
        }

        match self.lane(hdr.src).classify(hdr.counter) {
            ReplayVerdict::Fresh => {
                // Fresh: accept, advance the sender's lane, ACK if requested (under the key the
                // frame opened with: `accept_frame` makes that the sealing one).
                self.accept_frame(hdr.src, hdr.counter, by);
                let confirmed = hdr.flags & flags::CONFIRMED != 0;
                if confirmed {
                    self.send_ack(hdr.src, hdr.counter, q.rssi).await;
                }
                let plen = range.end - range.start;
                let mut out = [0u8; MAX_PAYLOAD];
                out[..plen].copy_from_slice(&buf[range]);
                Some(Received {
                    src: hdr.src,
                    counter: hdr.counter,
                    rssi: q.rssi,
                    lqi: q.lqi,
                    confirmed,
                    renewal: hdr.flags & flags::KEY_RENEWAL != 0,
                    len: plen,
                    buf: out,
                })
            }
            ReplayVerdict::Retransmit => {
                // Benign retransmit: this peer's most-recently-accepted counter is being resent
                // because its ACK was lost. Re-ACK deterministically (identified by this src's own
                // lane last-seen), do NOT re-deliver. Keying the re-ACK by (src, counter) rather than
                // a single global cache means interleaved senders in a star can't evict each other's
                // pending ACK; the old single-slot cache reported false NotDelivered + app-level
                // duplicates under that race (see docs/firmware/radio.md). Only confirmed frames were ACKed,
                // so only re-ACK confirmed ones, and at most `MAX_REACKS` times per counter (the
                // most a legitimate sender can ask for): a byte-identical capture needs no key, so
                // an unbounded re-ACK let anyone spend our TX counters and duty budget.
                // (Accepted before, but maybe not under a key held here then: the power can go
                // between the lane's write and that of the peer's new key.)
                self.retransmit_heard(hdr.src, by);
                if hdr.flags & flags::CONFIRMED != 0 && self.lane_reack(hdr.src) {
                    self.send_ack(hdr.src, hdr.counter, q.rssi).await;
                }
                None
            }
            // counter < last-seen → replay; drop (replay state untouched). Logged (rate-limited)
            // for a registered peer: either a replayed capture, or a peer whose counter restarted
            // under an unchanged key: both something an operator should see.
            ReplayVerdict::Replay => {
                if registered {
                    self.note_replay(hdr.src, hdr.counter);
                }
                None
            }
        }
    }

    /// Accept a frame from `src` that opened under key `by`: its lane, and what the key says
    /// ([`key_heard`](Self::key_heard)).
    fn accept_frame(&mut self, src: u32, counter: u32, by: Opened) {
        let slot = self.peer_slot(src);
        let renewed = slot.is_some_and(|i| self.key_heard(i, by));
        self.lane_accept(src, counter);
        if renewed && let Some(i) = slot {
            // Before the registry's write (the caller's, after `take_renewed`): a boot in between
            // finds the lane under one of the two keys it still holds, one after it under the only one.
            self.store_lane(i);
        }
    }

    /// The last accepted frame of `src` came again, opened under key `by`.
    fn retransmit_heard(&mut self, src: u32, by: Opened) {
        if let Some(i) = self.peer_slot(src)
            && self.key_heard(i, by)
        {
            self.store_lane(i);
        }
    }

    /// Spend one re-ACK of `src`'s lane allowance ([`ReplayLane::reack`]); `false` = capped.
    fn lane_reack(&mut self, src: u32) -> bool {
        match self.peer_slot(src) {
            Some(i) => self.peers[i].as_mut().unwrap().lane.reack(),
            None => self.default_lane.reack(),
        }
    }

    /// Rate-limited warning for a replay dropped from a registered peer.
    fn note_replay(&mut self, src: u32, counter: u32) {
        let Some(n) = self.replay_log.hit() else {
            return;
        };
        log::warn!(
            target: "net",
            "replay from 0x{:08x} dropped: counter {} <= {} ({} since the last report)",
            src,
            counter,
            self.lane(src).last_seen(),
            n
        );
    }

    /// Set the TX power of every following frame: the PA ramp's top index,
    /// [`config::PA_INDEX_FULL`] (the default) or [`config::PA_INDEX_LOW`] (US 915 OTA pairing).
    pub async fn set_tx_power(&mut self, index: u8) -> Result<(), RadioError> {
        config::set_pa_index(&mut self.radio, index).await
    }

    /// Retune to a different `band`/`channel` at runtime (both ends must agree).
    /// Rewrites the synthesizer registers (VCO recalibrates on the next TX/RX) and
    /// moves the duty policy to match the band (EU 1 % / US 915 unrestricted).
    /// A single firmware image runs either band; the choice is made here, live.
    ///
    /// The duty budget starts afresh with the band's governor: for another channel of the band the
    /// radio is on, [`set_channel`](Self::set_channel) keeps what was used of it.
    pub async fn set_band(&mut self, band: Band, channel: u8) -> Result<(), RadioError> {
        config::set_band(&mut self.radio, band, channel).await?;
        self.duty = match band {
            Band::Eu868 => DutyGovernor::eu(),
            Band::Us915 => DutyGovernor::us915(),
        };
        Ok(())
    }

    /// Retune to another channel of `band`, the one the radio is on. The duty budget goes on (EN 300
    /// 220 counts per sub-band, and the channels of EU 868 share one).
    pub async fn set_channel(&mut self, band: Band, channel: u8) -> Result<(), RadioError> {
        config::set_band(&mut self.radio, band, channel).await
    }

    /// Wait up to `ACK_WINDOW` for an ACK from `dest` acknowledging `counter` (hopping: to the
    /// slot's cut at the latest, [`fhss_ack_window`](Self::fhss_ack_window)).
    ///
    /// Loops until the window deadline, **ignoring** any frame that isn't the ACK we're waiting
    /// for, rather than giving up on the first one. The SPIRIT1 runs with no address filtering,
    /// so `rx()` surfaces the first CRC-valid frame from *anyone*: a neighbouring node's uplink
    /// landing in our 200 ms window is common in a star. Treating that foreign (undecodable under
    /// our key) frame as "no ACK" was a false `NotDelivered` that burned a retransmit and could
    /// report a delivery failure the gateway had actually received: the exact star-contention
    /// bug `recv()`'s re-ACK cache fixed on the receive side. This mirrors `recv()` /
    /// `fhss_rx_beacon`: keep listening until the deadline. The accept/ignore decision per
    /// heard frame is the [`AckWait`] kernel's (`tower_net::ack`).
    async fn await_ack(&mut self, dest: u32, counter: u32) -> bool {
        let key = self.key_for(dest);
        let mut wait = AckWait::new(self.addr, dest, counter);
        // Hopping, the window also ends with the slot (`fhss_ack_window`).
        let window = match self.access {
            Access::Fhss => self.fhss_ack_window(),
            _ => ACK_WINDOW,
        };
        let deadline = Instant::now() + window;
        let mut buf = [0u8; MAX_FRAME];
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.as_ticks() == 0 {
                return false; // window elapsed
            }
            let (len, _) = match self.radio.rx(&mut buf, remaining).await {
                Ok(v) => v,
                // A collided/corrupt frame (CRC or FIFO) is exactly what star contention
                // produces, the thing this window exists to ride out. Keep waiting rather
                // than reporting a false NotDelivered (and burning a retransmit) on it.
                Err(RadioError::CrcError | RadioError::FifoError) => continue,
                // Timeout over the remaining window, or a real radio fault: window ends.
                Err(_) => return false,
            };
            // A foreign / undecodable frame is NOT a failed ACK; skip it and keep waiting.
            let Ok((hdr, range)) = frame::open_frame(&mut self.ccm, &key, &mut buf[..len]) else {
                continue;
            };
            let is_ack = hdr.frame_type == FrameType::Ack;
            if wait.offer(is_ack, hdr.src, hdr.dest, &buf[range.clone()]) == AckVerdict::Resolved {
                // Keep the resolving ACK's metadata (receiver RSSI + the
                // pending-downlink flag) for `last_ack()`: the sleeping-node cue.
                self.last_ack = ack_meta(&buf[range]);
                // The peer has the key the frame was sealed with.
                if let Some(i) = self.peer_slot(dest) {
                    let p = self.peers[i].as_mut().unwrap();
                    if p.keys.answered() {
                        p.renewed = true;
                        self.store_lane(i);
                    }
                }
                return true;
            }
        }
    }

    /// Build, cache and transmit an ACK for a received confirmed frame. The ACK
    /// uses the ACKer's *own* fresh counter (docs/firmware/radio.md); the acknowledged counter rides
    /// in the payload.
    async fn send_ack(&mut self, dest: u32, acked: u32, rssi: i16) {
        if self.txc.locked() {
            return; // fail closed: can't safely allocate a counter (nonce safety); sender retries
        }
        // Let the sender finish its TX→RX turnaround before we transmit.
        Timer::after(ACK_TURNAROUND).await;
        let mut payload = [0u8; ACK_LEN];
        payload[..4].copy_from_slice(&acked.to_le_bytes());
        // Clamp to i8 range before packing: rssi is i16 and the SPIRIT1 noise floor reaches
        // below −128 dBm, where a bare `as i8` wraps (−130 → +126) and reports a strong link for
        // the weakest one. Clamp so the reported margin is monotonic at the edges.
        payload[4] = rssi.clamp(i8::MIN as i16, i8::MAX as i16) as i8 as u8;
        // Flags byte (`ack_flags`): advertise a queued downlink so a sleeping sender holds an RX
        // window open after this uplink.
        payload[5] = match self.peer_slot(dest) {
            Some(i) if self.peers[i].as_ref().unwrap().pending => ack_flags::PENDING,
            _ => 0,
        };
        // ACK airtime is charged to the EU 1 % governor ONLY in Duty mode. AFA/FHSS manage
        // spectrum access on their own path and are not under the 1 % cap, so metering the
        // ACK against `self.duty` there (which stays the EU governor) let a drained bucket
        // silently kill confirmed delivery in a mode that has no duty limit. In Duty mode we
        // still gate + consume budget; if over budget we skip the ACK and the sender
        // retransmits (recv re-ACKs by (src, counter)), so no ACK cache is needed. Gated
        // BEFORE the counter is allocated, so a refused ACK burns no counter (and no watermark
        // wear); the frame length is fixed: header + this payload + tag.
        let n = frame::HDR_LEN + payload.len() + TAG_LEN;
        let may_tx = match self.access {
            Access::Duty => self.duty.try_tx(duty::frame_toa_ms(n)),
            _ => true,
        };
        if !may_tx {
            return;
        }
        // The ACK consumes a counter of its own (docs/firmware/radio.md), allocated before the TX await.
        let Some(ack_counter) = self.alloc_counter() else {
            return; // fail closed (nonce safety); the sender retries
        };
        let hdr = Header {
            frame_type: FrameType::Ack,
            flags: 0,
            src: self.addr,
            dest,
            counter: ack_counter,
            bulk_index: None,
        };
        let key = self.key_for(dest);
        let mut ack = [0u8; MAX_FRAME];
        if let Ok(n) = frame::seal_frame(&mut self.ccm, &key, &hdr, &payload, &mut ack) {
            let _ = self.radio.tx(&ack[..n], false, TX_TIMEOUT).await;
        }
    }

    /// Put the radio into its SLEEP state between transfers (registers retained; wake
    /// with [`wake`](Self::wake) before the next TX/RX). The battery-node pattern:
    /// see `examples/radio_sleep.rs`; `Net` never sleeps the radio on its own.
    pub async fn sleep(&mut self) -> Result<(), RadioError> {
        self.radio.to_sleep().await
    }

    /// Wake the radio from SLEEP back to READY (no re-configuration needed).
    pub async fn wake(&mut self) -> Result<(), RadioError> {
        self.radio.to_ready().await
    }

    /// Sample the ambient RSSI of the current receive channel, in dBm. Opens a ~20 ms window
    /// in which nothing is received; a receiver that must not miss traffic (the gateway) uses
    /// [`take_idle_rssi`](Self::take_idle_rssi) instead.
    pub async fn rssi_sample(&mut self) -> Result<i16, RadioError> {
        Ok(config::rssi_to_dbm(self.radio.rssi_sample().await?))
    }

    /// The ambient channel RSSI (dBm) latched by the most recent idle receive timeout, if one
    /// happened since the last call: the gateway's channel-diagnostics source
    /// (`RadioStat::Channel`). Free: it is read as a by-product of the RX timeout's SABORT, so
    /// unlike [`rssi_sample`](Self::rssi_sample) it costs no deaf window. See
    /// [`Spirit1::take_idle_rssi`].
    pub fn take_idle_rssi(&mut self) -> Option<i16> {
        self.radio.take_idle_rssi().map(config::rssi_to_dbm)
    }

    /// Advance the internal xorshift32 PRNG and return the new 32-bit state. Backs the
    /// retransmit backoff only. **Not cryptographic** (seeded deterministically from `addr`):
    /// enough to de-correlate collided retransmits, never a source of secret randomness
    /// (pairing keys come from the hardware TRNG, `board::trng_fill`).
    pub(crate) fn rand_u32(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }

    /// How long to wait before retry number `retry` of a confirmed frame `toa` ms long: random,
    /// over a spread that leaves room for another node's whole exchange
    /// (`tower_radio::retry_backoff_ms`, which says why).
    fn retry_backoff(&mut self, toa: u32, retry: u8) -> Duration {
        let exchange = toa + ACK_TURNAROUND.as_millis() as u32 + ACK_TOA_MS;
        let rand = self.rand_u32();
        Duration::from_millis(tower_radio::retry_backoff_ms(self.retry_spread, exchange, retry, rand) as u64)
    }

    /// How far apart the retries of [`send`](Self::send) are spread. The default leaves room for
    /// other nodes that sent at the same moment; a gateway, whose downlink has to arrive while a
    /// sleeping node still listens, takes [`RetrySpread::Quick`].
    pub fn set_retry_spread(&mut self, spread: RetrySpread) {
        self.retry_spread = spread;
    }
}

/// Read a little-endian u32 from a Kv key, if present and exactly 4 bytes.
fn read_u32(kv: Scoped, local: u8) -> Option<u32> {
    let mut b = [0u8; 4];
    match kv.get_bytes(local, &mut b) {
        Ok(Some(4)) => Some(u32::from_le_bytes(b)),
        _ => None,
    }
}

/// Whether `local` holds any (non-deleted) record, of any length.
fn has_record(kv: Scoped, local: u8) -> bool {
    matches!(kv.get_bytes(local, &mut [0u8; 1]), Ok(Some(_)))
}

/// A per-peer replay-lane record (12 B): the peer `addr` it belongs to, its `last_seen`
/// counter, and the **key-check value** of the key the lane was tracked under (all
/// little-endian). Persisting the addr lets [`add_peer`](Net::add_peer) restore a lane only
/// for the peer that owns it, not whichever peer inherits the slot; the KCV restricts that to
/// the *same key*: a peer re-added under a new key (possibly with a restarted counter) starts
/// fresh instead of having its frames dropped as replays.
fn lane_record(addr: u32, last_seen: u32, kcv: u32) -> [u8; 12] {
    let mut b = [0u8; 12];
    b[..4].copy_from_slice(&addr.to_le_bytes());
    b[4..8].copy_from_slice(&last_seen.to_le_bytes());
    b[8..].copy_from_slice(&kcv.to_le_bytes());
    b
}

/// Read a replay-lane record: exactly 12 bytes ([`lane_record`]); anything else is invalid and
/// reads as absent.
fn read_lane_record(kv: Scoped, local: u8) -> Option<LaneRecord> {
    let mut b = [0u8; 12];
    if kv.get_bytes(local, &mut b).ok()?? != 12 {
        return None;
    }
    let word = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    Some(LaneRecord {
        addr: word(0),
        seen: word(4),
        kcv: word(8),
    })
}
