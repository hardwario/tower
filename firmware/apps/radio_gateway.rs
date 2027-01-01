//! radio_gateway (TOWER IoT Kit product firmware): the network coordinator.
//!
//! The USB Radio Dongle bridges its secured radio network to the host over the framed
//! console, as a **transparent bridge**: every authenticated uplink is forwarded
//! verbatim (`Uplink` frames; the host decodes the radio-application payload), so new
//! node app types never require a gateway firmware change. What the gateway *does* own
//! is coordination:
//!
//! * the **node registry**: paired ids + AES keys + names, persisted in `NS_APP`
//!   EEPROM buckets (`tower-gateway::registry`), accessed bucket-at-a-time (never
//!   RAM-resident; see the RAM budget note below) and mirrored into the net layer's
//!   peer table at boot;
//! * **pairing**: an OTA window opened on host request (`MgmtOp::PairingOpen`; the link
//!   key comes from an X25519 key agreement with the joining node) and cable-paired installs
//!   (`MgmtOp::NodeAdd`, host-minted key);
//! * the **downlink queue**: opaque host-built payloads (`tower-gateway::queue`,
//!   RAM-only; a reboot drops it and the host re-queues on the `Hello` session bump)
//!   delivered on a sleeping node's next uplink, advertised via the ACK pending flag, and
//!   at once to a listening node (on US 915 in the current hop slot);
//! * **key renewals** (docs/firmware/radio.md, "Key renewal"; `tower-gateway::renewals`): the nodes
//!   the host names get a new link key over the air, one at a time, as they are heard;
//! * **radio diagnostics**: ambient channel RSSI at a settable cadence plus per-TX
//!   outcome reports (`RadioStat` frames) feeding the host's running channel graph.
//!
//! Single-owner design: one main loop owns `Net` + queue (no `&mut Net` sharing across
//! tasks) and multiplexes recv slices, management requests, the pairing window, and
//! the stats tick.
//!
//! **RAM budget** (20 KB part, ~9 KB stack region; bench-measured gateway high-water 7360 B
//! (2026-07-12, `system stack print`); see the stack-overflow history): everything this app keeps resident beyond the SDK
//! baseline must fit in ~2 KB, or the stack loses the difference. Hence: registry on
//! EEPROM (transient ~270 B bucket locals on the stack), a 4-item downlink queue,
//! and 12-byte packed link stats. Check `just size app radio_gateway` after
//! growing anything here.
//!
//!   just build app radio_gateway
//!   just run   app radio_gateway

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::sync::atomic::{AtomicU32, Ordering};

use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_time::{Duration, Instant, Timer};
use log::{info, warn};
use tower::led::{self, LedChannel, Pattern, Polarity, Step};
use tower::outlined::Outlined;
use tower::radio::config::{self, Band};
use tower::radio::net::{
    Access, FhssConfig, FhssRole, Net, NetConfig, PairedPeer, PairingHost, Received, RetrySpread, SendResult,
    WindowHeard, gateway_network_key, key_agreement, peer_addr_valid, trng_ephemeral,
};
use tower::radio::{RadioError, Spirit1};
use tower::storage::{
    self, APP_GATEWAY_BUCKETS, APP_GATEWAY_BUCKETS_MAX, APP_GATEWAY_FORMAT, APP_GATEWAY_HOURS, NS_APP,
    NS_SHELL, Nv, Scoped,
};
use tower::{app, board::Board, console, shell, watchdog};
use tower_gateway::listen::ListenBackoff;
use tower_gateway::queue::{PushError, Queue};
use tower_gateway::registry::{self, BucketIo, IoError, NodeRecord, RegistryError};
use tower_gateway::renewals::{MAX_KEY_DAYS, Renewals, RunHours, key_due};
use tower_net::handshake::{Ephemeral, Purpose, Role, TAG_LEN};
use tower_net::renewal::{MAX_LEN, Message};
use tower_protocol::mgmt::{self, DeviceInfo, DeviceRole, MgmtOp, NodeEntry, NodeKey, Paired, QueueId};
use tower_protocol::msg::{MgmtRequest, RadioStat};
use tower_protocol::{MsgType, decode_frame, props};

// --- persistence (NS_APP) --------------------------------------------------------

/// Registry format marker (`tower_gateway::registry::FORMAT`). Its local and the buckets' are
/// clear of every other product app's, so a node board that serves as a gateway for a while
/// comes back paired, and a gateway's registry outlives a node app (docs/firmware/taf.md).
const KEY_FORMAT: u8 = APP_GATEWAY_FORMAT;
/// Registry buckets (one `tower-gateway` bucket per KV value): the node records at locals
/// `0x81..=0x83`, the new keys of unfinished renewals at `0x84..=0x85`; `0x86` stays reserved. The
/// gateway's own radio address is the `addr` base setting (`shell::radio_addr`).
const KEY_BUCKET_BASE: u8 = APP_GATEWAY_BUCKETS;
const _: () = assert!(registry::ALL_BUCKETS <= APP_GATEWAY_BUCKETS_MAX);

/// The registry's bucket store: `NS_APP` locals `0x81..=0x86`.
#[derive(Clone, Copy)]
struct EepromBuckets {
    kv: Scoped,
    /// `false` under the registry format guard (buckets stamped by another firmware): they
    /// are neither interpreted nor overwritten, so every write fails (`MGMT_STORAGE`).
    writable: bool,
}

impl BucketIo for EepromBuckets {
    fn load(&self, index: usize, out: &mut [u8]) -> Result<Option<usize>, IoError> {
        if !self.writable {
            return Ok(None); // another layout: never decoded (reads as an empty registry)
        }
        self.kv
            .get_bytes(KEY_BUCKET_BASE + index as u8, out)
            .map_err(|_| IoError)
    }
    fn store(&mut self, index: usize, bytes: &[u8]) -> Result<(), IoError> {
        if !self.writable {
            return Err(IoError); // "left untouched" means untouched, also by a later NodeAdd
        }
        self.kv
            .set_bytes(KEY_BUCKET_BASE + index as u8, bytes)
            .map_err(|_| IoError)
    }
}

// --- settings (NS_SHELL locals; base `identity` owns 0x00) ------------------------

const SET_STATS_PERIOD: u8 = 0x10;
const SET_BAND: u8 = 0x11;
const SET_CHANNEL: u8 = 0x12;
const SET_KEYED_JOIN: u8 = 0x13;
const SET_KEY_RENEWAL: u8 = 0x14;

static GW_SETTINGS: &[shell::Setting] = &[
    shell::Setting {
        key: SET_STATS_PERIOD,
        name: "stats-period",
        kind: shell::Kind::Uint { min: 0, max: 60_000 },
        default: "500",
    },
    shell::Setting {
        key: SET_BAND,
        name: "band",
        kind: shell::Kind::Enum(&["eu868", "us915"]),
        default: "eu868",
    },
    shell::Setting {
        key: SET_CHANNEL,
        name: "channel",
        kind: shell::Kind::Uint {
            min: 0,
            max: config::MAX_CHANNEL as u32,
        },
        default: "0",
    },
    // Answer keyed joins (E4) from registered nodes. On by default: the exchange is mutually
    // authenticated under the node's own key and puts nothing secret on air. Off = the
    // operator's switch for a deployment that admits nodes only through its own procedure;
    // refusals are logged (`net` target, rate-limited). Re-read every `POLICY_REFRESH`.
    shell::Setting {
        key: SET_KEYED_JOIN,
        name: "keyed-join",
        kind: shell::Kind::Bool,
        default: "on",
    },
    // Days after which a node's key is replaced by itself (docs/firmware/radio.md, "Key renewal").
    // `0`: only when the host asks. Read at boot and once an hour.
    shell::Setting {
        key: SET_KEY_RENEWAL,
        name: "key-renewal",
        kind: shell::Kind::Uint {
            min: 0,
            max: MAX_KEY_DAYS as u32,
        },
        default: "30",
    },
];

static GW_COMMANDS: &[shell::Entry] = &[shell::Entry::menu(
    "gateway",
    &[shell::Entry::cmd("status", shell::Args::None, cmd_status)],
)];

// Live counters for `gateway status` (shell handlers are plain fns with no app-state
// access; M0+ atomics are load/store only, which is all these need).
static STAT_ID: AtomicU32 = AtomicU32::new(0);
static STAT_NODES: AtomicU32 = AtomicU32::new(0);
static STAT_UPLINKS: AtomicU32 = AtomicU32::new(0);
static STAT_QUEUED: AtomicU32 = AtomicU32::new(0);
/// US 915 hopping evidence (FCC §15.247), refreshed every `HOP_STAT_EVERY` by the main loop:
/// channels transmitted on since boot (`u32::MAX` = not hopping), and the largest and mean
/// per-channel transmit airtime (ms) since boot.
static STAT_HOP_USED: AtomicU32 = AtomicU32::new(u32::MAX);
static STAT_HOP_MAX_MS: AtomicU32 = AtomicU32::new(0);
static STAT_HOP_MEAN_MS: AtomicU32 = AtomicU32::new(0);

fn cmd_status(ctx: &mut shell::Ctx<'_>, _args: &[&str]) -> shell::Outcome {
    let _ = write!(
        ctx,
        "gateway: {:08X}\r\nnodes: {}\r\nuplinks: {}\r\nqueued: {}\r\n",
        STAT_ID.load(Ordering::Relaxed),
        STAT_NODES.load(Ordering::Relaxed),
        STAT_UPLINKS.load(Ordering::Relaxed),
        STAT_QUEUED.load(Ordering::Relaxed),
    );
    let used = STAT_HOP_USED.load(Ordering::Relaxed);
    if used != u32::MAX {
        // Each channel is tuned for one 300 ms slot per 24 s cycle, so its occupancy in any 20 s
        // window is one slot at most; the airtime spread shows the even use (docs/firmware/radio.md).
        let _ = write!(
            ctx,
            "hopping: {} of {} channels used, airtime per channel max {} ms, mean {} ms (since boot)\r\n",
            used,
            config::FHSS_N,
            STAT_HOP_MAX_MS.load(Ordering::Relaxed),
            STAT_HOP_MEAN_MS.load(Ordering::Relaxed),
        );
    }
    shell::Outcome::ok()
}

/// How often the main loop refreshes the hopping evidence for `gateway status`.
const HOP_STAT_EVERY: Duration = Duration::from_secs(10);

// --- timing ------------------------------------------------------------------------

/// One receive slice of the main loop: short enough that management requests and the
/// stats tick stay responsive, long enough that the loop isn't spinning.
const RECV_SLICE: Duration = Duration::from_millis(250);
/// US 915, while a pairing window is open: the gateway is on the pairing carrier for this long, in
/// which a joining node asks at least once (every 0.6 s)...
const CARRIER_TURN: Duration = Duration::from_secs(1);
/// ...and then hops for this long, so that the nodes it has go on: each of their frames is sent at
/// least three times, over some slots, and two of three find the gateway.
const HOP_TURN: Duration = Duration::from_secs(2);
/// Node TX→RX turnaround before a downlink delivery (mirror of the ACK turnaround: the
/// node checks the pending flag on our ACK, then switches to RX).
const DOWNLINK_TURNAROUND: Duration = Duration::from_millis(20);
/// Downlink delivery repetitions. Deliberately low (one retry): the node listens for
/// ~1 s right after its uplink, and a longer retransmit tail would hold the
/// single-owner loop out of `recv` while a mid-response node is uplinking its next
/// shell chunk.
const DOWNLINK_REPS: u8 = 2;
/// How long the gateway goes on sending the DONE of a key renewal: as long as the node waits for it
/// (`RENEWAL_DONE_WAIT` in the node runtime).
const DONE_WAIT: Duration = Duration::from_secs(3);
/// The step of the gateway's own time, the hours it runs ([`RunHours`]): one EEPROM write each.
const HOUR: Duration = Duration::from_secs(3600);
/// US 915: how long the gateway stays on the pairing carrier after a commit, so that the new node's
/// commit uplinks (confirmed NodeInfo, retried for up to ~25 s) are ACKed, before it hops again.
const COMMIT_GRACE: Duration = Duration::from_secs(30);
/// And how long after such an uplink: long enough for the next attempt, should the ACK be lost
/// (`COMMIT_RETRY_MS` after the rest of this one), and no longer: a node that got it looks for the
/// schedule at once, for 28 s, and every other node hears no beacon meanwhile.
const COMMIT_LINGER: Duration = Duration::from_secs(5);

/// Just after a pairing committed on US 915: still on the pairing carrier, for the new node.
struct CommitGrace {
    node: u32,
    /// Back to hopping then...
    until: Instant,
    /// ...which [`COMMIT_LINGER`] never moves past this.
    latest: Instant,
}
/// Default downlink TTL when the host passes `ttl == 0`.
const DEFAULT_TTL_S: u16 = 3600;
/// How often the main loop re-reads the `keyed-join` setting, so `system settings set
/// keyed-join=off` takes effect without a reboot. Not every iteration: a KV lookup scans (and
/// CRC-checks) the active EEPROM half, a few ms of CPU on this part.
const POLICY_REFRESH: Duration = Duration::from_secs(2);

static CH: LedChannel = LedChannel::new();
/// Slow "gateway alive" heartbeat on the on-board LED.
static HEARTBEAT: Pattern = &[Step::on(30), Step::off(1970)];
/// Fast blink while the OTA pairing window is open.
static PAIRING: Pattern = &[Step::on(100), Step::off(150)];

/// RAM-only per-node link stats. Packed to 12 B/entry (16 entries = 192 B of the app
/// future); deliberately NOT persisted; per-uplink EEPROM writes would burn the part
/// (docs/firmware/storage.md). `NodeEntry.last_seen` is documented as "since gateway boot".
#[derive(Clone, Copy)]
struct LinkStat {
    addr: u32,
    /// `Instant::as_secs()` truncated; wraps after 136 years of uptime.
    seen_s: u32,
    rssi: i8,
    /// Saturating (reported as-is in the u32 wire field).
    uplinks: u16,
}

// The registry, the net peer table, and the link-stat array MUST stay the same size:
// if the registry could hold more nodes than the peer table, the boot mirror would
// silently drop the excess and those nodes' uplinks would fail CCM auth against the
// default lane: paired nodes going dead with no host-visible signal. MAX_PEERS has
// moved twice already (64→32→16); pin the coupling here, the one crate that sees both.
const _: () = assert!(registry::CAPACITY == tower::radio::net::MAX_PEERS);

// One link-stat slot per registered node (registry CAPACITY == net-layer MAX_PEERS,
// pinned above): a slot fills on a node's first uplink and frees on NodeRemove.
struct Stats([Option<LinkStat>; registry::CAPACITY]);

impl Stats {
    const fn new() -> Self {
        Self([None; registry::CAPACITY])
    }
    fn on_uplink(&mut self, addr: u32, rssi: i16) {
        let rssi = rssi.clamp(i8::MIN as i16, i8::MAX as i16) as i8;
        let now = Instant::now().as_secs() as u32;
        if let Some(s) = self.0.iter_mut().flatten().find(|s| s.addr == addr) {
            s.seen_s = now;
            s.rssi = rssi;
            s.uplinks = s.uplinks.saturating_add(1);
            return;
        }
        if let Some(slot) = self.0.iter_mut().find(|s| s.is_none()) {
            *slot = Some(LinkStat {
                addr,
                seen_s: now,
                rssi,
                uplinks: 1,
            });
        }
    }
    fn get(&self, addr: u32) -> Option<&LinkStat> {
        self.0.iter().flatten().find(|s| s.addr == addr)
    }
    fn remove(&mut self, addr: u32) {
        for s in self.0.iter_mut() {
            if matches!(s, Some(st) if st.addr == addr) {
                *s = None;
            }
        }
    }
}

/// An armed OTA pairing window (delayed `MgmtResponse`: resolves on join/expiry/cancel).
struct PairingSession {
    req_id: u16,
    /// The window's end and its precomputed X25519 ephemeral (zeroized when the session drops).
    host: PairingHost,
    /// The registered node that asked last, which the host knows of ([`RadioStat::JoinRefused`]).
    refused: Option<u32>,
}

/// The key renewals (docs/firmware/radio.md, "Key renewal"): one exchange at a time.
struct KeyRenewal {
    nodes: Renewals,
    /// This gateway's key pair of the next exchange, or of the one under way: drawn before the node is
    /// asked (0.2 s), used for one exchange.
    own: Option<Ephemeral>,
    /// The end of an exchange, on its way to the node.
    done: Option<Done>,
    /// What the age of a key is measured in, and when the present hour began.
    hours: RunHours,
    hour_began: Instant,
}

struct Done {
    node: u32,
    tag: [u8; TAG_LEN],
    until: Instant,
}

impl KeyRenewal {
    fn new(app_kv: Scoped) -> Self {
        let mut stored = [0u8; 4];
        let read = app_kv.get_bytes(APP_GATEWAY_HOURS, &mut stored);
        Self {
            nodes: Renewals::new(),
            own: None,
            done: None,
            hours: RunHours::from_stored(matches!(read, Ok(Some(4))).then_some(stored)),
            hour_began: Instant::now(),
        }
    }

    /// Put the nodes on the list whose key is as old as the `key-renewal` setting says.
    fn find_old_keys(&mut self, buckets: &EepromBuckets) {
        const DEFAULT_DAYS: u32 = 30;
        let days = read_u32_setting(buckets.kv.raw(), SET_KEY_RENEWAL, DEFAULT_DAYS);
        // Another app's record under this key (see `channel`): as if there were none.
        let every = u8::try_from(days).ok().filter(|d| *d <= MAX_KEY_DAYS);
        let every = every.unwrap_or(DEFAULT_DAYS as u8);
        let mut found = 0u32;
        for i in 0..registry::BUCKETS {
            for rec in registry::load(buckets, i).iter() {
                if key_due(rec.key_day, self.hours.day(), every) && !self.nodes.is_due(rec.addr) {
                    found += u32::from(self.nodes.request(rec.addr, is_listening(rec.flags)));
                }
            }
        }
        if found > 0 {
            info!(target: "gateway", "key renewal due for {} nodes ({} days)", found, every);
        }
    }

    /// The node an exchange is under way with: it takes nothing else meanwhile.
    fn partner(&self) -> Option<u32> {
        self.done.as_ref().map(|d| d.node).or(self.nodes.awaited())
    }

    /// The listening node to ask now.
    fn listener(&self) -> Option<u32> {
        let ready = self.own.is_some() && self.done.is_none();
        self.nodes
            .listening_due(Instant::now().as_millis())
            .filter(|_| ready)
    }

    /// Once per turn of the main loop: the hour is counted and old keys are found, an exchange that ran
    /// out of time ends, the key pair for the next is drawn, and the nodes to ask learn from their next
    /// ACK that they are to stay and listen.
    fn prepare(&mut self, net: &mut Net, queue: &Queue, buckets: &EepromBuckets) {
        if self.hour_began.elapsed() >= HOUR {
            self.hour_began += HOUR;
            // One that is not saved is counted again after a reboot: the keys live an hour longer.
            let _ = buckets.kv.set_bytes(APP_GATEWAY_HOURS, &self.hours.tick());
            self.find_old_keys(buckets);
        }
        let now_ms = Instant::now().as_millis();
        if let Some(node) = self.nodes.expired(now_ms) {
            self.own = None;
            info!(target: "gateway", "node 0x{:08x}: key renewal not answered, asked again later", node);
        }
        if self.nodes.is_empty() {
            return;
        }
        if self.own.is_none() && self.partner().is_none() {
            self.own = trng_ephemeral(true);
            if self.own.is_none() {
                self.nodes = Renewals::new(); // logged; it would fail every time
                return;
            }
        }
        let ready = self.own.is_some() && self.done.is_none();
        for (node, ask) in self.nodes.iter(now_ms) {
            net.set_pending(node, queue.count_for(node) > 0 || (ready && ask));
        }
    }

    /// Ask `node`, which listens now, for a new key.
    async fn ask(&mut self, net: &mut Net, node: u32) {
        let mut buf = [0u8; MAX_LEN];
        let Some(own) = &self.own else { return };
        let n = Message::Request { e_gw: own.public() }.encode(&mut buf);
        let result = net.send_renewal(node, &buf[..n], DOWNLINK_REPS).await;
        let now_ms = Instant::now().as_millis();
        match result {
            SendResult::Delivered => self.nodes.asked(node, now_ms),
            // No room left in the hop slot: the next one, or the node's next uplink.
            SendResult::DutyLimited if net.access() == Access::Fhss => {}
            _ => self.nodes.unreached(node, now_ms),
        }
    }

    /// The node's ANSWER: agree on the new key and save it next to the present one. Then the node may
    /// know ([`send_done`](Self::send_done)).
    fn answered(&mut self, rx: &Received, net: &mut Net, buckets: &mut EepromBuckets, gw_addr: u32) {
        let node = rx.src;
        let (e_node, tag) = match Message::parse(rx.data()) {
            Ok(Message::Answer { e_node, tag }) => (e_node, tag),
            Ok(_) => return, // SAVED: the key it came under says it (`renewed`)
            Err(e) => {
                warn!(target: "gateway", "node 0x{:08x}: key renewal message {}", node, e);
                return;
            }
        };
        if self.nodes.awaited() != Some(node) {
            return; // late: that exchange is over
        }
        self.nodes.ended(node, Instant::now().as_millis());
        let (Some(own), Some(current)) = (&self.own, net.peer_key(node)) else {
            return;
        };
        let purpose = Purpose::Renewal(&current);
        let session = key_agreement(purpose, own, e_node, Role::Gateway, node, gw_addr);
        // Dropped in place (`take` would move it out by copy, and wipe the copy).
        self.own = None;
        let Some(session) = session.filter(|s| s.verify(Role::Node, tag)) else {
            warn!(target: "gateway", "node 0x{:08x}: key renewal answer not valid", node);
            return;
        };
        if registry::set_next(buckets, node, &current, session.link_key(), self.hours.day()).is_err() {
            warn!(target: "gateway", "node 0x{:08x}: new key not saved (EEPROM), the old one stays", node);
            return;
        }
        net.next_key_saved(node, *session.link_key());
        self.done = Some(Done {
            node,
            tag: *session.tag(Role::Gateway),
            until: Instant::now() + DONE_WAIT,
        });
    }

    /// Tell the node that its new key is saved here: until it takes that, or gave up waiting. Then it
    /// saves the key and says so, and `backoff` keeps a queued downlink from meeting that.
    async fn send_done(&mut self, net: &mut Net, backoff: &mut ListenBackoff) {
        let Some(done) = &self.done else { return };
        let mut buf = [0u8; MAX_LEN];
        let n = Message::Done { tag: &done.tag }.encode(&mut buf);
        let result = net.send_renewal(done.node, &buf[..n], DOWNLINK_REPS).await;
        let now = Instant::now();
        if matches!(result, SendResult::Delivered) || now >= done.until {
            backoff.held(done.node, now.as_millis());
            self.done = None;
        }
    }

    /// If a node just proved its new key: the old one goes, from the registry and from what the
    /// EEPROM still keeps of it. Only then is the renewal over.
    async fn renewed(&mut self, net: &mut Net, buckets: &mut EepromBuckets) {
        let Some(node) = net.take_renewed() else { return };
        let Some(key) = net.peer_key(node) else { return };
        if registry::promote(buckets, node, &key, self.hours.day()).is_err() {
            // The registry may hold the old key still, and the next boot would take it. The node stays
            // in the list: its next renewal makes up for it (`registry::set_next`).
            self.nodes.ended(node, Instant::now().as_millis());
            warn!(target: "gateway", "node 0x{:08x}: old key not erased (EEPROM), asked again later", node);
            return;
        }
        buckets.kv.raw().erase_old_link_keys();
        if self.nodes.awaited() == Some(node) {
            // It took a REQUEST under the new key: that key was from an exchange this gateway restarted
            // in, and the node is in the next one already. That goes to its end, which is told: closed
            // here, the node would wait for its DONE and hear nothing else.
            return;
        }
        self.nodes.forget(node);
        self.done = self.done.take().filter(|d| d.node != node);
        info!(target: "gateway", "node 0x{:08x} has a new link key", node);
        console::radio_stat(RadioStat::KeyRenewed { node }).await;
    }
}

/// Chunked management-response sender: accumulates record bytes into ≤192-byte `data`
/// chunks, flushing as they fill (the app-driven-chunking contract of
/// [`console::mgmt_chunk`]). Record boundaries need not align with chunk boundaries;
/// the host concatenates all `data` before decoding the record stream.
struct ChunkStream {
    req_id: u16,
    chunk: u16,
    len: usize,
    // 128, not the full 192-byte chunk budget: this buffer lives across awaits (in
    // the app future); a few more chunks on a 16-node list is cheaper than the RAM.
    buf: [u8; 128],
}

impl ChunkStream {
    fn new(req_id: u16) -> Self {
        Self {
            req_id,
            chunk: 0,
            len: 0,
            buf: [0; 128],
        }
    }
    async fn push(&mut self, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if self.len == self.buf.len() {
                console::mgmt_chunk(
                    self.req_id,
                    mgmt::MGMT_OK,
                    self.chunk,
                    false,
                    &self.buf[..self.len],
                )
                .await;
                self.chunk = self.chunk.wrapping_add(1);
                self.len = 0;
            }
            let take = bytes.len().min(self.buf.len() - self.len);
            self.buf[self.len..self.len + take].copy_from_slice(&bytes[..take]);
            self.len += take;
            bytes = &bytes[take..];
        }
    }
    async fn finish(self) {
        console::mgmt_chunk(
            self.req_id,
            mgmt::MGMT_OK,
            self.chunk,
            true,
            &self.buf[..self.len],
        )
        .await;
    }
}

/// Reply with a result code and no records.
async fn respond_empty(req_id: u16, result: u8) {
    console::mgmt_chunk(req_id, result, 0, true, &[]).await;
}

/// Reply `MGMT_OK` with a single postcard record (largest single record is a
/// max-name `DeviceInfo` with its `firmware_version`, ~57 B; 96 covers every one-record reply).
async fn respond_record<T: serde::Serialize>(req_id: u16, record: &T) {
    let mut buf = [0u8; 96];
    match postcard::to_slice(record, &mut buf) {
        Ok(bytes) => {
            let n = bytes.len();
            console::mgmt_chunk(req_id, mgmt::MGMT_OK, 0, true, &buf[..n]).await;
        }
        Err(_) => respond_empty(req_id, mgmt::MGMT_STORAGE).await,
    }
}

fn read_u32_setting(kv: Nv, local: u8, default: u32) -> u32 {
    let mut b = [0u8; 4];
    match kv.scope(NS_SHELL).get_bytes(local, &mut b) {
        Ok(Some(4)) => u32::from_le_bytes(b),
        _ => default,
    }
}

fn read_bool_setting(kv: Nv, local: u8, default: bool) -> bool {
    let mut b = [0u8; 1];
    match kv.scope(NS_SHELL).get_bytes(local, &mut b) {
        Ok(Some(1)) => b[0] != 0,
        _ => default,
    }
}

fn read_band_setting(kv: Nv) -> Band {
    let mut b = [0u8; 8];
    match kv.scope(NS_SHELL).get_bytes(SET_BAND, &mut b) {
        Ok(Some(n)) if &b[..n] == b"us915" => Band::Us915,
        _ => Band::Eu868,
    }
}

/// Install every registered node into the peer table, bucket-at-a-time, and say how many. CAPACITY ==
/// MAX_PEERS is pinned above, so a refusal here is a real invariant break: a node the registry holds
/// but the radio won't decrypt for. Say so instead of going mute. A node whose key renewal was not
/// finished may have either of two keys, and goes back on the list of the nodes to renew.
///
/// Not inlined: its buckets would be room the main loop's stack frame keeps for good.
#[inline(never)]
fn install_nodes(net: &mut Net, buckets: &EepromBuckets, renewal: &mut KeyRenewal, kv: Nv) -> u32 {
    let mut node_count = 0u32;
    for i in 0..registry::BUCKETS {
        for rec in registry::load(buckets, i).iter() {
            let next = registry::next_key(buckets, rec.addr).unwrap_or_else(|_| {
                warn!(target: "gateway", "node 0x{:08x}: new key not readable (EEPROM)", rec.addr);
                None
            });
            if !net.restore_peer(rec.addr, &rec.key, next) {
                warn!(target: "gateway", "node 0x{:08x} not in the peer table, its frames will not decrypt", rec.addr);
            }
            if next.is_some() {
                renewal.nodes.request(rec.addr, is_listening(rec.flags));
            }
            node_count += 1;
        }
    }
    renewal.find_old_keys(buckets);
    // Of a key that was replaced or removed right before the power went.
    kv.erase_old_link_keys();
    node_count
}

/// Bring the radio up in the place where it stays: moved there by the main loop's own code, the 1 KB of
/// it would be room in that loop's stack frame for good (see [`Outlined`]).
async fn start_radio(
    place: &mut Option<Net>,
    radio: Spirit1,
    kv: Nv,
    cfg: NetConfig,
) -> Result<(), RadioError> {
    *place = Some(Net::new(radio, kv, cfg).await?);
    Ok(())
}

async fn run(b: Board) {
    // Hardware safety net: a hung gateway takes the whole network down; reset it rather than
    // waiting for someone to notice. 26 s is the longest nominal timeout (embassy's 32 kHz LSI
    // arithmetic); the real one is ~15 s to ~32 s across the LSI's datasheet spread, and the
    // feeder pets at half the short end (~7.4 s; see `watchdog`). Liveness-
    // gated on the main loop below: the feeder task alone only proves the executor runs,
    // and the 2026-07-13 wedge (main loop parked on console backpressure after a lost
    // TC flag; LED blinking, IWDG fed, gateway deaf) sailed right past an ungated feeder.
    // 10 s comfortably exceeds the longest legitimate stretch between two check-ins; a loop
    // older than that is gone, not busy. The loop checks in at its top, after the management
    // requests and after each pairing slice, so no stretch stacks two long steps: the requests
    // (two at most: a synchronous EEPROM compaction, ~5.2 s worst case, plus a PairingOpen's
    // ~0.2 s ephemeral: ~5.5 s), one pairing slice (1 s + a handshake that started inside it,
    // ~1.0 s, + the next ephemeral, ~0.2 s: ~2.3 s, see `Net::open_pairing`), the pairing commit
    // (a registry write that may absorb that compaction: ~5.5 s), a receive slice with a
    // downlink retry tail (~1 s, or the compaction again). One iteration used to chain the
    // ephemeral, a slice overrun and the commit's compaction past 10 s.
    watchdog::enable(b.iwdg, b.spawner, Duration::from_secs(26));
    watchdog::require_checkin(Duration::from_secs(10));

    let led = led::init(
        b.spawner,
        Output::new(b.led, Level::Low, Speed::Low),
        &CH,
        Polarity::ActiveHigh,
    );
    led.set_background(Some(HEARTBEAT));

    let kv = b.kv;
    let app_kv = kv.scope(NS_APP);
    let mut buckets = EepromBuckets {
        kv: app_kv,
        writable: true,
    };

    // The gateway's own radio address = the `addr` base setting (pinned or
    // UID-derived); set it with `system settings set addr` (e.g. `addr=random`).
    let addr = shell::radio_addr(kv);
    STAT_ID.store(addr, Ordering::Relaxed);
    // Registry format guard: buckets stamped with another marker were written with another
    // record layout (firmware from another checkout). Refuse them instead of mis-decoding them
    // as empty and stamping the marker back, which would silently discard every pairing. An
    // unset marker (a fresh store, or a board that was a node so far) is stamped, once: the
    // marker is NOT rewritten on every boot when it is already there (tower-kv appends a record
    // per write, identical value or not). Nothing is migrated.
    let mut fmt = [0u8; 1];
    let foreign_format = match app_kv.get_bytes(KEY_FORMAT, &mut fmt) {
        Ok(Some(1)) => fmt[0] != registry::FORMAT,
        Ok(_) => {
            let _ = app_kv.set_bytes(KEY_FORMAT, &[registry::FORMAT]);
            false
        }
        Err(_) => false, // unreadable: write nothing now
    };
    if foreign_format {
        log::error!(
            target: "gateway",
            "registry format {} unknown: left as is, node changes refused (reflash)",
            registry::FORMAT
        );
        buckets.writable = false;
    }

    let band = read_band_setting(kv);
    // Range-checked here too: the shell checks a value only when it is written, and the data
    // EEPROM survives a reflash, so this key may hold another app's record (the push button
    // keeps `accel` there: "high" read back as channel 104, ~889 MHz, outside the EU band,
    // and `Describe` would have handed it to every cable-paired node).
    let channel = match read_u32_setting(kv, SET_CHANNEL, 0) {
        c if c <= u32::from(config::MAX_CHANNEL) => c as u8,
        c => {
            log::warn!(target: "gateway", "channel setting out of range ({c}), using channel 0");
            0
        }
    };
    let mut stats_period_ms = read_u32_setting(kv, SET_STATS_PERIOD, 500);

    let radio = Spirit1::new(
        b.radio_spi,
        b.radio_sck,
        b.radio_mosi,
        b.radio_miso,
        b.radio_cs,
        b.radio_sdn,
        b.radio_irq,
    );
    let mut place = None;
    let started = Outlined(start_radio(
        &mut place,
        radio,
        kv,
        NetConfig {
            addr,
            // Public, address-derived (`gateway_network_key`): it opens no data frame (registered
            // peers only, below) and seals only the US 915 hop beacons.
            key: gateway_network_key(addr),
            band,
            channel,
            // Registered nodes, or this board's own pairing from its time as a node, mean this
            // store held a TX watermark before: if it is gone now, fail closed rather than
            // restart the counter under their keys. A registry in another format holds node keys
            // too, even though it reads as empty here (`writable` off).
            keys_stored: foreign_format || storage::radio_keys_stored(kv),
        },
    ))
    .await;
    let net = match (started, &mut place) {
        (Ok(()), Some(net)) => net,
        (started, _) => {
            let e = started.err().unwrap_or(RadioError::Timeout);
            log::error!(target: "gateway", "radio init failed ({e}), gateway down");
            // Park, still checking in: the watchdog's liveness gate is armed, and a reset would
            // only boot into the same failure every ~30 s, each boot filing a crash record that
            // blames a hang. The console stays up for a diagnosis.
            loop {
                watchdog::checkin();
                Timer::after(Duration::from_secs(5)).await;
            }
        }
    };
    // Registered peers only: a frame from any address not in the peer table (never paired, or
    // removed) is dropped on its clear header: no CCM, no ACK, no uplink to the host, no
    // default-lane EEPROM writes. See `gateway_network_key` for why this is not optional.
    net.set_default_lane(false);
    // A downlink's retry has to land while the node still listens after its uplink.
    net.set_retry_spread(RetrySpread::Quick);
    net.set_keyed_join(read_bool_setting(kv, SET_KEYED_JOIN, true));

    let mut renewal = KeyRenewal::new(app_kv);
    let node_count = if foreign_format {
        0 // (those buckets must not be interpreted)
    } else {
        install_nodes(net, &buckets, &mut renewal, kv)
    };
    STAT_NODES.store(node_count, Ordering::Relaxed);

    info!(
        target: "gateway",
        "0x{:08x} ready: {} nodes, band {}, channel {}",
        addr,
        node_count,
        match band { Band::Eu868 => "eu868", Band::Us915 => "us915" },
        channel
    );

    // US 915 runs FCC §15.247 frequency hopping as the hop master; the `channel` setting does
    // not apply there (the schedule covers all 80 channels).
    let hopping = band == Band::Us915;
    if hopping {
        if let Err(e) = net.enable_fhss(FhssRole::Master, FhssConfig::default()).await {
            log::error!(target: "gateway", "hopping failed to start ({e}), gateway down");
            loop {
                watchdog::checkin();
                Timer::after(Duration::from_secs(5)).await;
            }
        }
        info!(target: "gateway", "hopping over {} channels (us915, FCC 15.247)", config::FHSS_N);
    }
    // Off the hop schedule for a pairing window (and the commit grace after it): see the radio
    // branch below.
    let mut parked = false;
    let mut grace: Option<CommitGrace> = None;
    // In a pairing window while hopping: on the schedule until then, then on the pairing carrier.
    let mut hop_until = Instant::now();
    let mut last_hop_stat = Instant::now();

    let mut queue = Queue::new();
    let mut listen_backoff = ListenBackoff::new();
    let mut stats = Stats::new();
    let mut pairing: Option<PairingSession> = None;
    let mut last_stat = Instant::now();
    let mut last_policy = Instant::now();

    loop {
        // 0. Liveness check-in (see the watchdog arming above): every await in this loop
        //    is bounded, so a stale check-in means parked-forever, and the IWDG resets us.
        watchdog::checkin();
        if last_policy.elapsed() >= POLICY_REFRESH {
            last_policy = Instant::now();
            net.set_keyed_join(read_bool_setting(kv, SET_KEYED_JOIN, true));
        }

        // 1. Serve management requests (host → gateway), but at most two per loop
        //    iteration, so a host polling faster than the response-transmit time can't
        //    starve the radio recv slice below (depth-1 channel: a dropped burst is
        //    just retried by the host anyway).
        for _ in 0..2 {
            let Some(frame) = console::mgmt_try_next() else {
                break;
            };
            let Ok((MsgType::MgmtRequest, _seq, payload)) = decode_frame(&frame) else {
                continue;
            };
            let Ok(req) = postcard::from_bytes::<MgmtRequest>(payload) else {
                continue;
            };
            Outlined(handle_mgmt(
                req,
                net,
                &mut buckets,
                &mut queue,
                &mut stats,
                &mut renewal,
                &mut pairing,
                &mut stats_period_ms,
                addr,
                band,
                channel,
                &led,
            ))
            .await;
        }
        // A second check-in: the requests above (a PairingOpen's ephemeral, an EEPROM compaction
        // inside a registry write) and the pairing slice below must not add up in one stretch.
        watchdog::checkin();

        renewal.prepare(net, &queue, &buckets);
        let now_ms = Instant::now().as_millis();

        // 2. Radio: one slice, of a pairing window (explicit and short-lived) or of receiving. Either
        //    may hear a registered node's uplink, which is served below.
        let now = Instant::now();
        let in_grace = grace.as_ref().is_some_and(|g| now < g.until);
        let received = if let Some(sess) = pairing
            .as_mut()
            .filter(|sess| now >= hop_until || now >= sess.host.window_end())
        {
            if hopping && !parked {
                // US 915: OTA pairing is a fixed-channel exchange, so it runs off the hop schedule,
                // on the rendezvous carrier (915.0 MHz) at FCC §15.249 power, which needs no
                // hopping. In turns with the schedule, where the other nodes are (`HOP_TURN`).
                let _ = net.fhss_suspend(Band::Us915).await;
                let _ = net.set_tx_power(config::PA_INDEX_LOW).await;
                parked = true;
            }
            if registry::count(&buckets) >= registry::CAPACITY {
                // The registry filled while the window was open (a concurrent cable
                // NodeAdd): close early instead of letting a node complete the JOIN,
                // persist its side, and then be refused, half-paired and unreachable.
                respond_empty(sess.req_id, mgmt::MGMT_FULL).await;
                led.set_background(Some(HEARTBEAT));
                pairing = None;
                None
            } else if now >= sess.host.window_end() {
                respond_empty(sess.req_id, mgmt::MGMT_TIMEOUT).await;
                led.set_background(Some(HEARTBEAT));
                pairing = None;
                None
            } else {
                // `open_pairing` never answers a JOIN_REQ for an already-registered (or reserved,
                // or our own) address; OTA pairing only adds NEW nodes (docs/firmware/gateway.md). Nor one
                // whose handshake would end after the window (`HOST_HANDSHAKE_TIME`), so a node is
                // never committed after the host was told the window expired. One call stops
                // listening at the slice's end but finishes a handshake it started (see the
                // watchdog arming above).
                let slice = if hopping { CARRIER_TURN } else { RECV_SLICE };
                let heard = net.open_pairing(&mut sess.host, slice).await;
                // Checked in again before the commit: its registry write may absorb a synchronous
                // EEPROM compaction (~5.2 s), which must not stack on the slice.
                watchdog::checkin();
                // The node that paired just before this window was opened (nodes added in a row) may
                // still be on the carrier, waiting for the ACK that decides its pairing.
                if hopping && !in_grace {
                    hop_until = Instant::now() + HOP_TURN;
                }
                match heard {
                    Some(WindowHeard::Uplink(rx)) => Some(rx),
                    Some(WindowHeard::AlreadyPaired(node)) => {
                        // It asks every 0.6 s; the host hears of it once.
                        if sess.refused.replace(node) != Some(node) {
                            console::radio_stat(RadioStat::JoinRefused { node }).await;
                        }
                        None
                    }
                    Some(WindowHeard::Paired(peer)) => {
                        let req_id = sess.req_id;
                        // The window closes on the first commit, so this node's commit uplinks (it
                        // keeps the key provisional until one is ACKed, docs/firmware/radio.md) reach
                        // the receive slices from the next iteration on.
                        led.set_background(Some(HEARTBEAT));
                        pairing = None;
                        let node = peer.addr;
                        Outlined(commit_pairing(
                            peer,
                            req_id,
                            net,
                            &mut buckets,
                            renewal.hours.day(),
                        ))
                        .await;
                        hop_until = Instant::now();
                        if hopping {
                            let until = hop_until + COMMIT_GRACE;
                            grace = Some(CommitGrace {
                                node,
                                until,
                                latest: until,
                            });
                        }
                        None
                    }
                    None => None,
                }
            }
        } else if in_grace {
            // US 915, just after a pairing committed: the new node's commit uplinks still need their
            // ACK, here, on the same fixed carrier at the same low power.
            net.recv(RECV_SLICE).await
        } else if hopping {
            if parked {
                // Back to hopping, on the clock that ran on meanwhile: nodes that slept
                // meanwhile still find the schedule by prediction.
                let _ = net.set_tx_power(config::PA_INDEX_FULL).await;
                net.fhss_resume();
                parked = false;
                grace = None;
            }
            // 3. One hop slot (FCC §15.247): beacon at the boundary, then listen on the slot's
            //    channel; an uplink is ACKed inside and a queued downlink follows in the slot.
            //    3b on the schedule: a listening node follows it all the time, so its queued
            //    downlink goes out in this slot, on this slot's channel (never a fixed one: the
            //    frames spread over the channels as their slots do). The gateway then listens
            //    only until the slot's send time; an uplink heard first has the slot, and the
            //    downlink the next one (`Net::fhss_master_slot`).
            //    A key renewal's messages to a node that listens go the same way.
            let listener = listener_due(&queue, &mut listen_backoff, &renewal);
            let to_ask = renewal.listener();
            let to_send = renewal.done.is_some() || listener.is_some() || to_ask.is_some();
            let slot = net.fhss_master_slot(to_send).await;
            if let Some(slot) = &slot
                && slot.received.is_none()
            {
                if renewal.done.is_some() {
                    renewal.send_done(net, &mut listen_backoff).await;
                } else if let Some(node) = listener {
                    deliver_listening(net, &mut queue, &mut listen_backoff, node, now_ms).await;
                } else if let Some(node) = to_ask {
                    renewal.ask(net, node).await;
                }
            }
            slot.and_then(|slot| slot.received)
        } else {
            net.recv(RECV_SLICE).await
        };
        // 3. One authenticated uplink.
        if let Some(rx) = received {
            if let Some(g) = grace.as_mut().filter(|g| rx.src == g.node) {
                g.until = g.latest.min(Instant::now() + COMMIT_LINGER);
            }
            on_uplink(
                &rx,
                net,
                &mut buckets,
                &mut stats,
                &mut queue,
                &mut renewal,
                now_ms,
            )
            .await;
            listen_backoff.clear(rx.src);
        }
        // 3b. A listening node (taf, its registry flag says not sleeping) keeps its receiver on:
        //     its queued downlink goes out now, not after its next uplink (hopping: in the slot,
        //     above). A node that did not take its downlink waits before the next attempt, longer
        //     per miss, and the next listening node that is due goes first
        //     (`tower_gateway::listen`): an absent node can neither hold up the others' commands
        //     nor keep the radio out of receive.
        if !hopping {
            if renewal.done.is_some() {
                renewal.send_done(net, &mut listen_backoff).await;
            } else if let Some(node) = listener_due(&queue, &mut listen_backoff, &renewal) {
                deliver_listening(net, &mut queue, &mut listen_backoff, node, now_ms).await;
            } else if let Some(node) = renewal.listener() {
                renewal.ask(net, node).await;
            }
        }
        // A node that took a frame under its new key proved it, like one that sent one.
        renewal.renewed(net, &mut buckets).await;

        // A registered node's keyed join (E4) was answered inside recv(): nothing to
        // install (its key and lane already are), just say so.
        if let Some(node_addr) = net.take_keyed_join() {
            info!(target: "gateway", "node 0x{:08x} joined (keyed)", node_addr);
        }

        if hopping && last_hop_stat.elapsed() >= HOP_STAT_EVERY {
            last_hop_stat = Instant::now();
            let (mut used, mut max, mut sum) = (0u32, 0u32, 0u32);
            for ch in 0..config::FHSS_N {
                let ms = net.fhss_channel_airtime_ms(ch);
                used += u32::from(ms > 0);
                max = max.max(ms);
                sum += ms;
            }
            STAT_HOP_USED.store(used, Ordering::Relaxed);
            STAT_HOP_MAX_MS.store(max, Ordering::Relaxed);
            STAT_HOP_MEAN_MS.store(sum / u32::from(config::FHSS_N), Ordering::Relaxed);
        }

        // 4. Housekeeping: TTL expiry (reported as TX_EXPIRED) + the ambient-RSSI tick.
        let mut expired: heapless::Vec<(u16, u32), { tower_gateway::queue::QUEUE_CAP }> =
            heapless::Vec::new();
        queue.expire(now_ms, |id, node| {
            let _ = expired.push((id, node));
        });
        for &(id, node) in expired.iter() {
            console::radio_stat(RadioStat::Tx {
                dest: node,
                item: id,
                outcome: mgmt::TX_EXPIRED,
                ack_rssi: None,
            })
            .await;
            net.set_pending(node, queue.count_for(node) > 0);
        }
        if !expired.is_empty() {
            STAT_QUEUED.store(queue.len() as u32, Ordering::Relaxed);
        }

        // Ambient channel RSSI: the sample is a free by-product of the recv slices: each idle
        // RX timeout latches the channel level as it SABORTs (`Net::take_idle_rssi`). The old
        // `rssi_sample()` here opened its own ~20 ms RX window (flushing the FIFO) and then left
        // the radio READY across the console write: every 500 ms the gateway went deaf long
        // enough to cost ~8-14 % of first-attempt uplinks. No fresh idle sample yet (the slices
        // kept catching frames) → nothing to report; retry next iteration.
        if stats_period_ms > 0
            && last_stat.elapsed() >= Duration::from_millis(stats_period_ms as u64)
            && let Some(rssi) = net.take_idle_rssi()
        {
            last_stat = Instant::now();
            // Hopping, the sample is from the slot just listened on: its hop channel (0..80).
            let channel = if hopping {
                net.fhss_current_channel()
            } else {
                channel
            };
            console::radio_stat(RadioStat::Channel { channel, rssi }).await;
        }
    }
}

/// One authenticated uplink: account it, forward it to the host verbatim, then deliver a queued
/// downlink into the node's post-uplink RX window. Hopping, that window is the rest of the uplink's
/// slot (the node listens on that slot's channel; one attempt, `fhss_send` refuses it if the slot
/// has no room left), else the duty-mode window with `DOWNLINK_REPS`.
///
/// A message of a key renewal is this gateway's own: it is handled here and the host does not see it.
async fn on_uplink(
    rx: &Received,
    net: &mut Net,
    buckets: &mut EepromBuckets,
    stats: &mut Stats,
    queue: &mut Queue,
    renewal: &mut KeyRenewal,
    now_ms: u64,
) {
    stats.on_uplink(rx.src, rx.rssi);
    if rx.renewal {
        let gw_addr = STAT_ID.load(Ordering::Relaxed);
        renewal.answered(rx, net, buckets, gw_addr);
        if renewal.partner() == Some(rx.src) {
            return; // it waits for DONE, which the main loop sends next, and for nothing else
        }
    }
    STAT_UPLINKS.store(
        STAT_UPLINKS.load(Ordering::Relaxed).wrapping_add(1),
        Ordering::Relaxed,
    );
    if !rx.renewal {
        console::uplink(rx.src, rx.counter, rx.rssi, rx.lqi, rx.data()).await;
    }

    let ask = renewal.nodes.heard(rx.src, now_ms) && renewal.done.is_none();
    if queue.peek_for(rx.src, now_ms).is_some() {
        Timer::after(DOWNLINK_TURNAROUND).await;
        let _ = deliver(net, queue, rx.src, now_ms).await;
    } else if ask {
        // The ACK of this uplink told the node to stay (`KeyRenewal::prepare`).
        Timer::after(DOWNLINK_TURNAROUND).await;
        renewal.ask(net, rx.src).await;
    }
    net.set_pending(rx.src, queue.count_for(rx.src) > 0);
    STAT_QUEUED.store(queue.len() as u32, Ordering::Relaxed);
}

/// Send `node` its oldest queued downlink: hopping, in the current slot (one attempt), else in duty
/// mode with `DOWNLINK_REPS`. Reports the outcome to the host; pops the item on delivery. The send's
/// result, or `None` when nothing is queued for `node`.
async fn deliver(net: &mut Net, queue: &mut Queue, node: u32, now_ms: u64) -> Option<SendResult> {
    let item = queue.peek_for(node, now_ms)?;
    let (item_id, mut data, len) = (item.id, [0u8; 74], item.data().len());
    data[..len].copy_from_slice(item.data());
    let result = if net.access() == Access::Fhss {
        net.fhss_send(node, &data[..len], true).await
    } else {
        net.send(node, &data[..len], true, DOWNLINK_REPS).await
    };
    let outcome = match result {
        SendResult::Delivered => {
            queue.pop(item_id);
            mgmt::TX_DELIVERED
        }
        SendResult::NotDelivered => mgmt::TX_NOT_DELIVERED,
        SendResult::Busy => mgmt::TX_BUSY,
        SendResult::DutyLimited => mgmt::TX_DUTY_LIMITED,
        _ => mgmt::TX_ERROR,
    };
    console::radio_stat(RadioStat::Tx {
        dest: node,
        item: item_id,
        outcome,
        ack_rssi: net.last_ack().map(|m| m.rssi),
    })
    .await;
    net.set_pending(node, queue.count_for(node) > 0);
    STAT_QUEUED.store(queue.len() as u32, Ordering::Relaxed);
    Some(result)
}

/// The listening node whose queued downlink goes out now, if any: one whose pause after a miss
/// is over. The class is read from the queue's items, marked when they were queued
/// (`Queue::set_listening`), not from the registry: that is an EEPROM lookup of a few ms per item,
/// on every turn of the loop, and a hop master has about 40 ms between two slots.
///
/// A node in the middle of a key renewal is left alone until that is over.
fn listener_due(queue: &Queue, backoff: &mut ListenBackoff, renewal: &KeyRenewal) -> Option<u32> {
    // Forget the pauses of nodes with nothing queued, also once the queue is empty: a new
    // command for such a node goes out at once, not after a pause its old one earned.
    backoff.retain(|addr| queue.count_for(addr) > 0);
    let now = Instant::now().as_millis();
    queue.listening_due(|addr| backoff.due(addr, now) && renewal.partner() != Some(addr))
}

/// Whether a registry record's flags are a listening node's.
fn is_listening(flags: u8) -> bool {
    flags & mgmt::NODE_FLAG_SLEEPING == 0
}

/// Send listening node `node` its oldest queued downlink now, and note the outcome for its next
/// attempt (`tower_gateway::listen`).
async fn deliver_listening(
    net: &mut Net,
    queue: &mut Queue,
    backoff: &mut ListenBackoff,
    node: u32,
    now_ms: u64,
) {
    let hopping = net.access() == Access::Fhss;
    let now = Instant::now().as_millis();
    match deliver(net, queue, node, now_ms).await {
        Some(SendResult::Delivered) => backoff.clear(node),
        // Hopping, a slot carries one transmission: the attempt goes on in the next slot.
        Some(SendResult::NotDelivered) if hopping => backoff.slot_missed(node, now),
        Some(SendResult::NotDelivered) => backoff.missed(node, now),
        // Hopping, this is `fhss_send` finding no room left in the slot (a foreign frame kept
        // the receiver past the send time): the next slot has it.
        Some(SendResult::DutyLimited) if hopping => {}
        // Not transmitted (the duty budget, a busy channel): nothing learnt about the node, so
        // no miss, but no attempt again at once either.
        Some(_) => backoff.held(node, now),
        None => {}
    }
}

/// Commit a joined node: persist it (UNNAMED: the host auto-names from the first
/// `NodeInfo` uplink via `NodeUpdate`, keeping this firmware payload-agnostic), install
/// the peer, and resolve the delayed `PairingOpen` response with the node's address. Insert-only
/// (`registry::add_new`): an OTA join must never overwrite a registered node's key (the net
/// layer already refuses such a JOIN_REQ; this is the registry-side backstop). On a refusal the
/// node's commit uplinks go unanswered and it discards the key (its commit round), so neither
/// end is left half-paired.
async fn commit_pairing(
    peer: PairedPeer,
    req_id: u16,
    net: &mut Net,
    buckets: &mut EepromBuckets,
    today: u8,
) {
    let node_addr = peer.addr;
    let rec = NodeRecord {
        addr: node_addr,
        key: peer.key,
        key_day: today,
        // Sleeping until its `NodeInfo` says otherwise (the host clears the flag for a listening
        // node): the safe default, a downlink waits for an uplink instead of going out to a node
        // that may be asleep.
        flags: mgmt::NODE_FLAG_UNNAMED | mgmt::NODE_FLAG_SLEEPING,
        // Unknown until the host reads the node's `NodeInfo` and stores its kind.
        kind: props::KIND_UNKNOWN,
        name: heapless::String::new(),
    };
    match registry::add_new(buckets, &rec) {
        Ok(()) => {
            if !net.add_peer(node_addr, &peer.key) {
                warn!(target: "gateway", "node 0x{:08x} not in the peer table, its frames will not decrypt", node_addr);
            }
            STAT_NODES.store(registry::count(buckets) as u32, Ordering::Relaxed);
            info!(target: "gateway", "node 0x{:08x} paired", node_addr);
            respond_record(req_id, &Paired { addr: node_addr }).await;
        }
        Err(RegistryError::Exists) => {
            warn!(target: "gateway", "pairing: node 0x{:08x} already registered, remove it to re-pair", node_addr);
            respond_empty(req_id, mgmt::MGMT_BAD_ARG).await;
        }
        Err(RegistryError::Full) => respond_empty(req_id, mgmt::MGMT_FULL).await,
        Err(_) => respond_empty(req_id, mgmt::MGMT_STORAGE).await,
    }
}

#[allow(clippy::too_many_arguments)] // the single-owner loop hands its whole state down once
async fn handle_mgmt(
    req: MgmtRequest<'_>,
    net: &mut Net,
    buckets: &mut EepromBuckets,
    queue: &mut Queue,
    stats: &mut Stats,
    renewal: &mut KeyRenewal,
    pairing: &mut Option<PairingSession>,
    stats_period_ms: &mut u32,
    addr: u32,
    band: Band,
    channel: u8,
    led: &led::Led,
) {
    let req_id = req.req_id;
    let now_ms = Instant::now().as_millis();
    let gw_addr = addr; // the arms below destructure their own `addr`
    // Under the registry format guard nothing may join: a node could not be committed (the
    // buckets refuse every write) and would be left half-paired.
    if !buckets.writable && matches!(req.op, MgmtOp::NodeAdd { .. } | MgmtOp::PairingOpen { .. }) {
        warn!(target: "gateway", "node change refused: registry of another format");
        respond_empty(req_id, mgmt::MGMT_STORAGE).await;
        return;
    }
    match req.op {
        MgmtOp::Describe => {
            let name = console::firmware_name();
            respond_record(
                req_id,
                &DeviceInfo {
                    role: DeviceRole::Gateway,
                    addr,
                    band: match band {
                        Band::Eu868 => mgmt::BAND_EU868,
                        Band::Us915 => mgmt::BAND_US915,
                    },
                    channel,
                    node_capacity: registry::CAPACITY as u8,
                    node_count: registry::count(buckets) as u8,
                    provisioned: true,
                    gw_addr: addr,
                    firmware_name: name.as_str(),
                    // The same version the boot `Hello` carries, so a host that attached after
                    // boot (missed the Hello) still shows it.
                    firmware_version: console::firmware_version(),
                },
            )
            .await;
        }
        MgmtOp::NodeList => {
            let now_s = Instant::now().as_secs() as u32;
            let mut stream = ChunkStream::new(req_id);
            for i in 0..registry::BUCKETS {
                // Encode one bucket's entries into a staging buffer synchronously, so
                // the ~270 B bucket local lives on the stack, not across the await.
                let mut staged: heapless::Vec<u8, 256> = heapless::Vec::new();
                for rec in registry::load(buckets, i).iter() {
                    let st = stats.get(rec.addr);
                    let entry = NodeEntry {
                        addr: rec.addr,
                        name: rec.name.as_str(),
                        flags: rec.flags,
                        kind: rec.kind,
                        last_seen: st
                            .map(|s| now_s.saturating_sub(s.seen_s))
                            .unwrap_or(mgmt::LAST_SEEN_NEVER),
                        rssi: st.map(|s| s.rssi).unwrap_or(mgmt::RSSI_NONE),
                        uplinks: st.map(|s| s.uplinks as u32).unwrap_or(0),
                        queued: queue.count_for(rec.addr) as u8,
                        renewing: renewal.nodes.is_due(rec.addr),
                    };
                    let mut scratch = [0u8; 64];
                    if let Ok(bytes) = postcard::to_slice(&entry, &mut scratch) {
                        let _ = staged.extend_from_slice(bytes); // 6 × ≤36 B fits 256
                    }
                }
                stream.push(&staged).await;
            }
            stream.finish().await;
        }
        MgmtOp::NodeAdd {
            addr,
            key,
            name,
            flags,
            tx_floor,
            rx_floor,
        } => {
            // Same address rules as OTA pairing and `Net::add_peer`: not reserved (0 /
            // broadcast) and not the gateway's own address (a node sharing it would collide CCM
            // nonces under its key). A cable NodeAdd MAY overwrite an existing node; it is an
            // authenticated host action (re-provision), unlike an OTA join. A `tx_floor` of
            // `u32::MAX` is a key whose counter history is unknown (its gateway lost its
            // watermark): it cannot move safely, the node must be re-keyed.
            if !peer_addr_valid(addr, gw_addr) || name.len() > mgmt::MAX_NODE_NAME || tx_floor == u32::MAX {
                respond_empty(req_id, mgmt::MGMT_BAD_ARG).await;
                return;
            }
            // The key's counter history FIRST, durably, before the key is stored or used: our TX
            // counter is per device and the nonce is `src ‖ counter ‖ …`, so a key some gateway
            // at this address already used (this one, before its store was wiped and the
            // registry re-imported) would otherwise repeat its old nonces from counter 1. A fresh
            // key carries 0 (nothing to do). Refused if the raise cannot be made durable.
            if !net.raise_tx_floor(tx_floor) {
                warn!(target: "gateway", "node 0x{:08x} not added: TX counter floor {} not saved", addr, tx_floor);
                respond_empty(req_id, mgmt::MGMT_STORAGE).await;
                return;
            }
            let mut n: heapless::String<{ registry::MAX_NAME }> = heapless::String::new();
            let _ = n.push_str(name); // fits: checked above
            match registry::add(
                buckets,
                &NodeRecord {
                    addr,
                    key,
                    // A key moved from another gateway may be older: nobody here knows.
                    key_day: renewal.hours.day(),
                    flags,
                    // A re-provisioned board may run another app: the host stores the kind again
                    // from its `NodeInfo`.
                    kind: props::KIND_UNKNOWN,
                    name: n,
                },
            ) {
                Ok(()) => {
                    if net.peer_key(addr) != Some(key) {
                        renewal.nodes.forget(addr); // of the key before
                    }
                    if !net.add_peer(addr, &key) {
                        warn!(target: "gateway", "node 0x{:08x} not in the peer table, its frames will not decrypt", addr);
                    }
                    buckets.kv.raw().erase_old_link_keys();
                    queue.set_listening(addr, is_listening(flags));
                    // A moved key's replay lane resumes where its old gateway left it, so the
                    // node's recorded frames do not replay into this one (0 = nothing to do).
                    let _ = net.raise_peer_floor(addr, rx_floor);
                    STAT_NODES.store(registry::count(buckets) as u32, Ordering::Relaxed);
                    info!(target: "gateway", "node 0x{:08x} added ({})", addr, name);
                    respond_empty(req_id, mgmt::MGMT_OK).await;
                }
                Err(RegistryError::Full) => respond_empty(req_id, mgmt::MGMT_FULL).await,
                Err(_) => respond_empty(req_id, mgmt::MGMT_STORAGE).await,
            }
        }
        MgmtOp::NodeRemove { addr } => match registry::remove(buckets, addr) {
            Ok(()) => {
                net.remove_peer(addr);
                renewal.nodes.forget(addr);
                buckets.kv.raw().erase_old_link_keys();
                queue.drop_node(addr);
                stats.remove(addr);
                STAT_NODES.store(registry::count(buckets) as u32, Ordering::Relaxed);
                STAT_QUEUED.store(queue.len() as u32, Ordering::Relaxed);
                info!(target: "gateway", "node 0x{:08x} removed", addr);
                respond_empty(req_id, mgmt::MGMT_OK).await;
            }
            Err(RegistryError::NotFound) => respond_empty(req_id, mgmt::MGMT_NOT_FOUND).await,
            Err(_) => respond_empty(req_id, mgmt::MGMT_STORAGE).await,
        },
        MgmtOp::NodeUpdate {
            addr,
            name,
            flags,
            kind,
        } => {
            if name.is_some_and(|n| n.len() > mgmt::MAX_NODE_NAME) {
                respond_empty(req_id, mgmt::MGMT_BAD_ARG).await;
                return;
            }
            match registry::update(buckets, addr, name, flags, kind) {
                Ok(()) => {
                    // The node's class may have changed (the host learnt it from the node's
                    // `NodeInfo`): what is queued for it follows.
                    if let Some(flags) = flags {
                        queue.set_listening(addr, is_listening(flags));
                        renewal.nodes.set_listening(addr, is_listening(flags));
                    }
                    respond_empty(req_id, mgmt::MGMT_OK).await
                }
                Err(RegistryError::NotFound) => respond_empty(req_id, mgmt::MGMT_NOT_FOUND).await,
                Err(RegistryError::BadName) => respond_empty(req_id, mgmt::MGMT_BAD_ARG).await,
                Err(_) => respond_empty(req_id, mgmt::MGMT_STORAGE).await,
            }
        }
        // With a renewal unfinished the node has one of two keys, and which one it will tell with its
        // next uplink: neither is good to take to another gateway.
        // Not while the key is being replaced: from the REQUEST until the node proved the new one.
        MgmtOp::NodeRevealKey { addr }
            if renewal.partner() == Some(addr) || registry::next_key(buckets, addr) != Ok(None) =>
        {
            respond_empty(req_id, mgmt::MGMT_BUSY).await;
        }
        MgmtOp::NodeRevealKey { addr } => match registry::find(buckets, addr) {
            // The one deliberate key-disclosure path (host asked explicitly; keys are
            // otherwise never emitted on any interface). With the counter history that must
            // travel with the key: our TX floor (above everything we sent, under any key) and
            // the node's last-seen, for a `NodeAdd` elsewhere (docs/firmware/gateway.md).
            Some(rec) => {
                let record = NodeKey {
                    addr,
                    key: rec.key,
                    tx_floor: net.tx_floor(),
                    rx_floor: net.peer_last_seen(addr).unwrap_or(0),
                };
                respond_record(req_id, &record).await
            }
            None => respond_empty(req_id, mgmt::MGMT_NOT_FOUND).await,
        },
        // On the list; it is done when the node is heard and answers.
        MgmtOp::NodeRenewKey { addr } => {
            let result = match registry::find(buckets, addr) {
                None => mgmt::MGMT_NOT_FOUND,
                Some(rec) if renewal.nodes.request(addr, is_listening(rec.flags)) => mgmt::MGMT_OK,
                Some(_) => mgmt::MGMT_FULL,
            };
            respond_empty(req_id, result).await;
        }
        // No key in the request: the link key comes from the X25519 key agreement (docs/firmware/radio.md).
        MgmtOp::PairingOpen { window } => {
            if pairing.is_some() {
                respond_empty(req_id, mgmt::MGMT_BUSY).await;
                return;
            }
            if window == 0 {
                respond_empty(req_id, mgmt::MGMT_BAD_ARG).await;
                return;
            }
            if registry::count(buckets) >= registry::CAPACITY {
                respond_empty(req_id, mgmt::MGMT_FULL).await;
                return;
            }
            // The window's first ephemeral (one X25519 scalar multiplication, ~0.2 s): done now,
            // so answering a JOIN_REQ costs only the shared secret. The window's end is fixed
            // before it, so the window closes `window` after this request, as the host counts.
            // No TRNG, no pairing: an ephemeral from the software fallback would be guessable
            // (logged by the net layer).
            let Some(host) = PairingHost::prepare(Duration::from_secs(window as u64)) else {
                respond_empty(req_id, mgmt::MGMT_UNSUPPORTED).await;
                return;
            };
            info!(target: "gateway", "pairing window open, {} s", window);
            led.set_background(Some(PAIRING));
            *pairing = Some(PairingSession {
                req_id,
                host,
                refused: None,
            });
            // The response is DELAYED: it resolves when the window does.
        }
        MgmtOp::PairingCancel => {
            if let Some(open_req) = pairing.as_ref().map(|sess| sess.req_id) {
                // Dropped in place: `take` would move the ephemeral out by copy, and wipe the copy.
                *pairing = None;
                respond_empty(open_req, mgmt::MGMT_TIMEOUT).await; // the open resolves…
                led.set_background(Some(HEARTBEAT));
            }
            respond_empty(req_id, mgmt::MGMT_OK).await; // …and the cancel acks
        }
        MgmtOp::QueuePush { node_addr, ttl, data } => {
            // The node's class, while its record is at hand (`listener_due`).
            let Some(listening) = registry::find(buckets, node_addr).map(|rec| is_listening(rec.flags))
            else {
                respond_empty(req_id, mgmt::MGMT_NOT_FOUND).await;
                return;
            };
            let ttl = if ttl == 0 { DEFAULT_TTL_S } else { ttl };
            match queue.push(node_addr, ttl, data, now_ms) {
                Ok(item) => {
                    queue.set_listening(node_addr, listening);
                    // Pre-mark: the pending flag must ride the ACK of the node's NEXT
                    // uplink, which is built inside recv() before we see the frame.
                    net.set_pending(node_addr, true);
                    STAT_QUEUED.store(queue.len() as u32, Ordering::Relaxed);
                    respond_record(req_id, &QueueId { item }).await;
                }
                Err(PushError::BadPayload) => respond_empty(req_id, mgmt::MGMT_BAD_ARG).await,
                Err(_) => respond_empty(req_id, mgmt::MGMT_FULL).await,
            }
        }
        MgmtOp::QueueList { node_addr } => {
            let mut stream = ChunkStream::new(req_id);
            let mut scratch = [0u8; 128];
            for item in queue.iter() {
                if node_addr != 0 && item.node_addr != node_addr {
                    continue;
                }
                let entry = mgmt::QueueEntry {
                    node_addr: item.node_addr,
                    item: item.id,
                    age: item.age(now_ms),
                    ttl: item.ttl,
                    data: item.data(),
                };
                if let Ok(bytes) = postcard::to_slice(&entry, &mut scratch) {
                    stream.push(bytes).await;
                }
            }
            stream.finish().await;
        }
        MgmtOp::QueueDrop { node_addr, item } => {
            let dropped = match item {
                // Check the id→node binding BEFORE popping: a pop-then-re-push refusal
                // would re-mint the item under a fresh id (dangling the host's handle)
                // and move it to the back of its node's FIFO.
                Some(id) => {
                    let owner = queue.iter().find(|it| it.id == id).map(|it| it.node_addr);
                    if owner == Some(node_addr) {
                        queue.pop(id);
                        1
                    } else {
                        0
                    }
                }
                None => queue.drop_node(node_addr),
            };
            net.set_pending(node_addr, queue.count_for(node_addr) > 0);
            STAT_QUEUED.store(queue.len() as u32, Ordering::Relaxed);
            if dropped > 0 {
                respond_empty(req_id, mgmt::MGMT_OK).await;
            } else {
                respond_empty(req_id, mgmt::MGMT_NOT_FOUND).await;
            }
        }
        MgmtOp::StatsConfig { channel_period_ms } => {
            *stats_period_ms = channel_period_ms; // RAM-only override of the setting
            respond_empty(req_id, mgmt::MGMT_OK).await;
        }
        // Node-side ops: this device is a gateway.
        MgmtOp::Provision(_) | MgmtOp::JoinOpen { .. } => {
            warn!(target: "gateway", "management request not supported here (a node-side op)");
            respond_empty(req_id, mgmt::MGMT_UNSUPPORTED).await;
        }
    }
}

app!(run, commands: GW_COMMANDS, settings: GW_SETTINGS);
