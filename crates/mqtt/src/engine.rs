//! The gateway engine, a **pure, synchronous state machine**: `handle(Input) ->
//! Vec<Output>`. No I/O, no threads, no clocks beyond the injected 1 Hz `Tick`; the
//! surrounding threads (serial reader/writer, rumqttc connection loop, frontend) feed
//! `Input`s in and execute `Output`s. That seam is what makes the whole
//! serial↔MQTT bridge unit-testable without hardware or a broker: the same trick as
//! `session::Transport`, one level up.
//!
//! Responsibilities: mirror the dongle's registry into retained MQTT topics, translate
//! uplinks into telemetry topics (the gateway firmware forwards payloads verbatim;
//! *this* is where `tower_protocol::radio` is decoded), run the remote-shell
//! queue/response correlation (MQTT uuid ↔ radio `cmd_id` ↔ queue item), serve the
//! `gateway/cmd` RPC surface, stream radio diagnostics, and keep `gateway/status`
//! truthful across serial/MQTT link changes and gateway reboots (session_id).

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::time::{SystemTime, UNIX_EPOCH};

use tower_protocol::mgmt::{self, MgmtOp, NodeEntry, NodeKey, Paired, QueueEntry, QueueId};
use tower_protocol::msg::RadioStat;
use tower_protocol::props;
use tower_protocol::radio::{self, NodeCmd, NodeMsg};
use tower_protocol::table::{self, MAX_TABLE, NO_TABLE, Table};

use tower_host::mgmt::{DeviceInfoOwned, NodeEntryOwned, encode_mgmt, parse_records};
use tower_host::session::Mismatch;

use super::payload::{self, PendingEntry, RpcRequest, RpcResponse};
use super::{tables, topics};

/// Idle ticks (1 Hz) before an in-flight management op is failed as a device timeout.
const MGMT_TIMEOUT_TICKS: u64 = 8;
/// Ticks a sent `PairingOpen` holds the dongle's request slot. The gateway receives management
/// requests through a one-deep inbox (RAM: every slot is a frame buffer) and takes the next one
/// at the top of its main loop, so a request sent before it took the previous one is dropped.
/// Every other op holds the slot until its answer, which comes after the gateway took it;
/// `PairingOpen` is answered only when the window ends, so it holds the slot just long enough
/// for one loop turn (a 250 ms receive slice plus the requests it serves) to take it.
const PAIRING_PICKUP_TICKS: u64 = 2;
/// Seconds a `PairingOpen` may resolve after its window (the RPC waits `window` + this). The
/// gateway's window runs from the request's arrival and it answers a JOIN_REQ only while a whole
/// handshake still fits, so a join completes inside the window; what can follow is the registry
/// commit absorbing a synchronous EEPROM compaction (~5.2 s worst case), or, for an expiry, the
/// loop turn that notices it (two management requests, one with such a compaction, ~6.5 s), the
/// console response, and this side's 1 s tick granularity. 15 s covers that with margin; a
/// `Paired` that still arrives later is reported as a late join, never dropped.
pub const PAIRING_SLACK_S: u64 = 15;
/// The shortest pairing window `node_add_ota` opens, in seconds; a shorter one is clamped up
/// (docs/cli/mqtt-api.md, `node_add_ota`'s `window` row).
pub const PAIRING_WINDOW_MIN_S: u64 = 1;
/// The longest pairing window, in seconds; a longer one is clamped down (the same row).
pub const PAIRING_WINDOW_MAX_S: u64 = 600;
/// The pairing window of a `node_add_ota` without a valid `window`, in seconds (the same row).
pub const PAIRING_WINDOW_DEFAULT_S: u64 = 60;
/// Idle ticks before a delivered-but-unanswered remote shell command is failed (the
/// node executed it on its wake cycle; a healthy reply arrives within its RX window).
const SHELL_REPLY_TIMEOUT_TICKS: u64 = 30;
/// Ticks between retained `gateway/stats` refreshes.
const STATS_EVERY_TICKS: u64 = 10;
/// The gateway firmware's queue TTL when a `ShellReq` leaves `ttl` at 0, in seconds.
const DEFAULT_QUEUE_TTL: u64 = 3600;
/// The queue TTL of a `NodeCmd::Time`, in seconds (see [`Engine::queue_cmd`]).
const TIME_TTL_S: u16 = 30;
/// Sets one node may have waiting on this host for room in the gateway's queue (see
/// [`PropMirror::waiting`]). One per property is kept, so only a kind with more settable
/// properties than this could fill it.
const WAITING_SETS: usize = 24;
/// Ticks between two tries to push a node's waiting sets when no queue report came meanwhile:
/// the backstop for a report lost to a serial drop.
const WAITING_RETRY_TICKS: u64 = 15;
/// What becomes of a request while the serial port is down.
const SERIAL_DOWN: &str = "gateway serial link is down";
/// What becomes of a request the gateway leaves unanswered.
pub const NO_ANSWER: &str = "device did not answer (timeout)";
/// What becomes of a request the gateway had taken when it restarted.
pub(crate) const REBOOTED: &str = "the gateway restarted before it answered";
/// Slack past a queued (undelivered) shell command's TTL before the host gives up on it
/// without the gateway's `TX_EXPIRED` report: the backstop for a report lost to a missed
/// gateway reboot or a serial drop, so a pending entry can never live forever.
const SHELL_TTL_GRACE_TICKS: u64 = 30;
/// Largest command payload (`gateway/cmd`, `nodes/+/shell/req`) the engine will parse;
/// real requests are a few hundred bytes.
const MAX_COMMAND_PAYLOAD: usize = 4096;
/// How many recent MQTT request ids are remembered to drop QoS-1 redeliveries.
const RECENT_IDS: usize = 64;
/// Uplinks held (not dropped) while the startup registry sync is still in flight.
const HELD_UPLINKS: usize = 16;
/// `NodeList` answers in a row that may arrive with a lost chunk and still be listed again.
const LIST_GAP_RETRIES: u8 = 3;
/// Ticks after the last sign of a property table on its way until a node is asked for it again: a piece
/// comes every second or so, on US 915 with retries every few.
const TABLE_RETRY_TICKS: u64 = 10;
/// The longest pause between two requests for a table that does not come: each costs the node an uplink.
const TABLE_RETRY_MAX_TICKS: u64 = 3600;
/// So long after the request another node with the same table is asked when it speaks: the first one sleeps
/// through it, or is gone. (A node that hears the request answers within seconds.)
const TABLE_SILENT_TICKS: u64 = 60;
/// Distinct unregistered senders tracked for drop accounting (the table resets beyond).
const UNREGISTERED_TRACKED: usize = 32;

/// One decoded target→host frame, owned (the serial thread copies out of its buffer).
#[derive(Debug, Clone)]
pub enum SerialMsg {
    Hello {
        firmware_name: String,
        firmware_version: String,
        session_id: u32,
    },
    Log {
        line: String,
    },
    Uplink {
        src: u32,
        counter: u32,
        rssi: i16,
        lqi: u8,
        data: Vec<u8>,
    },
    Mgmt {
        req_id: u16,
        result: u8,
        chunk: u16,
        last: bool,
        data: Vec<u8>,
    },
    Stat(RadioStat),
    Dropped(u32),
    /// Frames carrying another schema tag: the dongle now runs a firmware built from another
    /// checkout (a mid-session reflash). None of them is decoded; the serial thread forwards the
    /// first one and those naming the firmware (`serial::schema_gate`).
    Foreign(Mismatch),
}

/// Everything that can happen to the engine.
#[derive(Debug)]
pub enum Input {
    /// The dongle came back under another port name: the serial thread found it by its USB
    /// serial number (a port name follows the USB socket). Sent before its `SerialUp`.
    SerialMoved {
        port: String,
    },
    SerialUp,
    SerialDown {
        error: String,
    },
    SerialFrame(SerialMsg),
    MqttUp,
    MqttDown {
        error: String,
    },
    MqttIn {
        topic: String,
        payload: Vec<u8>,
        /// The broker replayed a *stored* retained message (live deliveries carry 0).
        retain: bool,
    },
    /// An in-process frontend action (the TUI drives the same surfaces the MQTT
    /// clients do). Its RPC responses come back as events, routed by this *origin*,
    /// never by the id string, which an MQTT client could mint to look like the TUI's.
    Frontend(FrontendCmd),
    /// 1 Hz housekeeping (timeouts, stats refresh, pairing countdown).
    Tick,
}

/// What the TUI can ask for.
#[derive(Debug)]
pub enum FrontendCmd {
    Rpc(RpcRequest),
    Shell {
        node: u32,
        req: payload::ShellReq,
    },
    /// Set the property `prop` of `node` to `value`, a payload as `nodes/{addr}/set/{prop}` takes
    /// it; the node's next report confirms it, a refusal is logged.
    Set {
        node: u32,
        prop: String,
        value: Vec<u8>,
    },
    /// Take back a [`Set`](Self::Set) of `prop` that `node` has not got yet. One it got already
    /// stands: its report says so.
    TakeBack {
        node: u32,
        prop: String,
    },
}

/// Everything the engine wants done. Executed by the runner thread.
#[derive(Debug, PartialEq)]
pub enum Output {
    /// Write one pre-encoded frame to the dongle.
    SerialSend(Vec<u8>),
    /// Pulse the dongle's reset line: a hardware reboot (the `reboot` RPC).
    SerialReset,
    Publish {
        topic: String,
        payload: Vec<u8>,
        retain: bool,
    },
    Subscribe(String),
    /// Keep a property table that a node described itself with, for the next start of the bridge
    /// (`tables::Folder`).
    KeepTable(&'static Table),
    /// A frontend event (service log line / TUI view-model update).
    Event(Event),
}

/// Frontend feed: the service prints these; the TUI folds them into its view-model.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// A human-readable line (device logs, engine milestones, warnings).
    Log(String),
    /// Link state changed.
    Link { serial_up: bool, mqtt_up: bool },
    /// The dongle's port, after it came back under another name (`gateway/status` names it
    /// from then on).
    SerialPort(String),
    /// The registry mirror changed (full snapshot: ≤16 nodes, cheap).
    Registry(Vec<NodeView>),
    /// A remote-shell response chunk (or terminal error) for a node's dialog.
    Shell { node: u32, rsp: payload::ShellRsp },
    /// One radio-graph sample.
    Radio(RadioSample),
    /// Pairing window state changed.
    Pairing(payload::Pairing),
    /// The response to a frontend-initiated RPC (`Input::Frontend` origin only).
    Rpc(RpcResponse),
    /// One MQTT message crossed the broker link (mirrored by the runner; the
    /// engine itself never emits this). TUI feed food; the service ignores it.
    Mqtt(MqttMsg),
}

/// Which way an MQTT message crossed the link, seen from the gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MqttDir {
    /// Published by this gateway.
    Out,
    /// Received from a broker subscription (`gateway/cmd`, `nodes/+/shell/req`).
    In,
}

/// One mirrored MQTT message (the TUI's traffic-feed entry).
#[derive(Debug, Clone, PartialEq)]
pub struct MqttMsg {
    pub dir: MqttDir,
    pub topic: String,
    pub payload: Vec<u8>,
    pub retain: bool,
}

/// The frontend's view of one node (mirror row + live pendings).
#[derive(Debug, Clone, PartialEq)]
pub struct NodeView {
    pub addr: u32,
    pub name: String,
    /// What it is, in a word (`payload::Node::kind`).
    pub kind: String,
    /// The property table its values are read by; `None` until it is known.
    pub table: Option<&'static Table>,
    pub sleeping: bool,
    pub unnamed: bool,
    pub last_seen: Option<u32>,
    pub rssi: Option<i8>,
    pub uplinks: u32,
    pub queued: u8,
    /// Its key is being replaced: asked for (`renew_key`) and not finished.
    pub renewing: bool,
    pub pending: Vec<PendingEntry>,
}

/// One radio-graph sample (TUI chart food).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RadioSample {
    Ambient { dbm: i16, channel: u8 },
    Rx { src: u32, rssi: i16 },
    Tx { dest: u32, delivered: bool },
}

// ---- internal state ---------------------------------------------------------------

/// What an in-flight `MgmtRequest` was for (drives reply decoding + follow-ups).
#[derive(Debug, Clone)]
enum OpKind {
    /// `resync`: re-describe after a serial reconnect / gateway reboot.
    Describe,
    NodeList,
    NodeAdd {
        id: u32,
        name: String,
        /// The node was registered before (its key is replaced).
        replaces: bool,
    },
    NodeRemove {
        id: u32,
    },
    /// A rename, a flags or a table change of node `id`, mirrored when it is issued
    /// (`merge_registry` keeps that over a listing answered before it).
    NodeUpdate {
        id: u32,
    },
    RevealKey {
        id: u32,
    },
    RenewKey {
        id: u32,
    },
    PairingOpen,
    PairingCancel,
    QueuePush {
        node: u32,
        shell: Option<ShellOrigin>,
        /// A `NodeCmd::Time` (at most one is kept queued per node: see [`Engine::queue_time`]).
        time: bool,
        /// The taf command pushed (`None` for a shell line): what a refusal is logged with,
        /// and what a `Set` the gateway had no room for waits as.
        cmd: Option<TafCmd>,
    },
    QueueList,
    /// Engine-internal `QueueList` reconciling the pending mirror with the device queue
    /// (startup purge of a previous host's leftovers; resync after a serial drop).
    QueueSync,
    QueueDrop {
        node: u32,
        /// The one item to drop (`None`: the node's whole queue).
        item: Option<u16>,
        /// Commands that never were in the gateway's queue went with it here: sets that waited in
        /// the bridge, or a push on its way. A gateway with nothing queued is then no error.
        dropped: bool,
    },
    /// Engine-internal best-effort drop of one item the device should not hold any more: a
    /// stale one found by [`OpKind::QueueSync`], or one whose reply proves it delivered
    /// ([`Engine::on_shell_chunk`]).
    QueueDropStale,
    StatsConfig,
}

/// Where a remote-shell command came from (for response routing).
#[derive(Debug, Clone)]
struct ShellOrigin {
    rpc: String,
    line: String,
    cmd_id: u16,
    /// Requested queue TTL (0 = the gateway default): the host-side expiry backstop.
    ttl: u16,
}

/// Which surface an RPC arrived on, and so where its response goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RpcOrigin {
    /// `gateway/cmd` → answered on `gateway/rsp/{id}`.
    Mqtt,
    /// The in-process TUI → answered as [`Event::Rpc`].
    Frontend,
}

/// An RPC awaiting its response: the client's correlation id + where to answer.
#[derive(Debug, Clone)]
struct RpcRef {
    id: String,
    origin: RpcOrigin,
}

/// One in-flight management request.
#[derive(Debug)]
struct PendingMgmt {
    req_id: u16,
    op: OpKind,
    /// The RPC to answer (None = engine-internal).
    rpc: Option<RpcRef>,
    data: Vec<u8>,
    next_chunk: u16,
    truncated: bool,
    /// Tick deadline (delayed ops, i.e. pairing, get their window + slack); `u64::MAX` while
    /// the op still waits for the request slot ([`Engine::send_next_mgmt`]).
    deadline: u64,
    /// The encoded request while it waits for the slot; `None` once sent.
    frame: Option<Vec<u8>>,
    /// Ticks from send to the answer's deadline.
    timeout_ticks: u64,
    /// Until this tick the sent request holds the dongle's one-deep request inbox
    /// (`u64::MAX`: until its answer).
    holds_slot_until: u64,
}

/// The registry mirror row (device truth + host-side enrichment).
#[derive(Debug, Clone)]
struct NodeMirror {
    entry: NodeEntryOwned,
    /// Which property table the node has: its `NodeInfo`'s. Until this run hears one, the one the
    /// gateway's registry stored (`entry.table`, written by an earlier run), so a restarted bridge
    /// checks sets and publishes values at once. `NO_TABLE`: neither.
    fingerprint: u32,
    /// The table its values are read by, once it is known (`tables::get`).
    table: Option<&'static Table>,
    /// The table of the app it had before, until the states published by that are cleared.
    before: Option<&'static Table>,
    /// Its table on its way here, while nobody here knows it.
    fetch: Fetch,
    /// How many tables this process learned from it.
    taught: u16,
    /// The name in the table; until it is known, the one in the node's firmware name.
    kind: String,
    /// Last `NodeInfo.session_id` (count-reset disambiguation for subscribers).
    session_id: Option<u32>,
    /// Live remote-shell queue entries (ref = gateway queue item id).
    pending: Vec<PendingShell>,
    /// The highest radio counter of this node's uplinks published by this process (`None`
    /// until the first, and again after a `node_add` re-key). An uplink at or below it is a
    /// replay and is dropped: see [`Engine::on_uplink`].
    last_counter: Option<u32>,
    /// Property bookkeeping (taf): retained topics published, values waiting for the table.
    props: PropMirror,
    /// The engine's tick when `entry.last_seen` was set (a listing, an uplink): the published
    /// `last_seen` is aged from it.
    seen_tick: u64,
}

impl NodeMirror {
    /// Seconds since the node's last uplink as of `tick`; `None` if not heard since the dongle
    /// booted.
    fn last_seen(&self, tick: u64) -> Option<u32> {
        (self.entry.last_seen != mgmt::LAST_SEEN_NEVER).then(|| {
            let aged = u32::try_from(tick.saturating_sub(self.seen_tick)).unwrap_or(u32::MAX);
            self.entry.last_seen.saturating_add(aged)
        })
    }

    /// The commands for the node not yet delivered (its `queued`): the shell lines and the taf
    /// commands in the gateway's queue, and the sets waiting in the bridge. Not the gateway's own
    /// count in its listings: what this bridge did not put there it drops
    /// ([`Engine::reconcile_queue`]), and a listing may be older than the last change. A shell line
    /// delivered and awaiting its reply is no longer queued.
    fn not_delivered(&self) -> u8 {
        let shell = self.pending.iter().filter(|p| p.queued).count();
        u8::try_from(shell + self.props.queued.len() + self.props.waiting.len()).unwrap_or(u8::MAX)
    }

    /// Queue item `item` left the gateway (delivered, lapsed or dropped): forget it. Whether the
    /// item was one this bridge counted as queued (a second report of the same item, or one no one
    /// tracked, changes nothing).
    fn left_queue(&mut self, item: u16) -> bool {
        let before = self.props.queued.len();
        self.props.queued.retain(|q| q.item != item);
        let mut left = self.props.queued.len() != before;
        if let Some(p) = self.pending.iter_mut().find(|p| p.item == item && p.queued) {
            p.queued = false;
            left = true;
        }
        left
    }
}

/// The property side of a [`NodeMirror`].
#[derive(Debug, Clone, Default)]
struct PropMirror {
    /// The retained `state/{prop}` topics published for the node with their last payload: published
    /// again on every connect to the broker, cleared when the node leaves.
    retained: BTreeMap<String, Vec<u8>>,
    /// The gateway queue items of this node's taf commands (`Set`, `Time`, `Describe`) not yet
    /// delivered: kept by a queue resync (only an item no one queued is stale), and the one
    /// `Time` among them replaced by a newer one.
    queued: Vec<QueuedCmd>,
    /// Values that arrived before the node's table was known: published once it is.
    stash: Vec<Value>,
    /// A `Describe` is queued for the node (cleared by its `NodeInfo`).
    describe_asked: bool,
    /// Sets the gateway had no room for (it holds two commands per node, four in all), oldest
    /// first, one per property: pushed as the node takes what is queued. Lost with the bridge.
    waiting: Vec<TafCmd>,
    /// The tick a waiting set was last pushed (or held): the next blind retry is
    /// [`WAITING_RETRY_TICKS`] later.
    waiting_tried: u64,
}

/// A taf command of a node (a `Set`, a `Time`, a `Describe`, a `Table`) on its way to the gateway's queue:
/// what its fate is logged with and, for a `Set`, what waits when the gateway has no room.
#[derive(Debug, Clone, PartialEq)]
struct TafCmd {
    /// The order the commands were asked for in: waiting sets go to the gateway in that order.
    seq: u64,
    /// The encoded `NodeCmd` (the queue item's data).
    data: Vec<u8>,
    /// What the log calls it: `set power-relay = on`, `time sync`, `describe`.
    label: String,
    /// The property a `Set` sets: a newer set of it replaces one still waiting.
    set: Option<u8>,
    /// A `Table`: while one is queued, the node is not asked again.
    table: bool,
    /// The log has said that it waits (said once, not with every try the gateway refuses).
    told: bool,
    /// It was taken back while the gateway was being asked to queue it: it goes no further.
    taken_back: bool,
}

/// What became of a taf command handed to [`Engine::queue_cmd`].
#[derive(Debug, Clone, Copy, PartialEq)]
enum Queued {
    /// Sent to the gateway's queue (its answer follows).
    Pushed,
    /// A `Set` kept on this host until the gateway has room.
    Waiting,
    /// Not taken, and why.
    Refused(&'static str),
    /// The request could not be sent; its fate is logged already.
    Logged,
}

/// A taf command waiting in the gateway's queue ([`PropMirror::queued`]).
#[derive(Debug, Clone, PartialEq)]
struct QueuedCmd {
    item: u16,
    time: bool,
    cmd: TafCmd,
}

impl QueuedCmd {
    /// The property a `Set` sets: a newer set of it replaces this one.
    fn set(&self) -> Option<u8> {
        self.cmd.set
    }
}

/// One property value as a node sent it: read at once, or held in [`PropMirror::stash`].
#[derive(Debug, Clone, Copy)]
struct Value {
    /// Which table it is to be read by ([`table::mark`]).
    mark: u16,
    id: u8,
    value: i32,
    /// `Some` for an event (its running count).
    count: Option<u32>,
    counter: u32,
    ts: u64,
}

/// At most this many values wait for a node's table (of a state the newest only): a full report, and
/// the events of the minute it may take.
const STASH: usize = 64;

/// A node's property table that no one here knows, on its way from the node ([`Engine::want_table`]). Each
/// node has its own: what one sends can spoil nothing that another does.
#[derive(Debug, Clone, Default)]
struct Fetch {
    /// It was asked for: a piece nobody asked for is not taken.
    asked: bool,
    /// What came so far, from the start: the next request goes on from there.
    have: Vec<u8>,
    /// Not asked again before this tick, and then for how long not.
    not_before: u64,
    pause: u64,
    /// Until this tick the other nodes with the same table need not be asked.
    answers_until: u64,
    /// After this tick a request the gateway reported nothing about is not waiting there any more.
    lapses: u64,
    /// How often what came was not the table that the node names. (Once may be chance: the node was
    /// flashed with another app in between.) One that says what no table may counts as [`SPOILT`]: it
    /// would come again.
    spoilt: u8,
}

/// So many spoilt answers, and the node is not asked again until it names another table or the bridge
/// restarts.
const SPOILT: u8 = 2;

#[derive(Debug, Clone)]
struct PendingShell {
    item: u16,
    rpc: String,
    line: String,
    cmd_id: u16,
    /// Set once the gateway reports TX_DELIVERED (awaiting the node's reply chunks).
    delivered_tick: Option<u64>,
    /// Still in the gateway's queue as far as this host knows: neither reported delivered
    /// nor expired, nor dropped by [`Engine::on_shell_chunk`].
    queued: bool,
    /// While undelivered: the tick past which the host stops waiting for the gateway's
    /// `TX_EXPIRED` report (queue TTL + grace).
    expires_tick: u64,
    next_chunk: u16,
    truncated: bool,
}

/// An uplink parked until the startup registry sync says whether its sender is ours.
#[derive(Debug)]
struct HeldUplink {
    src: u32,
    counter: u32,
    rssi: i16,
    lqi: u8,
    data: Vec<u8>,
}

pub struct Engine {
    prefix: String,
    port_name: String,
    describe: DeviceInfoOwned,
    hello_session: Option<u32>,
    serial_up: bool,
    /// The serial link broke, and no listing of the gateway's queue came since: it is asked for
    /// until one does (what the queue still holds from before is dropped by it).
    queue_in_doubt: bool,
    mqtt_up: bool,
    seq: u16,
    next_req: u16,
    next_cmd: u16,
    /// The order number of the next taf command ([`TafCmd::seq`]).
    next_taf: u64,
    /// Per-process random dedup epoch stamped on every downlink shell command.
    shell_epoch: u32,
    pending_mgmt: Vec<PendingMgmt>,
    nodes: Vec<NodeMirror>,
    /// The tables published on this connection to the broker.
    published_tables: BTreeSet<u32>,
    /// The first `NodeList` has been merged; before that an unknown uplink sender may
    /// simply not be mirrored *yet* (held, not dropped).
    registry_synced: bool,
    /// `NodeList` answers in a row that arrived with a lost chunk (not merged).
    list_gaps: u8,
    held: Vec<HeldUplink>,
    /// Uplinks dropped per unregistered sender (bounded table).
    unregistered: Vec<(u32, u64)>,
    /// Recently seen MQTT request ids (QoS-1 redelivery dedup), oldest first.
    recent_ids: VecDeque<String>,
    /// The `req_id` of the `PairingOpen` whose window `gateway/pairing` shows (with its end
    /// tick in `pairing_until`). Only that request's outcome closes it: a `pairing_cancel` lets
    /// go of it before the dongle answers the cancelled request, whose answer must not close
    /// another window.
    pairing_req: Option<u16>,
    pairing_until: Option<u64>,
    /// The registered node that asked to join in this window ([`RadioStat::JoinRefused`]).
    pairing_refused: Option<u32>,
    /// The `req_id` of a `PairingOpen` this side gave up on (timed out): its answer may still
    /// come, and a late `Paired` is a node the gateway did register.
    late_pairing: Option<u16>,
    tick: u64,
    uplinks: u64,
    last_ambient: Option<(i16, u8)>,
}

/// Is `name` acceptable as a node name? Printable text only: names are echoed on plain
/// terminal output (`nodes list`, service logs), so control characters, the bidi
/// embedding/override/isolate controls and anything else non-printable are refused at
/// the source. Length (1..=`MAX_NODE_NAME` bytes) is the caller's check.
fn printable_name(name: &str) -> bool {
    name.chars()
        .all(|c| !c.is_control() && !matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'))
}

/// A node name as the bridge stores it: in NFC, so one typed with a combining mark (`n` and a
/// caron, as macOS often sends `ň`) is the same name as the one typed precomposed; and without the
/// blanks around it, which nobody sees (a name of nothing else is none).
fn nfc(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.trim().nfc().collect()
}

/// A name as two names are compared for looking the same: NFC, lower case.
fn fold(name: &str) -> String {
    nfc(name).to_lowercase()
}

/// Parse a 32-hex-digit AES key.
fn parse_key_hex(s: &str) -> Option<[u8; 16]> {
    if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let mut key = [0u8; 16];
    for (i, k) in key.iter_mut().enumerate() {
        *k = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(key)
}

fn now_ts() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn json<T: serde::Serialize>(v: &T) -> Vec<u8> {
    serde_json::to_vec(v).unwrap_or_default()
}

/// The names of the retained properties (states, controls, settings) of `also` and of the standard apps
/// that are not `keep`'s: what a node may have published under another app.
fn foreign_states(
    keep: Option<&Table>,
    also: [Option<&'static Table>; 2],
) -> impl Iterator<Item = &'static str> {
    Table::standard()
        .iter()
        .chain(also.into_iter().flatten())
        .flat_map(|t| t.props)
        .filter(|p| p.access != props::Access::Event)
        .map(|p| p.name)
        .filter(move |name| keep.is_none_or(|t| t.prop_named(name).is_none()))
        .collect::<BTreeSet<_>>()
        .into_iter()
}

/// What to call a node whose table is not known yet, by its firmware name: `radio_button` → `button`.
fn kind_of(firmware_name: &str) -> String {
    firmware_name
        .strip_prefix("radio_")
        .unwrap_or(firmware_name)
        .replace('_', "-")
}

/// The auto-name `kind:n` (`button:0`), the kind clipped on a char boundary so the whole
/// name fits [`mgmt::MAX_NODE_NAME`]: the dongle refuses a longer one, and the node, still
/// unnamed, would be named again (and refused again) on every heartbeat. A clipped kind can
/// match another one's, but the caller's search for a free `n` keeps the name unique.
fn auto_name(kind: &str, n: u32) -> String {
    let suffix = format!(":{n}");
    let mut end = kind.len().min(mgmt::MAX_NODE_NAME.saturating_sub(suffix.len()));
    while !kind.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{suffix}", &kind[..end])
}

impl Engine {
    pub fn new(prefix: String, port_name: String, describe: DeviceInfoOwned) -> Self {
        Self {
            prefix,
            port_name,
            describe,
            hello_session: None,
            serial_up: true,
            queue_in_doubt: false,
            mqtt_up: false,
            seq: 0,
            next_req: 1,
            next_taf: 0,
            next_cmd: 1,
            shell_epoch: 0,
            pending_mgmt: Vec::new(),
            nodes: Vec::new(),
            published_tables: BTreeSet::new(),
            registry_synced: false,
            list_gaps: 0,
            held: Vec::new(),
            unregistered: Vec::new(),
            recent_ids: VecDeque::new(),
            pairing_req: None,
            pairing_until: None,
            pairing_refused: None,
            late_pairing: None,
            tick: 0,
            uplinks: 0,
            last_ambient: None,
        }
    }

    /// Seed a fresh random per-process **shell dedup epoch** and **starting `cmd_id`**.
    ///
    /// The node de-duplicates the gateway's at-least-once re-deliveries on the
    /// `(epoch, cmd_id)` pair, and its memory survives a host restart (the node
    /// keeps running). Reusing a low `cmd_id` from a fresh host would otherwise be
    /// mistaken for a re-delivery the node already ran: the "checkmark, no output"
    /// bug. A 32-bit random epoch per `tower gateway` process makes that collision
    /// ~2⁻³² (a fresh host would have to draw the previous process's exact epoch AND
    /// reuse its `cmd_id`).
    ///
    /// The node's *reply* carries only the `cmd_id`, though, and the gateway's queue
    /// (TTL up to an hour) survives a host restart: a late reply to the previous
    /// process's command #1 would be credited to this process's command #1. A random
    /// starting `cmd_id` makes that ~1/65535 per pending command; the startup
    /// [`OpKind::QueueSync`] purge removes the leftovers outright. Production only;
    /// tests keep the deterministic epoch 0 / first `cmd_id` 1.
    pub fn randomize_shell_ids(&mut self) {
        let mut b = [0u8; 6];
        if getrandom::fill(&mut b).is_ok() {
            self.shell_epoch = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            self.next_cmd = u16::from_le_bytes([b[4], b[5]]).max(1);
        }
    }

    /// The initial output batch: subscriptions + a registry/queue sync. The queue sync
    /// purges items a previous host process left queued on the gateway; their replies
    /// could only be mis-credited (see [`Engine::randomize_shell_ids`]).
    pub fn start(&mut self) -> Vec<Output> {
        let mut out = vec![
            Output::Subscribe(topics::gateway_cmd(&self.prefix)),
            Output::Subscribe(topics::shell_req_filter(&self.prefix)),
            Output::Subscribe(topics::set_filter(&self.prefix)),
        ];
        self.issue(&mut out, OpKind::NodeList, MgmtOp::NodeList, None);
        self.issue(
            &mut out,
            OpKind::QueueSync,
            MgmtOp::QueueList { node_addr: 0 },
            None,
        );
        out.push(Output::Event(Event::Log(format!(
            "gateway {} on {} ({} node slots)",
            topics::node_hex(self.describe.addr),
            self.port_name,
            self.describe.node_capacity
        ))));
        out
    }

    pub fn handle(&mut self, input: Input) -> Vec<Output> {
        let mut out = Vec::new();
        match input {
            Input::SerialMoved { port } => {
                out.push(Output::Event(Event::Log(format!(
                    "the dongle came back on {port} (it was on {})",
                    self.port_name
                ))));
                self.port_name = port.clone();
                out.push(Output::Event(Event::SerialPort(port)));
            }
            Input::SerialUp => {
                self.serial_up = true;
                self.publish_status(&mut out);
                out.push(Output::Event(Event::Link {
                    serial_up: true,
                    mqtt_up: self.mqtt_up,
                }));
                // Resync: the dongle may have rebooted while we were away (its Hello
                // settles that), and requests issued while the link was down were never
                // delivered: reconcile the pending mirror with what is really queued, and the
                // registry mirror with the device's (it took a rename or an auto-name when it
                // was queued, which the drop may have failed unsent).
                self.issue(&mut out, OpKind::Describe, MgmtOp::Describe, None);
                self.issue(
                    &mut out,
                    OpKind::QueueSync,
                    MgmtOp::QueueList { node_addr: 0 },
                    None,
                );
                self.issue(&mut out, OpKind::NodeList, MgmtOp::NodeList, None);
            }
            Input::SerialDown { error } => {
                self.serial_up = false;
                self.queue_in_doubt = true;
                self.publish_status(&mut out);
                out.push(Output::Event(Event::Link {
                    serial_up: false,
                    mqtt_up: self.mqtt_up,
                }));
                out.push(Output::Event(Event::Log(format!("serial lost: {error}"))));
                // A dongle plugged out and in is a new one, and its `Hello` came before the port was
                // open again: nothing tells it from one that ran on. (The shell lines wait for the
                // listing: a command must not run twice.)
                self.requeue(&mut out, SERIAL_DOWN);
                self.fail_unsent_mgmt(&mut out);
            }
            Input::SerialFrame(msg) => self.on_serial(msg, &mut out),
            Input::MqttUp => {
                self.mqtt_up = true;
                self.published_tables.clear();
                out.push(Output::Subscribe(topics::gateway_cmd(&self.prefix)));
                out.push(Output::Subscribe(topics::shell_req_filter(&self.prefix)));
                out.push(Output::Subscribe(topics::set_filter(&self.prefix)));
                // Retained world re-publish: reconnect-resync is free by design.
                self.publish_status(&mut out);
                self.publish_stats(&mut out);
                self.publish_pairing(&mut out, None);
                for i in 0..self.nodes.len() {
                    self.publish_node(&mut out, i);
                    self.publish_pending(&mut out, i);
                    // A broker that restarted may have lost them, and a value published while the
                    // link was going down may never have arrived.
                    for (topic, payload) in &self.nodes[i].props.retained {
                        out.push(Output::Publish {
                            topic: topic.clone(),
                            payload: payload.clone(),
                            retain: true,
                        });
                    }
                }
                out.push(Output::Event(Event::Link {
                    serial_up: self.serial_up,
                    mqtt_up: true,
                }));
            }
            Input::MqttDown { error } => {
                // Also reported while never connected (each distinct error once): a
                // wrong password or unreachable broker must not fail silently.
                let line = if self.mqtt_up {
                    format!("mqtt lost: {error}")
                } else {
                    format!("mqtt: cannot connect to the broker: {error}")
                };
                self.mqtt_up = false;
                out.push(Output::Event(Event::Link {
                    serial_up: self.serial_up,
                    mqtt_up: false,
                }));
                out.push(Output::Event(Event::Log(line)));
            }
            Input::MqttIn {
                topic,
                payload,
                retain,
            } => self.on_mqtt(&topic, &payload, retain, &mut out),
            Input::Frontend(FrontendCmd::Rpc(req)) => self.on_rpc(req, RpcOrigin::Frontend, &mut out),
            Input::Frontend(FrontendCmd::Shell { node, req }) => self.on_shell_req(node, req, &mut out),
            Input::Frontend(FrontendCmd::Set { node, prop, value }) => {
                self.on_set_req(node, &prop, &value, &mut out);
            }
            Input::Frontend(FrontendCmd::TakeBack { node, prop }) => {
                self.on_take_back(node, &prop, &mut out);
            }
            Input::Tick => self.on_tick(&mut out),
        }
        out
    }

    // ---- serial → engine ------------------------------------------------------

    fn on_serial(&mut self, msg: SerialMsg, out: &mut Vec<Output>) {
        match msg {
            SerialMsg::Hello {
                firmware_name,
                firmware_version,
                session_id,
            } => {
                // The dongle emits Hello once per console session: at boot (it is
                // USB-powered: a replug is a reboot too). The boot Hello of the session we
                // attached to was consumed by the startup `describe` probe (and DeviceInfo
                // carries no session id), so NO session is pinned at start: the first
                // Hello seen here already means a reboot since attach. Only a Hello that
                // repeats the pinned session (a console restart without a reboot) is benign.
                let rebooted = self.hello_session != Some(session_id);
                self.hello_session = Some(session_id);
                self.describe.firmware_version = firmware_version;
                self.describe.firmware_name = firmware_name;
                if rebooted {
                    out.push(Output::Event(Event::Log(format!(
                        "gateway rebooted (session {session_id}): resyncing; queued commands were lost, values to set are sent again"
                    ))));
                    // The RAM queue died with the old session: fail every pending
                    // command loudly, then resync the registry.
                    for i in 0..self.nodes.len() {
                        let node = self.nodes[i].entry.addr;
                        for p in std::mem::take(&mut self.nodes[i].pending) {
                            self.shell_error(out, node, &p, "gateway rebooted; command lost");
                        }
                        self.publish_pending(out, i);
                    }
                    self.requeue(out, "the gateway restarted");
                    // What it was asked and had not answered died with it too (a pairing window
                    // among them): say so now, not when each request's time is up.
                    self.fail_after_restart(out);
                    self.issue(out, OpKind::Describe, MgmtOp::Describe, None);
                    self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
                    // Its answer sends the sets that wait.
                    self.issue(out, OpKind::QueueSync, MgmtOp::QueueList { node_addr: 0 }, None);
                }
                self.publish_status(out);
            }
            SerialMsg::Log { line } => out.push(Output::Event(Event::Log(line))),
            SerialMsg::Uplink {
                src,
                counter,
                rssi,
                lqi,
                data,
            } => self.on_uplink(
                HeldUplink {
                    src,
                    counter,
                    rssi,
                    lqi,
                    data,
                },
                out,
            ),
            SerialMsg::Mgmt {
                req_id,
                result,
                chunk,
                last,
                data,
            } => self.on_mgmt_chunk(req_id, result, chunk, last, data, out),
            SerialMsg::Stat(stat) => self.on_radio_stat(stat, out),
            SerialMsg::Dropped(count) => {
                out.push(Output::Event(Event::Log(format!(
                    "gateway console dropped {count} frame(s) (link congestion)"
                ))));
            }
            SerialMsg::Foreign(m) => {
                out.push(Output::Event(Event::Log(format!(
                    "SCHEMA MISMATCH (dongle reflashed?): {}; {}; its frames are ignored \
                     until a firmware from this checkout is back",
                    m.what(),
                    m.remedy()
                ))));
            }
        }
    }

    /// One forwarded uplink. Only **registered** nodes reach MQTT: the host is the last
    /// line before the public topic tree, so a sender the registry doesn't know (a stale
    /// mirror aside) is dropped and counted, not published, whatever let it through the
    /// gateway. Before the first registry sync the mirror is simply empty, so those
    /// uplinks are parked and replayed once it lands.
    ///
    /// **Replays across a gateway reboot.** The dongle persists each node's replay lane only
    /// at the first and then every 32 accepted frames of a boot (EEPROM wear), so after a reboot it accepts up to 31 of a
    /// node's already-seen counters once more: recorded uplinks an attacker replays would be
    /// published as new events. The host keeps the node's highest published counter and drops
    /// anything at or below it. A node's counter only grows (it jumps to its next reserved block
    /// across a node reboot), so nothing genuine is lost; a re-keyed node (a `node_add`, a new
    /// pairing) starts over. RAM-only: a host restarted together with the dongle has no record
    /// (docs/security-model.md, 4.1).
    fn on_uplink(&mut self, u: HeldUplink, out: &mut Vec<Output>) {
        let Some(node) = self.nodes.iter_mut().find(|n| n.entry.addr == u.src) else {
            if !self.registry_synced {
                if self.held.len() < HELD_UPLINKS {
                    self.held.push(u);
                }
                return;
            }
            // Keep the radio-graph mark (something authenticated transmitted); it
            // never leaves the process.
            out.push(Output::Event(Event::Radio(RadioSample::Rx {
                src: u.src,
                rssi: u.rssi,
            })));
            return self.drop_unregistered(u.src, out);
        };
        if let Some(last) = node.last_counter.filter(|&last| u.counter <= last) {
            out.push(Output::Event(Event::Log(format!(
                "dropped uplink from {}: counter {} <= {last} already published (a replay, e.g. after a gateway reboot)",
                topics::node_hex(u.src),
                u.counter
            ))));
            return;
        }
        node.last_counter = Some(u.counter);
        let HeldUplink {
            src,
            counter,
            rssi,
            lqi,
            data,
        } = u;
        self.uplinks += 1;
        self.touch_node(src, rssi);
        out.push(Output::Event(Event::Radio(RadioSample::Rx { src, rssi })));
        out.push(Output::Publish {
            topic: topics::radio_rx(&self.prefix),
            payload: json(&payload::RadioRx {
                src: topics::node_hex(src),
                rssi,
                lqi,
                len: data.len(),
                ts: now_ts(),
            }),
            retain: false,
        });
        out.push(Output::Publish {
            topic: topics::node_uplink(&self.prefix, src),
            payload: json(&payload::UplinkDebug {
                counter,
                rssi,
                lqi,
                len: data.len(),
                hex: data.iter().map(|b| format!("{b:02x}")).collect(),
                ts: now_ts(),
            }),
            retain: false,
        });
        self.on_node_msg(src, counter, &data, out);
        self.want_table(src, out);
    }

    /// Account one uplink from a sender the registry doesn't know: log at 1, 10, 100, …
    /// drops per sender (bounded noise), and on the first one re-list the registry in case
    /// the mirror is merely stale.
    fn drop_unregistered(&mut self, src: u32, out: &mut Vec<Output>) {
        let count = match self.unregistered.iter_mut().find(|(a, _)| *a == src) {
            Some((_, c)) => {
                *c += 1;
                *c
            }
            None => {
                if self.unregistered.len() >= UNREGISTERED_TRACKED {
                    self.unregistered.clear();
                }
                self.unregistered.push((src, 1));
                self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
                1
            }
        };
        let mut n = count;
        while n % 10 == 0 {
            n /= 10;
        }
        if n == 1 {
            out.push(Output::Event(Event::Log(format!(
                "dropped uplink from unregistered node {} ({count} so far): not in the gateway registry, not published",
                topics::node_hex(src)
            ))));
        }
    }

    /// Decode one forwarded radio-application payload: the host side of the
    /// "gateway is a transparent bridge" contract.
    fn on_node_msg(&mut self, src: u32, counter: u32, data: &[u8], out: &mut Vec<Output>) {
        let ts = now_ts();
        match radio::decode_node_msg(data) {
            Ok(NodeMsg::Report { table: mark, values }) => {
                for (id, value) in values {
                    let value = Value {
                        mark,
                        id,
                        value,
                        count: None,
                        counter,
                        ts,
                    };
                    self.on_prop(src, value, out);
                }
            }
            Ok(NodeMsg::Event {
                table: mark,
                id,
                value,
                count,
            }) => {
                let value = Value {
                    mark,
                    id,
                    value,
                    count: Some(count),
                    counter,
                    ts,
                };
                self.on_prop(src, value, out);
            }
            Ok(NodeMsg::Info(info)) => self.on_node_info(src, &info, out),
            Ok(NodeMsg::Shell(chunk)) => self.on_shell_chunk(src, &chunk, out),
            Ok(NodeMsg::Table { from, last, data }) => self.on_table(src, from, last, data, out),
            Err(tower_protocol::Error::SchemaMismatch { got }) => {
                out.push(Output::Event(Event::Log(format!(
                    "node {} speaks radio schema {got:#06x}, this `tower` {:#06x}; rebuild both \
                     from the same checkout",
                    topics::node_hex(src),
                    radio::RADIO_TAG
                ))));
            }
            Err(_) => {
                out.push(Output::Event(Event::Log(format!(
                    "node {}: undecodable application payload ({} B)",
                    topics::node_hex(src),
                    data.len()
                ))));
            }
        }
    }

    /// A `NodeInfo` heartbeat: enrich the mirror (the table, sleeping), store the table's fingerprint in
    /// the gateway's registry when it differs from the stored one (once per node, or after a
    /// reflash with another app: an EEPROM write per heartbeat would wear the part), and
    /// auto-name unnamed nodes, `button:0` style, host-side by design (the gateway firmware
    /// never interprets payloads).
    fn on_node_info(&mut self, src: u32, info: &radio::NodeInfo<'_>, out: &mut Vec<Output>) {
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == src) else {
            return; // unregistered node: forwarded but not ours to manage
        };
        if self.nodes[i].fingerprint != info.table {
            self.app_changed(i, info.table, out);
            if info.table == NO_TABLE {
                self.clear_states(i, out);
            }
        }
        let known = self.nodes[i].table.is_some();
        if !known {
            self.nodes[i].kind = kind_of(info.firmware_name);
            self.read_by_table(i, out);
        }
        let kind = self.nodes[i].kind.clone();
        self.nodes[i].session_id = Some(info.session_id);

        let mut flags = self.nodes[i].entry.flags;
        if info.sleeping {
            flags |= mgmt::NODE_FLAG_SLEEPING;
        } else {
            flags &= !mgmt::NODE_FLAG_SLEEPING;
        }
        let store = (info.table != self.nodes[i].entry.table).then_some(info.table);

        // The mirror takes an update only once it is queued: one refused up front (the serial
        // link is down) never reaches the dongle, and the next heartbeat tries again.
        if self.nodes[i].entry.flags & mgmt::NODE_FLAG_UNNAMED != 0 {
            // Auto-name: smallest free index for this kind.
            let name = (0..)
                .map(|n| auto_name(&kind, n))
                .find(|cand| !self.nodes.iter().any(|m| &m.entry.name == cand))
                .unwrap();
            flags &= !mgmt::NODE_FLAG_UNNAMED;
            out.push(Output::Event(Event::Log(format!(
                "auto-naming node {} \"{name}\"",
                topics::node_hex(src)
            ))));
            // `op` borrows the local; `issue` encodes it immediately, so no leak/copy.
            let op = MgmtOp::NodeUpdate {
                addr: src,
                name: Some(name.as_str()),
                flags: Some(flags),
                table: store,
            };
            if self
                .issue(out, OpKind::NodeUpdate { id: src }, op, None)
                .is_some()
            {
                self.nodes[i].entry.name = name;
                self.nodes[i].entry.flags = flags;
                self.nodes[i].entry.table = info.table;
            }
        } else if flags != self.nodes[i].entry.flags || store.is_some() {
            let op = MgmtOp::NodeUpdate {
                addr: src,
                name: None,
                flags: (flags != self.nodes[i].entry.flags).then_some(flags),
                table: store,
            };
            if self
                .issue(out, OpKind::NodeUpdate { id: src }, op, None)
                .is_some()
            {
                self.nodes[i].entry.flags = flags;
                self.nodes[i].entry.table = info.table;
            }
        }
        self.node_changed(out, i);
        self.nodes[i].props.describe_asked = false;
        self.publish_stash(i, out);
        if info.wants_time {
            self.queue_time(out, src);
        }
    }

    /// Node `i` runs another app than the one it was read by: it names the table `fingerprint` now, or a
    /// value of it says that the one this host has is not its own (`NO_TABLE`). What was made for the old
    /// one goes: the sets, here and on the gateway (the node would ignore those). The states published by
    /// it go once it is known what the node has instead.
    fn app_changed(&mut self, i: usize, fingerprint: u32, out: &mut Vec<Output>) {
        let node = &mut self.nodes[i];
        let src = node.entry.addr;
        node.fingerprint = fingerprint;
        node.before = node.table.take().or(node.before);
        node.fetch = Fetch::default();
        if fingerprint != NO_TABLE {
            node.props.stash.retain(|v| v.mark == table::mark(fingerprint));
        }
        let dropped = std::mem::take(&mut node.props.waiting).len()
            + node.props.queued.iter().filter(|q| q.set().is_some()).count();
        self.drop_queued(out, src, |q| q.set().is_some() || q.cmd.table);
        if dropped > 0 {
            out.push(Output::Event(Event::Log(format!(
                "node {}: {dropped} waiting set(s) dropped (its app changed)",
                topics::node_hex(src),
            ))));
        }
    }

    /// Read node `i` by the table it names, if that is known: from now on its values are published under
    /// the names of this table, and every state that is not one of them goes. The report that follows a
    /// `NodeInfo` publishes the node's own.
    fn read_by_table(&mut self, i: usize, out: &mut Vec<Output>) {
        let node = &mut self.nodes[i];
        let Some(table) = tables::get(node.fingerprint) else {
            return;
        };
        node.table = Some(table);
        node.kind = table.name.to_string();
        node.fetch = Fetch::default();
        self.clear_states(i, out);
    }

    /// Clear the states that node `i` may have published under another app: what this run published, and
    /// what an earlier one left retained (on an external broker retained topics outlive this process), by
    /// the table it had before and by those of the standard apps.
    fn clear_states(&mut self, i: usize, out: &mut Vec<Output>) {
        let node = &mut self.nodes[i];
        let src = node.entry.addr;
        let mut clear: BTreeSet<String> = std::mem::take(&mut node.props.retained).into_keys().collect();
        clear.extend(
            foreign_states(node.table, [node.before.take(), None])
                .map(|name| topics::node_state(&self.prefix, src, name)),
        );
        for topic in clear {
            out.push(Output::Publish {
                topic,
                payload: Vec::new(),
                retain: true,
            });
        }
        self.clear_tables(out);
    }

    /// Clear the published tables that no node names any more: with every change of an app that is being
    /// written comes another one.
    fn clear_tables(&mut self, out: &mut Vec<Output>) {
        let named: BTreeSet<u32> = self
            .nodes
            .iter()
            .flat_map(|n| [n.table, n.before])
            .flatten()
            .map(|t| t.fingerprint)
            .collect();
        let gone: Vec<u32> = self.published_tables.difference(&named).copied().collect();
        for fingerprint in gone {
            self.published_tables.remove(&fingerprint);
            out.push(Output::Publish {
                topic: topics::table(&self.prefix, fingerprint),
                payload: Vec::new(),
                retain: true,
            });
        }
    }

    /// Publish the values of node `i` that waited for its table.
    fn publish_stash(&mut self, i: usize, out: &mut Vec<Output>) {
        if self.nodes[i].table.is_none() {
            return;
        }
        let src = self.nodes[i].entry.addr;
        let mark = table::mark(self.nodes[i].fingerprint);
        for v in std::mem::take(&mut self.nodes[i].props.stash) {
            if v.mark == mark {
                self.on_prop(src, v, out);
            }
        }
    }

    /// An uplink came from `src`. If its table is known to no one here, ask for it, or for the rest of
    /// it. Of several nodes with the same one a single one is asked, as long as it answers.
    fn want_table(&mut self, src: u32, out: &mut Vec<Output>) {
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == src) else {
            return;
        };
        let fingerprint = self.nodes[i].fingerprint;
        if self.nodes[i].table.is_some() || fingerprint == NO_TABLE {
            return;
        }
        if let Some(table) = tables::get(fingerprint) {
            // Learned by somebody else in this process.
            return self.table_known(table, out);
        }
        let tick = self.tick;
        let another_answers = self
            .nodes
            .iter()
            .any(|n| n.entry.addr != src && n.fingerprint == fingerprint && tick < n.fetch.answers_until);
        let node = &mut self.nodes[i];
        let f = &mut node.fetch;
        // The request may wait on the gateway for a node that sleeps.
        let waits = node.props.queued.iter().any(|q| q.cmd.table) && tick < f.lapses;
        if waits || another_answers || f.spoilt >= SPOILT || tick < f.not_before {
            return;
        }
        if node.taught >= tables::MAX_PER_NODE {
            f.spoilt = SPOILT;
            out.push(Output::Event(Event::Log(format!(
                "node {} had {} different apps since the start: restart `tower gateway` to read this one",
                topics::node_hex(src),
                node.taught
            ))));
            return self.clear_states(i, out);
        }
        node.props.queued.retain(|q| !q.cmd.table);
        f.asked = true;
        f.pause = f.pause.max(TABLE_RETRY_TICKS);
        f.not_before = tick + f.pause;
        f.pause = (f.pause * 2).min(TABLE_RETRY_MAX_TICKS);
        f.answers_until = tick + TABLE_SILENT_TICKS;
        f.lapses = tick + DEFAULT_QUEUE_TTL;
        let from = f.have.len() as u16; // at most `MAX_TABLE`
        if from == 0 {
            out.push(Output::Event(Event::Log(format!(
                "node {} has an app this `tower` does not know: asking for its properties",
                topics::node_hex(src)
            ))));
        }
        self.queue_cmd(out, src, &NodeCmd::Table { from }, "property table".into());
    }

    /// A piece of a property table ([`want_table`](Self::want_table)). They come one after the other, each
    /// confirmed; what does not join on is not taken, and asked for again.
    fn on_table(&mut self, src: u32, from: u16, last: bool, data: &[u8], out: &mut Vec<Output>) {
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == src) else {
            return;
        };
        let node = &mut self.nodes[i];
        let (fingerprint, f) = (node.fingerprint, &mut node.fetch);
        if !f.asked || f.spoilt >= SPOILT || usize::from(from) != f.have.len() {
            return;
        }
        f.have.extend_from_slice(data);
        f.pause = TABLE_RETRY_TICKS;
        f.not_before = self.tick + TABLE_RETRY_TICKS;
        f.answers_until = f.not_before;
        // The node has the request, whatever became of the gateway's report of that.
        node.props.queued.retain(|q| !q.cmd.table);
        if !last && f.have.len() <= MAX_TABLE {
            return;
        }
        let bytes = std::mem::take(&mut f.have);
        let whole = table::fingerprint(&bytes) == fingerprint;
        let learned = if whole {
            tables::learn(&bytes)
        } else {
            Err("what came is not the table it names".into())
        };
        match learned {
            Ok(table) => {
                node.taught += 1;
                out.push(Output::Event(Event::Log(format!(
                    "node {} described itself: `{}`, {} properties",
                    topics::node_hex(src),
                    table.name,
                    table.props.len()
                ))));
                out.push(Output::KeepTable(table));
                self.table_known(table, out);
            }
            Err(why) => {
                f.spoilt = if whole { SPOILT } else { f.spoilt + 1 };
                let given_up = f.spoilt >= SPOILT;
                out.push(Output::Event(Event::Log(format!(
                    "node {}: cannot read its property table ({why}); {}",
                    topics::node_hex(src),
                    if given_up {
                        "its values are not published"
                    } else {
                        "asking again"
                    }
                ))));
                if given_up {
                    // What it had before is not what it has.
                    self.clear_states(i, out);
                }
            }
        }
    }

    /// A table has become known: read every node by it that names it.
    fn table_known(&mut self, table: &'static Table, out: &mut Vec<Output>) {
        for i in 0..self.nodes.len() {
            if self.nodes[i].fingerprint == table.fingerprint && self.nodes[i].table.is_none() {
                self.drop_queued(out, self.nodes[i].entry.addr, |q| q.cmd.table);
                self.read_by_table(i, out);
                self.node_changed(out, i);
                self.publish_stash(i, out);
            }
        }
    }

    /// One property value from node `src` (taf): a state or setting goes to its retained
    /// `state/{prop}` topic, an event (with its `count`) to `event/{prop}`, named by the node's
    /// table. Before that is known the value waits in the mirror; and if it is not known which table
    /// that is (neither a `NodeInfo` this run nor a fingerprint in the gateway's registry, e.g. a node
    /// paired while no bridge ran), the node is asked for its `NodeInfo`.
    fn on_prop(&mut self, src: u32, v: Value, out: &mut Vec<Output>) {
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == src) else {
            return;
        };
        let fingerprint = self.nodes[i].fingerprint;
        if fingerprint != NO_TABLE && v.mark != table::mark(fingerprint) {
            // Flashed with another app, and the `NodeInfo` that said so found no host at the gateway.
            out.push(Output::Event(Event::Log(format!(
                "node {} has another app than it had: asking which",
                topics::node_hex(src)
            ))));
            self.app_changed(i, NO_TABLE, out);
            self.nodes[i].kind.clear();
            self.node_changed(out, i);
        }
        let Some(table) = self.nodes[i].table else {
            let stash = &mut self.nodes[i].props.stash;
            let older = stash
                .iter()
                .position(|o| (o.mark, o.id, o.count, v.count) == (v.mark, v.id, None, None));
            match older {
                Some(older) => stash[older] = v,
                None if stash.len() < STASH => stash.push(v),
                None => {}
            }
            if self.nodes[i].fingerprint == NO_TABLE {
                self.ask_to_describe(out, src);
            }
            return;
        };
        let Value {
            id,
            value,
            count,
            counter,
            ts,
            ..
        } = v;
        let Some(prop) = table.prop(id) else {
            out.push(Output::Event(Event::Log(format!(
                "node {}: property {id} is not in its table (`{}`)",
                topics::node_hex(src),
                table.name
            ))));
            return;
        };
        let json_value = payload::prop_value(&prop.ty, value);
        match count {
            Some(count) => out.push(Output::Publish {
                topic: topics::node_event(&self.prefix, src, prop.name),
                payload: json(&payload::PropEvent {
                    value: json_value,
                    count,
                    counter,
                    ts,
                }),
                retain: false,
            }),
            None => {
                let topic = topics::node_state(&self.prefix, src, prop.name);
                let payload = json(&payload::State {
                    value: json_value,
                    ts,
                });
                self.nodes[i]
                    .props
                    .retained
                    .insert(topic.clone(), payload.clone());
                out.push(Output::Publish {
                    topic,
                    payload,
                    retain: true,
                });
            }
        }
    }

    /// Queue one command for `node` on the gateway (delivered after the node's next uplink, or at
    /// once to a listening node). Its outcome is only logged: the node's reply (a `Report`, an
    /// `Info`) is what confirms it. `label` is what the log calls it (`set power-relay = on`).
    ///
    /// The gateway holds two commands per node (four in all). A `Set` it has no room for waits
    /// on this host ([`PropMirror::waiting`]) and follows as the node takes what is queued; while
    /// sets of a node wait, a new one joins them, so they reach the node in the order asked for.
    fn queue_cmd(&mut self, out: &mut Vec<Output>, node: u32, cmd: &NodeCmd<'_>, label: String) -> Queued {
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let Ok(n) = radio::encode_node_cmd(cmd, &mut env) else {
            return Queued::Refused("it does not fit a radio frame");
        };
        if !self.serial_up {
            return Queued::Refused("gateway serial link is down");
        }
        let taf = TafCmd {
            seq: self.next_taf,
            data: env[..n].to_vec(),
            label,
            set: match cmd {
                NodeCmd::Set { id, .. } => Some(*id),
                _ => None,
            },
            table: matches!(cmd, NodeCmd::Table { .. }),
            told: false,
            taken_back: false,
        };
        self.next_taf += 1;
        if let Some(prop) = taf.set {
            // Only the last value matters: a set of the property still queued is not sent too,
            // and it would hold one of the node's two places (also when this one waits).
            self.drop_queued(out, node, |q| q.set() == Some(prop));
        }
        let behind_waiting = taf.set.is_some()
            && self
                .nodes
                .iter()
                .any(|m| m.entry.addr == node && !m.props.waiting.is_empty());
        if behind_waiting {
            return self.hold(node, TafCmd { told: true, ..taf });
        }
        if self.push_taf(out, node, taf, matches!(cmd, NodeCmd::Time { .. })) {
            Queued::Pushed
        } else {
            // `fail_op` said what became of it.
            Queued::Logged
        }
    }

    /// Send one taf command to the gateway's queue; whether the request went out.
    fn push_taf(&mut self, out: &mut Vec<Output>, node: u32, taf: TafCmd, time: bool) -> bool {
        let data = taf.data.clone();
        let op = MgmtOp::QueuePush {
            node_addr: node,
            // The node takes the time as "now" when it arrives: one that waited for the node's
            // next uplink would set its clock back by the wait, for the 12 hours until it asks
            // again. So it lapses soon (it rides the uplinks that follow the asking `NodeInfo`);
            // a node that missed it asks again with its next one.
            ttl: if time { TIME_TTL_S } else { 0 },
            data: &data,
        };
        self.issue(
            out,
            OpKind::QueuePush {
                node,
                shell: None,
                time,
                cmd: Some(taf),
            },
            op,
            None,
        )
        .is_some()
    }

    /// Keep a `Set` the gateway has no room for, in the order it was asked for. A set of the same
    /// property still waiting is replaced by the newer of the two (only the last value matters), and
    /// one that a newer set has passed on its way to the gateway is not kept: it would arrive after
    /// it, and the node would end on the old value.
    fn hold(&mut self, node: u32, taf: TafCmd) -> Queued {
        let tick = self.tick;
        let newer = |c: &TafCmd| c.set.is_some() && c.set == taf.set && c.seq > taf.seq;
        let passed = self.pending_mgmt.iter().any(
            |p| matches!(&p.op, OpKind::QueuePush { node: n, cmd: Some(c), .. } if *n == node && !c.taken_back && newer(c)),
        );
        let Some(m) = self.nodes.iter_mut().find(|m| m.entry.addr == node) else {
            return Queued::Refused("unknown node");
        };
        if passed || m.props.queued.iter().any(|q| newer(&q.cmd)) {
            return Queued::Refused("a newer value is on its way");
        }
        let waiting = &mut m.props.waiting;
        if let Some(same) = waiting.iter_mut().find(|w| w.set == taf.set) {
            if taf.seq > same.seq {
                // The newer value, in the older one's place.
                *same = TafCmd { seq: same.seq, ..taf };
            }
            return Queued::Waiting;
        }
        if waiting.len() >= WAITING_SETS {
            return Queued::Refused("too many sets already wait for the node");
        }
        let at = waiting.partition_point(|w| w.seq < taf.seq);
        waiting.insert(at, taf);
        m.props.waiting_tried = tick;
        Queued::Waiting
    }

    /// Forget what the gateway's queue holds, as it may have started over: its item numbers with it,
    /// and one kept would name another command soon. The sets in it go to the gateway again after
    /// the next listing (a value set twice is the same value); a node asks for the time and for a
    /// `Describe` by itself.
    fn requeue(&mut self, out: &mut Vec<Output>, why: &str) {
        for i in 0..self.nodes.len() {
            let node = self.nodes[i].entry.addr;
            self.nodes[i].props.describe_asked = false;
            for q in std::mem::take(&mut self.nodes[i].props.queued) {
                if q.cmd.set.is_some() {
                    self.on_taf_refused(out, node, q.cmd, mgmt::MGMT_FULL, why);
                }
            }
        }
    }

    /// Push the oldest waiting set of every node that has one and no push under way: called when
    /// the gateway's queue may have room again (an item left it, a listing came, time passed).
    fn push_waiting(&mut self, out: &mut Vec<Output>) {
        for i in 0..self.nodes.len() {
            let node = self.nodes[i].entry.addr;
            if self.nodes[i].props.waiting.is_empty()
                || self.pending_mgmt.iter().any(
                    |p| matches!(&p.op, OpKind::QueuePush { node: n, cmd: Some(c), .. } if *n == node && c.set.is_some()),
                )
            {
                continue;
            }
            let taf = self.nodes[i].props.waiting.remove(0);
            self.nodes[i].props.waiting_tried = self.tick;
            // A request that cannot go out (the link went down under it) comes back through
            // `fail_op`, which holds the set again.
            self.push_taf(out, node, taf, false);
        }
    }

    /// Drop the taf commands of `node` in the gateway's queue that `which` picks, as a newer one
    /// replaces them (best effort: one the node takes meanwhile is taken, the newer follows).
    fn drop_queued(&mut self, out: &mut Vec<Output>, node: u32, which: impl Fn(&QueuedCmd) -> bool) {
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node) else {
            return;
        };
        let old: Vec<u16> = self.nodes[i]
            .props
            .queued
            .iter()
            .filter(|q| which(q))
            .map(|q| q.item)
            .collect();
        if old.is_empty() {
            return;
        }
        self.nodes[i].props.queued.retain(|q| !which(q));
        for item in old {
            self.issue(
                out,
                OpKind::QueueDropStale,
                MgmtOp::QueueDrop {
                    node_addr: node,
                    item: Some(item),
                },
                None,
            );
        }
        self.node_changed(out, i);
    }

    /// Ask a node for its `NodeInfo`, as nothing says which table it has, once: until it answers, or until the request
    /// is lost.
    fn ask_to_describe(&mut self, out: &mut Vec<Output>, node: u32) {
        let mirror = |s: &mut Self| s.nodes.iter().position(|n| n.entry.addr == node);
        let Some(i) = mirror(self).filter(|&i| !self.nodes[i].props.describe_asked) else {
            return;
        };
        // Before the request: one that fails at once takes it back (`on_taf_refused`).
        self.nodes[i].props.describe_asked = true;
        if matches!(
            self.queue_cmd(out, node, &NodeCmd::Describe, "describe".into()),
            Queued::Refused(_)
        ) && let Some(i) = mirror(self)
        {
            self.nodes[i].props.describe_asked = false;
        }
    }

    /// Send `node` the wall-clock time (this host's clock and UTC offset), which it asked for in
    /// its `NodeInfo`.
    fn queue_time(&mut self, out: &mut Vec<Output>, node: u32) {
        // One time sync queued at a time: an older one still waiting would arrive after this one
        // and set the clock back.
        self.drop_queued(out, node, |q| q.time);
        let now = chrono::Local::now();
        let unix = u32::try_from(now.timestamp()).unwrap_or(0);
        let utc_offset_min = (now.offset().local_minus_utc() / 60) as i16;
        let cmd = NodeCmd::Time { unix, utc_offset_min };
        if self.queue_cmd(out, node, &cmd, "time sync".into()) == Queued::Pushed {
            out.push(Output::Event(Event::Log(format!(
                "time sync queued for node {} (UTC{utc_offset_min:+} min)",
                topics::node_hex(node)
            ))));
        }
    }

    /// `nodes/{addr}/set/{prop}`: validate against the node's table and queue a `Set`. The
    /// node's next `Report` (on the property's `state` topic) confirms it; a refusal is logged.
    fn on_set_req(&mut self, node: u32, name: &str, data: &[u8], out: &mut Vec<Output>) {
        let refuse = |out: &mut Vec<Output>, why: &str| {
            out.push(Output::Event(Event::Log(format!(
                "refusing set {name} on {}: {why}",
                topics::node_hex(node)
            ))));
        };
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node) else {
            return refuse(out, "unknown node");
        };
        let Some(table) = self.nodes[i].table else {
            let fingerprint = self.nodes[i].fingerprint;
            if fingerprint == NO_TABLE {
                self.ask_to_describe(out, node);
            } else {
                self.want_table(node, out);
            }
            // (It may have been known already to somebody else in this process.)
            let asked = self.nodes[i].props.describe_asked
                || (fingerprint != NO_TABLE && self.nodes[i].fetch.spoilt < SPOILT);
            return refuse(
                out,
                if asked {
                    "its properties are not known yet (it has been asked to describe itself)"
                } else {
                    "its properties are not known, and it cannot be asked now"
                },
            );
        };
        let Some(prop) = table.prop_named(name) else {
            return refuse(out, &format!("a `{}` has no property `{name}`", table.name));
        };
        if !prop.access.settable_over_radio() {
            return refuse(out, "not settable over the radio");
        }
        let value = match payload::parse_set(&prop.ty, data) {
            Ok(v) => v,
            Err(e) => return refuse(out, &e),
        };
        let label = format!("set {name} = {}", prop.ty.display(value));
        let cmd = NodeCmd::Set {
            table: table::mark(table.fingerprint),
            id: prop.id,
            value,
        };
        match self.queue_cmd(out, node, &cmd, label.clone()) {
            Queued::Pushed => out.push(Output::Event(Event::Log(format!(
                "{label} queued for node {}",
                topics::node_hex(node)
            )))),
            Queued::Waiting => {
                out.push(Output::Event(Event::Log(format!(
                    "{label} waits for node {} (behind the sets its queue on the gateway had no room for)",
                    topics::node_hex(node)
                ))));
                // Counted in the node's `queued`.
                self.node_changed(out, i);
            }
            Queued::Refused(why) => refuse(out, why),
            Queued::Logged => {}
        }
    }

    /// Take back the set of a property that waits for the node: here, in the gateway's queue, or on
    /// its way to that.
    fn on_take_back(&mut self, node: u32, name: &str, out: &mut Vec<Output>) {
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node) else {
            return;
        };
        let Some(prop) = self.nodes[i].table.and_then(|t| t.prop_named(name)) else {
            return;
        };
        let of_prop = |set: Option<u8>| set == Some(prop.id);
        let queued = self.nodes[i].props.queued.iter().any(|q| of_prop(q.set()));
        let waiting = &mut self.nodes[i].props.waiting;
        let before = waiting.len();
        waiting.retain(|taf| !of_prop(taf.set));
        let held = waiting.len() < before;
        let mut asked = false;
        for p in &mut self.pending_mgmt {
            if let OpKind::QueuePush {
                node: n,
                cmd: Some(taf),
                ..
            } = &mut p.op
                && *n == node
                && of_prop(taf.set)
            {
                taf.taken_back = true;
                asked = true;
            }
        }
        self.drop_queued(out, node, |q| of_prop(q.set()));
        if held {
            self.node_changed(out, i);
        }
        if held || asked || queued {
            out.push(Output::Event(Event::Log(format!(
                "set {name} for node {} taken back",
                topics::node_hex(node)
            ))));
        }
    }

    /// A taf command the gateway did not take (`result`: its management code; `error`: the same
    /// in words, or why the request never reached it). A `Set` refused for lack of room waits on
    /// this host; everything else is logged and gone (a `Time` would arrive late, a `Describe`
    /// is asked again with the node's next unknown value).
    fn on_taf_refused(&mut self, out: &mut Vec<Output>, node: u32, mut taf: TafCmd, result: u8, error: &str) {
        if taf.taken_back {
            return;
        }
        let label = taf.label.clone();
        if taf.set.is_some() && result == mgmt::MGMT_FULL {
            let told = std::mem::replace(&mut taf.told, true);
            let held = self.hold(node, taf);
            if held == Queued::Waiting
                && let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node)
            {
                self.node_changed(out, i);
            }
            match held {
                Queued::Refused(why) => out.push(Output::Event(Event::Log(format!(
                    "{label} for node {} dropped: {why}",
                    topics::node_hex(node)
                )))),
                _ if told => {}
                _ => out.push(Output::Event(Event::Log(format!(
                    "{label} waits for node {}: {}",
                    topics::node_hex(node),
                    if payload::mgmt_error_str(result) == Some(error) {
                        "its queue on the gateway is full"
                    } else {
                        error
                    }
                )))),
            }
            return;
        }
        if let Some(m) = self.nodes.iter_mut().find(|m| m.entry.addr == node)
            && taf.set.is_none()
        {
            // A lost `Describe` must be asked again.
            m.props.describe_asked = false;
        }
        out.push(Output::Event(Event::Log(format!(
            "{label} for node {} not queued: {error}",
            topics::node_hex(node)
        ))));
    }

    /// One remote-shell response chunk from a node → the MQTT dialog + frontend.
    fn on_shell_chunk(&mut self, src: u32, chunk: &radio::NodeShellChunk<'_>, out: &mut Vec<Output>) {
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == src) else {
            return;
        };
        let Some(pi) = self.nodes[i]
            .pending
            .iter()
            .position(|p| p.cmd_id == chunk.cmd_id)
        else {
            out.push(Output::Event(Event::Log(format!(
                "node {}: shell chunk for unknown cmd_id {}",
                topics::node_hex(src),
                chunk.cmd_id
            ))));
            return;
        };
        // A reply chunk proves the command reached the node, whatever the gateway reported. When
        // the node's ACK of the downlink was lost (another node transmitting over it), the
        // gateway keeps the item and sends it again after every uplink of that node, each chunk
        // of this reply included, though the node does not listen mid-reply: every attempt holds
        // the gateway's single radio loop out of receive for up to ~0.5 s, long enough to starve
        // the other nodes' uplinks (bench 2026-10-19: in a two-node soak 44 of 118 shell
        // downlinks went unconfirmed, and the other node's clicks and replies were lost behind
        // the retries). So drop it from the queue now (the node's dedup answers a copy that
        // still gets through).
        let item = self.nodes[i].pending[pi].item;
        let left = self.nodes[i].left_queue(item);
        if left {
            self.issue(
                out,
                OpKind::QueueDropStale,
                MgmtOp::QueueDrop {
                    node_addr: src,
                    item: Some(item),
                },
                None,
            );
        }
        let gap = self.nodes[i].pending[pi].next_chunk != chunk.chunk;
        if gap {
            self.nodes[i].pending[pi].truncated = true;
        }
        self.nodes[i].pending[pi].next_chunk = chunk.chunk.wrapping_add(1);
        // The reply timeout counts from the last sign of life: a long streamed reply is cut
        // only once the node goes quiet. A chunk also proves the command delivered, should its
        // `TX_DELIVERED` report come later (or be lost).
        self.nodes[i].pending[pi].delivered_tick = Some(self.tick);
        let rsp = payload::ShellRsp {
            id: self.nodes[i].pending[pi].rpc.clone(),
            chunk: chunk.chunk,
            text: chunk.text.to_string(),
            done: chunk.last,
            result: chunk.result,
            truncated: self.nodes[i].pending[pi].truncated,
            error: None,
        };
        out.push(Output::Publish {
            topic: topics::node_shell_rsp(&self.prefix, src),
            payload: json(&rsp),
            retain: false,
        });
        out.push(Output::Event(Event::Shell { node: src, rsp }));
        if chunk.last {
            self.nodes[i].pending.remove(pi);
            self.publish_pending(out, i);
        } else if left {
            self.node_changed(out, i);
        }
    }

    fn on_radio_stat(&mut self, stat: RadioStat, out: &mut Vec<Output>) {
        let ts = now_ts();
        match stat {
            RadioStat::Channel { channel, rssi } => {
                self.last_ambient = Some((rssi, channel));
                out.push(Output::Event(Event::Radio(RadioSample::Ambient {
                    dbm: rssi,
                    channel,
                })));
                out.push(Output::Publish {
                    topic: topics::radio_rssi(&self.prefix),
                    payload: json(&payload::RadioRssi {
                        dbm: rssi,
                        channel,
                        ts,
                    }),
                    retain: false,
                });
            }
            RadioStat::Tx {
                dest,
                item,
                outcome,
                ack_rssi,
            } => {
                out.push(Output::Event(Event::Radio(RadioSample::Tx {
                    dest,
                    delivered: outcome == mgmt::TX_DELIVERED,
                })));
                out.push(Output::Publish {
                    topic: topics::radio_tx(&self.prefix),
                    payload: json(&payload::RadioTx {
                        dest: topics::node_hex(dest),
                        item,
                        outcome: payload::tx_outcome_str(outcome).into(),
                        ack_rssi,
                        ts,
                    }),
                    retain: false,
                });
                if item != 0 {
                    self.on_queue_outcome(dest, item, outcome, out);
                }
            }
            RadioStat::KeyRenewed { node } => {
                let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node) else {
                    return;
                };
                // The end first: a client that waits for it must not see the node's `renewing`
                // go before it, which is what a request lost with the dongle's RAM looks like.
                out.push(Output::Publish {
                    topic: topics::node_key_renewed(&self.prefix, node),
                    payload: json(&payload::KeyRenewed { ts }),
                    retain: false,
                });
                self.nodes[i].entry.renewing = false;
                self.node_changed(out, i);
            }
            RadioStat::JoinRefused { node } => {
                if self.pairing_until.is_none() {
                    return; // a window that was cancelled here meanwhile
                }
                let name = self
                    .nodes
                    .iter()
                    .find(|n| n.entry.addr == node && !n.entry.name.is_empty())
                    .map_or(String::new(), |n| format!(" ({})", n.entry.name));
                out.push(Output::Event(Event::Log(format!(
                    "node {}{name} asks to pair, but it is registered: remove it first",
                    topics::node_hex(node)
                ))));
                self.pairing_refused = Some(node);
                self.publish_pairing(out, None);
            }
        }
    }

    /// A queue item left the gateway (delivered) or died (expired / kept for retry).
    fn on_queue_outcome(&mut self, node: u32, item: u16, outcome: u8, out: &mut Vec<Output>) {
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node) else {
            return;
        };
        if matches!(outcome, mgmt::TX_DELIVERED | mgmt::TX_EXPIRED) {
            if self.nodes[i].left_queue(item) {
                self.node_changed(out, i);
            }
            // An item left the gateway's queue: room for a waiting set (of any node: the queue
            // has a total too).
            self.push_waiting(out);
        }
        match outcome {
            mgmt::TX_DELIVERED => {
                if let Some(p) = self.nodes[i].pending.iter_mut().find(|p| p.item == item) {
                    p.delivered_tick = Some(self.tick);
                }
                // Stays in `pending` until the node's reply completes (the dialog's
                // "pending" marker covers queued *and* awaiting-reply).
            }
            mgmt::TX_EXPIRED => {
                if let Some(pi) = self.nodes[i].pending.iter().position(|p| p.item == item) {
                    let p = self.nodes[i].pending.remove(pi);
                    // An item whose transmit went unacknowledged (the node may have run it, only its ACK
                    // lost) lapses the same way: say what is known.
                    self.shell_error(out, node, &p, "queue TTL expired without a confirmed delivery");
                    self.publish_pending(out, i);
                }
            }
            _ => {} // not-delivered/busy/duty: the gateway retries on the next uplink
        }
    }

    // ---- management replies -----------------------------------------------------

    fn on_mgmt_chunk(
        &mut self,
        req_id: u16,
        result: u8,
        chunk: u16,
        last: bool,
        data: Vec<u8>,
        out: &mut Vec<Output>,
    ) {
        let Some(idx) = self.pending_mgmt.iter().position(|p| p.req_id == req_id) else {
            if last && self.late_pairing == Some(req_id) {
                self.late_pairing = None;
                self.on_late_pairing(result, &data, out);
            }
            return; // otherwise stale/unknown (e.g. a timed-out op answering late)
        };
        {
            let p = &mut self.pending_mgmt[idx];
            if p.next_chunk != chunk {
                p.truncated = true;
            }
            p.next_chunk = chunk.wrapping_add(1);
            p.data.extend_from_slice(&data);
        }
        if !last {
            return;
        }
        let done = self.pending_mgmt.remove(idx);
        self.on_mgmt_done(done, result, out);
        self.send_next_mgmt(out);
    }

    fn on_mgmt_done(&mut self, p: PendingMgmt, result: u8, out: &mut Vec<Output>) {
        let err = payload::mgmt_error_str(result);
        match (&p.op, err) {
            // ---- happy paths ----
            (OpKind::Describe, None) => {
                if let Ok(info) = postcard::from_bytes::<tower_protocol::mgmt::DeviceInfo>(&p.data) {
                    // A reply that decoded carried our schema tag (a foreign one is never
                    // decoded). Carries `firmware_version` too, so the status no longer depends
                    // on having seen a boot Hello.
                    self.describe = DeviceInfoOwned::from(info);
                    self.publish_status(out);
                }
                // Band + channel are what a cable-provisioned node must be told
                // (`nodes add --port`): without them it was provisioned onto band 0 /
                // channel 0 whatever the gateway ran, unreachable on us915 or ch 1/2.
                self.rpc_ok(
                    out,
                    &p,
                    serde_json::json!({
                        "gateway": topics::node_hex(self.describe.addr),
                        "band": self.describe.band,
                        "channel": self.describe.channel,
                    }),
                );
            }
            (OpKind::NodeList, None) if p.truncated => {
                // A lost chunk: the records around the gap are spliced from two halves, and a
                // node missing from the list proves nothing. Merging would drop live nodes
                // (clearing their retained topics, ending their dialogs) or mirror garbage, so
                // the mirror stays as it is (and the startup sync pending) and the registry is
                // listed again: a lost chunk is a transient. A few times in a row at most, so a
                // link that keeps losing them can't loop; the next refresh tries again.
                self.rpc_err(
                    out,
                    &p,
                    "the device's answer arrived incomplete (a chunk was lost)",
                );
                self.list_gaps = self.list_gaps.saturating_add(1);
                if self.list_gaps <= LIST_GAP_RETRIES
                    && !self.pending_mgmt.iter().any(|q| matches!(q.op, OpKind::NodeList))
                {
                    self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
                }
            }
            (OpKind::NodeList, None) => {
                self.list_gaps = 0;
                let entries: Vec<NodeEntry> = parse_records(&p.data);
                let owned: Vec<NodeEntryOwned> = entries.into_iter().map(Into::into).collect();
                self.merge_registry(owned, out);
                let data = serde_json::to_value(self.node_payloads()).unwrap_or_default();
                self.rpc_ok(out, &p, data);
                if !self.registry_synced {
                    // The startup sync landed: replay what arrived before it (still
                    // unregistered senders are dropped now).
                    self.registry_synced = true;
                    for u in std::mem::take(&mut self.held) {
                        self.on_uplink(u, out);
                    }
                }
            }
            (OpKind::NodeAdd { id, name, replaces }, None) => {
                out.push(Output::Event(Event::Log(format!(
                    "node {} added ({name})",
                    topics::node_hex(*id)
                ))));
                let flags = if name.is_empty() {
                    mgmt::NODE_FLAG_UNNAMED
                } else {
                    0
                };
                self.provisional_node(*id, name, flags);
                // A (re-)added key may come with a counter that restarted: forget the old one.
                if let Some(n) = self.nodes.iter_mut().find(|n| n.entry.addr == *id) {
                    n.last_counter = None;
                }
                self.rpc_ok(out, &p, serde_json::json!({ "replaced": replaces }));
                self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
            }
            (OpKind::NodeRemove { id }, None) => {
                let id = *id;
                let at = self.nodes.iter().position(|n| n.entry.addr == id);
                let gone = at.map(|i| self.nodes.remove(i));
                self.node_gone(out, id, gone.as_ref());
                self.clear_tables(out);
                self.emit_registry(out);
                self.rpc_ok(out, &p, serde_json::Value::Null);
            }
            (OpKind::NodeUpdate { .. }, None) => {
                self.rpc_ok(out, &p, serde_json::Value::Null);
                self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
            }
            (OpKind::RevealKey { id }, None) => match postcard::from_bytes::<NodeKey>(&p.data) {
                Ok(k) => {
                    let hex: String = k.key.iter().map(|b| format!("{b:02x}")).collect();
                    // The counter floors travel with the key: a `node_add` of it elsewhere
                    // passes them back (the firmware's NodeAdd docs).
                    self.rpc_ok(
                        out,
                        &p,
                        serde_json::json!({
                            "addr": topics::node_hex(*id),
                            "key": hex,
                            "tx_floor": k.tx_floor,
                            "rx_floor": k.rx_floor,
                        }),
                    );
                }
                Err(_) => self.rpc_err(out, &p, "malformed key record"),
            },
            (OpKind::RenewKey { id }, None) => {
                if let Some(i) = self.nodes.iter().position(|n| n.entry.addr == *id) {
                    self.nodes[i].entry.renewing = true;
                    self.node_changed(out, i);
                }
                self.rpc_ok(out, &p, serde_json::Value::Null);
            }
            (OpKind::PairingOpen, None) => {
                // Delayed resolution: a node joined (`on_paired` publishes the join).
                let ours = self.pairing_req == Some(p.req_id);
                if ours {
                    self.pairing_req = None;
                    self.pairing_until = None;
                }
                let joined = postcard::from_bytes::<Paired>(&p.data).ok();
                match joined {
                    Some(j) => {
                        let hex = self.on_paired(j, false, out);
                        self.rpc_ok(out, &p, serde_json::json!({ "joined": hex }));
                    }
                    None => {
                        out.push(Output::Event(Event::Log("pairing window resolved".into())));
                        if ours {
                            self.publish_pairing(out, None);
                        }
                        self.rpc_ok(out, &p, serde_json::json!({ "joined": null }));
                        self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
                    }
                }
            }
            (OpKind::PairingCancel, None) => self.rpc_ok(out, &p, serde_json::Value::Null),
            (
                OpKind::QueuePush {
                    node,
                    shell,
                    time,
                    cmd,
                },
                None,
            ) => {
                let node = *node;
                match postcard::from_bytes::<QueueId>(&p.data) {
                    Ok(qid) => {
                        if let Some(cmd) = cmd
                            && let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node)
                        {
                            self.nodes[i].props.queued.push(QueuedCmd {
                                item: qid.item,
                                time: *time,
                                cmd: cmd.clone(),
                            });
                            self.node_changed(out, i);
                            if cmd.taken_back {
                                self.drop_queued(out, node, |q| q.item == qid.item);
                            }
                            // The gateway had room: the next waiting set may fit too.
                            self.push_waiting(out);
                        }
                        if let Some(origin) = shell
                            && let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node)
                        {
                            let ttl = match origin.ttl {
                                0 => DEFAULT_QUEUE_TTL,
                                t => t as u64,
                            };
                            self.nodes[i].pending.push(PendingShell {
                                item: qid.item,
                                rpc: origin.rpc.clone(),
                                line: origin.line.clone(),
                                cmd_id: origin.cmd_id,
                                delivered_tick: None,
                                queued: true,
                                expires_tick: self.tick + ttl + SHELL_TTL_GRACE_TICKS,
                                next_chunk: 0,
                                truncated: false,
                            });
                            self.publish_pending(out, i);
                        }
                        self.rpc_ok(out, &p, serde_json::json!({ "ref": qid.item }));
                    }
                    Err(_) => self.rpc_err(out, &p, "malformed queue id"),
                }
            }
            (OpKind::QueueList, None) => {
                let entries: Vec<QueueEntry> = parse_records(&p.data);
                let list: Vec<serde_json::Value> = entries
                    .iter()
                    .map(|e| {
                        serde_json::json!({
                            "addr": topics::node_hex(e.node_addr),
                            "ref": e.item,
                            "age": e.age,
                            "ttl": e.ttl,
                        })
                    })
                    .collect();
                self.rpc_ok(out, &p, serde_json::Value::Array(list));
            }
            (OpKind::QueueSync, None) => {
                // A truncated list can't prove an item absent: skip rather than fail
                // live commands on a chunk loss; the next resync tries again.
                if !p.truncated {
                    let entries: Vec<QueueEntry> = parse_records(&p.data);
                    let device: Vec<(u32, u16)> = entries.iter().map(|e| (e.node_addr, e.item)).collect();
                    self.reconcile_queue(&device, out);
                    // What the gateway holds is known again: waiting sets may fit.
                    self.push_waiting(out);
                }
            }
            (OpKind::QueueDrop { node, item, .. }, None) => {
                let (node, item) = (*node, *item);
                // The mirror was pruned when the drop was asked for. A shell line that was on its
                // way to the gateway then has come into the mirror since, and went with the queue.
                if item.is_none() {
                    self.drop_pending(out, node, None);
                }
                self.rpc_ok(out, &p, serde_json::Value::Null);
                // Room for the sets that were asked for since.
                self.push_waiting(out);
            }
            // Best effort (the item's TTL is the backstop); one dropped makes room for a set
            // waiting in the bridge.
            (OpKind::QueueDropStale, None) => self.push_waiting(out),
            (OpKind::QueueDropStale, Some(_)) => {}
            (OpKind::StatsConfig, None) => self.rpc_ok(out, &p, serde_json::Value::Null),
            // ---- refusals ----
            (OpKind::PairingOpen, Some(e)) => {
                self.end_pairing(out, p.req_id);
                if result == mgmt::MGMT_TIMEOUT {
                    // Window expired unjoined: a normal outcome, not an error.
                    self.rpc_ok(out, &p, serde_json::json!({ "joined": null }));
                } else {
                    self.rpc_err(out, &p, e);
                }
            }
            (OpKind::QueuePush { node, shell, cmd, .. }, Some(e)) => {
                let node = *node;
                if let Some(taf) = cmd {
                    self.on_taf_refused(out, node, taf.clone(), result, e);
                }
                if let Some(origin) = shell {
                    // The shell's generic failure, as for every bridge-reported end: the
                    // dongle's management code is another code space (`MGMT_FULL` = 4 and
                    // `MGMT_BUSY` = 5 would read as shell results; 5 is the shell's "denied").
                    // The reason is in `error`.
                    let rsp = payload::ShellRsp {
                        id: origin.rpc.clone(),
                        chunk: 0,
                        text: String::new(),
                        done: true,
                        result: 1,
                        truncated: false,
                        error: Some(e.to_string()),
                    };
                    out.push(Output::Publish {
                        topic: topics::node_shell_rsp(&self.prefix, node),
                        payload: json(&rsp),
                        retain: false,
                    });
                    out.push(Output::Event(Event::Shell { node, rsp }));
                }
                self.rpc_err(out, &p, e);
            }
            (OpKind::QueueSync, Some(e)) => out.push(Output::Event(Event::Log(format!(
                "queue resync refused by the gateway: {e}"
            )))),
            (OpKind::QueueDrop { dropped, .. }, Some(e)) => {
                if *dropped && result == mgmt::MGMT_NOT_FOUND {
                    self.rpc_ok(out, &p, serde_json::Value::Null);
                } else {
                    self.rpc_err(out, &p, e);
                }
            }
            (OpKind::NodeUpdate { .. }, Some(e)) => {
                // The mirror took the new name when the update was sent: restore it from the
                // device.
                self.rpc_err(out, &p, e);
                self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
            }
            (OpKind::NodeRemove { .. }, Some(e)) => {
                // Not there: it left while this side did not hear of it (the answer to an earlier
                // `node_remove` was lost), and its topics are still to be cleared.
                self.rpc_err(out, &p, e);
                self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
            }
            (_, Some(e)) => self.rpc_err(out, &p, e),
        }
        if p.truncated {
            out.push(Output::Event(Event::Log(format!(
                "management reply {} arrived truncated (chunk gap)",
                p.req_id
            ))));
        }
    }

    // ---- MQTT → engine ----------------------------------------------------------

    fn on_mqtt(&mut self, topic: &str, data: &[u8], retain: bool, out: &mut Vec<Output>) {
        let inbound = topics::classify(&self.prefix, topic);
        if inbound == topics::Inbound::Other || data.is_empty() {
            return; // not ours / an empty publish (e.g. a retained-command clear echoing back)
        }
        if retain {
            // A *stored* retained message, replayed by the broker on (re)subscribe: run it
            // and it re-runs on every reconnect, forever (a retained `node_remove`, a
            // retained shell line). Live deliveries carry retain=0, so a retained publish
            // already ran once when it was sent: refuse the replay and clear the stored copy.
            out.push(Output::Event(Event::Log(format!(
                "ignoring a retained command on {topic} (commands must not be retained); clearing it"
            ))));
            out.push(Output::Publish {
                topic: topic.to_string(),
                payload: Vec::new(),
                retain: true,
            });
            return;
        }
        if data.len() > MAX_COMMAND_PAYLOAD {
            out.push(Output::Event(Event::Log(format!(
                "ignoring an oversized command on {topic} ({} B > {MAX_COMMAND_PAYLOAD} B)",
                data.len()
            ))));
            return;
        }
        match inbound {
            topics::Inbound::Cmd => match serde_json::from_slice::<RpcRequest>(data) {
                Ok(req) => {
                    if self.accept_request_id(&req.id, topic, out) {
                        self.on_rpc(req, RpcOrigin::Mqtt, out);
                    }
                }
                Err(e) => out.push(Output::Event(Event::Log(format!("bad RPC payload: {e}")))),
            },
            topics::Inbound::ShellReq(node) => match serde_json::from_slice::<payload::ShellReq>(data) {
                Ok(req) => {
                    if self.accept_request_id(&req.id, topic, out) {
                        self.on_shell_req(node, req, out);
                    }
                }
                Err(e) => out.push(Output::Event(Event::Log(format!("bad shell request: {e}")))),
            },
            topics::Inbound::Set(node, prop) => self.on_set_req(node, &prop, data, out),
            topics::Inbound::Other => {}
        }
    }

    /// Gate an MQTT request id. A malformed one is refused (it would be echoed into a
    /// response topic and payload; see [`payload::valid_request_id`]; with no safe topic
    /// to answer on, the request is dropped with a log line). A QoS-1 *redelivery* of an id
    /// already handled is dropped too: at-least-once would otherwise run a shell command,
    /// a removal or a pairing window twice.
    fn accept_request_id(&mut self, id: &str, topic: &str, out: &mut Vec<Output>) -> bool {
        if !payload::valid_request_id(id) {
            out.push(Output::Event(Event::Log(format!(
                "ignoring a request on {topic}: invalid id (want 1..={} chars of [A-Za-z0-9_.-])",
                payload::MAX_REQUEST_ID
            ))));
            return false;
        }
        if self.recent_ids.iter().any(|r| r == id) {
            out.push(Output::Event(Event::Log(format!(
                "ignoring duplicate request {id} on {topic} (MQTT redelivery)"
            ))));
            return false;
        }
        if self.recent_ids.len() >= RECENT_IDS {
            self.recent_ids.pop_front();
        }
        self.recent_ids.push_back(id.to_string());
        true
    }

    /// Validate a node name for `node_add` / `node_rename`: the host is the only writer
    /// (the gateway firmware stores whatever it is given): 1..=`MAX_NODE_NAME` bytes of
    /// printable text ([`printable_name`]), not a node-address lookalike (`<node>`
    /// arguments resolve hex first, so such a name could never be addressed), and unique:
    /// name lookup takes the first match, so a duplicate would silently shadow (and
    /// misroute commands meant for) one of the two.
    ///
    /// The name is checked as stored, in NFC ([`nfc`]); one that differs from another node's
    /// only in case or Unicode form is refused too, as it would look the same in a list.
    fn check_name(&self, name: &str, addr: u32) -> Result<(), String> {
        if name.is_empty() {
            return Err("name is empty".into());
        }
        if name.len() > mgmt::MAX_NODE_NAME {
            return Err(format!(
                "name is {} bytes, at most {} (a letter such as č or ů takes 2)",
                name.len(),
                mgmt::MAX_NODE_NAME
            ));
        }
        if !printable_name(name) {
            return Err("name must be printable text (no control characters)".into());
        }
        if topics::parse_node_hex(name).is_some() {
            return Err("name must not look like a node address (0xHHHHHHHH)".into());
        }
        if let Some(other) = self
            .nodes
            .iter()
            .find(|n| n.entry.addr != addr && n.entry.name == name)
        {
            return Err(format!(
                "name \"{name}\" is already used by {}",
                topics::node_hex(other.entry.addr)
            ));
        }
        let folded = fold(name);
        if let Some(other) = self
            .nodes
            .iter()
            .find(|n| n.entry.addr != addr && fold(&n.entry.name) == folded)
        {
            return Err(format!(
                "name \"{name}\" is too close to \"{}\" of {} (only case or Unicode form differs)",
                other.entry.name,
                topics::node_hex(other.entry.addr)
            ));
        }
        Ok(())
    }

    /// Enqueue one remote-shell line for `node` (from `nodes/{id}/shell/req`).
    pub fn on_shell_req(&mut self, node: u32, req: payload::ShellReq, out: &mut Vec<Output>) {
        let fail = |engine: &Engine, out: &mut Vec<Output>, error: &str| {
            let rsp = payload::ShellRsp {
                id: req.id.clone(),
                chunk: 0,
                text: String::new(),
                done: true,
                result: 1,
                truncated: false,
                error: Some(error.to_string()),
            };
            out.push(Output::Publish {
                topic: topics::node_shell_rsp(&engine.prefix, node),
                payload: json(&rsp),
                retain: false,
            });
            out.push(Output::Event(Event::Shell { node, rsp }));
        };
        if self.nodes.iter().all(|n| n.entry.addr != node) {
            return fail(self, out, "unknown node");
        }
        if req.line.len() > radio::RADIO_SHELL_CHUNK {
            return fail(
                self,
                out,
                &format!(
                    "line too long for the radio MTU (max {} bytes)",
                    radio::RADIO_SHELL_CHUNK
                ),
            );
        }
        let cmd_id = self.next_cmd;
        self.next_cmd = self.next_cmd.checked_add(1).filter(|&v| v != 0).unwrap_or(1);
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let Ok(n) = radio::encode_node_cmd(
            &NodeCmd::Shell {
                epoch: self.shell_epoch,
                cmd_id,
                line: &req.line,
            },
            &mut env,
        ) else {
            return fail(self, out, "envelope encode failed");
        };
        let data = env[..n].to_vec();
        let origin = ShellOrigin {
            rpc: req.id.clone(),
            line: req.line.clone(),
            cmd_id,
            ttl: req.ttl,
        };
        // The borrow-carrying op is encoded immediately by `issue`. The enqueue carries no
        // RPC id: its failure (refusal, timeout, link down) answers on `shell/rsp` instead
        // (see `fail_op`).
        let op = MgmtOp::QueuePush {
            node_addr: node,
            ttl: req.ttl,
            data: &data,
        };
        self.issue(
            out,
            OpKind::QueuePush {
                node,
                shell: Some(origin),
                time: false,
                cmd: None,
            },
            op,
            None,
        );
    }

    /// The `gateway/cmd` RPC surface: what the `tower nodes`/`net` client commands
    /// (and the TUI, in-process) drive. `origin` decides where the response goes.
    fn on_rpc(&mut self, req: RpcRequest, origin: RpcOrigin, out: &mut Vec<Output>) {
        let me = RpcRef {
            id: req.id.clone(),
            origin,
        };
        let rpc = Some(me.clone());
        let params = &req.params;
        let node_param = || -> Option<u32> {
            let v = params.get("addr")?.as_str()?;
            topics::parse_node_hex(v).or_else(|| {
                self.nodes
                    .iter()
                    .find(|n| n.entry.name == v)
                    .map(|n| n.entry.addr)
            })
        };
        match req.op.as_str() {
            "describe" => {
                self.issue(out, OpKind::Describe, MgmtOp::Describe, rpc);
            }
            "node_list" => {
                self.issue(out, OpKind::NodeList, MgmtOp::NodeList, rpc);
            }
            "node_add" => {
                // Cable pairing: the client provisioned the node on its own serial
                // port and registers (id, key, name) here, with a freshly minted key (no
                // floors). A key moved from another gateway (a `reveal_key` there) must bring
                // that answer's `tx_floor` / `rx_floor` along, or this gateway may repeat the
                // key's old nonces.
                let id = params
                    .get("addr")
                    .and_then(|v| v.as_str())
                    .and_then(topics::parse_node_hex);
                let key = params.get("key").and_then(|v| v.as_str()).and_then(parse_key_hex);
                let floor = |name: &str| match params.get(name) {
                    None | Some(serde_json::Value::Null) => Some(0),
                    Some(v) => v.as_u64().and_then(|f| u32::try_from(f).ok()),
                };
                let (Some(tx_floor), Some(rx_floor)) = (floor("tx_floor"), floor("rx_floor")) else {
                    return self.rpc_err_direct(
                        out,
                        &me,
                        "node_add: tx_floor / rx_floor must be u32 numbers",
                    );
                };
                let mut name = nfc(params.get("name").and_then(|v| v.as_str()).unwrap_or(""));
                let known = id.and_then(|id| self.nodes.iter().find(|n| n.entry.addr == id));
                let replaces = known.is_some();
                if name.is_empty()
                    && let Some(n) = known
                    && n.entry.flags & mgmt::NODE_FLAG_UNNAMED == 0
                {
                    // Paired again without a word about the name: it keeps the one it has.
                    name = n.entry.name.clone();
                }
                let sleeping = params.get("sleeping").and_then(|v| v.as_bool()).unwrap_or(true);
                let (Some(id), Some(key)) = (id, key) else {
                    return self.rpc_err_direct(out, &me, "node_add needs addr + key (hex)");
                };
                if !name.is_empty()
                    && let Err(e) = self.check_name(&name, id)
                {
                    return self.rpc_err_direct(out, &me, &e);
                }
                let mut flags = if sleeping { mgmt::NODE_FLAG_SLEEPING } else { 0 };
                if name.is_empty() {
                    flags |= mgmt::NODE_FLAG_UNNAMED;
                }
                let op = MgmtOp::NodeAdd {
                    addr: id,
                    key,
                    name: name.as_str(),
                    flags,
                    tx_floor,
                    rx_floor,
                };
                self.issue(
                    out,
                    OpKind::NodeAdd {
                        id,
                        name: name.clone(),
                        replaces,
                    },
                    op,
                    rpc,
                );
            }
            "node_remove" => match node_param() {
                Some(id) => {
                    self.issue(
                        out,
                        OpKind::NodeRemove { id },
                        MgmtOp::NodeRemove { addr: id },
                        rpc,
                    );
                }
                None => self.rpc_err_direct(out, &me, "unknown node"),
            },
            "node_rename" => {
                // Only a mirrored node: the dongle's `NodeUpdate` replaces the flags, so the
                // rename carries the node's own with `unnamed` cleared (sent without flags, the
                // node stayed unnamed and its next `NodeInfo` auto-named over the rename), and
                // `check_name` needs the other names to refuse a duplicate. Before the startup
                // listing lands, every node is unknown here.
                let Some((id, flags)) = node_param().and_then(|id| {
                    self.nodes
                        .iter()
                        .find(|n| n.entry.addr == id)
                        .map(|n| (id, n.entry.flags & !mgmt::NODE_FLAG_UNNAMED))
                }) else {
                    return self.rpc_err_direct(out, &me, "unknown node");
                };
                let Some(name) = params.get("name").and_then(|v| v.as_str()).map(nfc) else {
                    return self.rpc_err_direct(out, &me, "missing name");
                };
                let name = name.as_str();
                if let Err(e) = self.check_name(name, id) {
                    return self.rpc_err_direct(out, &me, &e);
                }
                let op = MgmtOp::NodeUpdate {
                    addr: id,
                    name: Some(name),
                    flags: Some(flags),
                    table: None,
                };
                // Mirror the name now: the node's next `NodeInfo` may land before the gateway
                // answers, and an unnamed mirror would auto-name it over the operator's choice.
                // Only a queued rename, though: one refused up front never reaches the dongle.
                if self.issue(out, OpKind::NodeUpdate { id }, op, rpc).is_some()
                    && let Some(n) = self.nodes.iter_mut().find(|n| n.entry.addr == id)
                {
                    n.entry.name = name.to_string();
                    n.entry.flags = flags;
                }
            }
            "reveal_key" => match node_param() {
                Some(id) => {
                    self.issue(
                        out,
                        OpKind::RevealKey { id },
                        MgmtOp::NodeRevealKey { addr: id },
                        rpc,
                    );
                }
                None => self.rpc_err_direct(out, &me, "unknown node"),
            },
            "renew_key" => match node_param() {
                Some(id) => {
                    self.issue(
                        out,
                        OpKind::RenewKey { id },
                        MgmtOp::NodeRenewKey { addr: id },
                        rpc,
                    );
                }
                None => self.rpc_err_direct(out, &me, "unknown node"),
            },
            "node_add_ota" => {
                if self.pairing_req.is_some() {
                    return self.rpc_err_direct(out, &me, "a pairing window is already open");
                }
                // A cancelled window stays open on the dongle until it takes the cancel and
                // answers the cancelled `PairingOpen`; a new one before that would be refused
                // `busy`, or open while the old answer is still on its way.
                if self
                    .pending_mgmt
                    .iter()
                    .any(|p| matches!(p.op, OpKind::PairingOpen))
                {
                    return self.rpc_err_direct(
                        out,
                        &me,
                        "the cancelled pairing window has not closed yet; try again",
                    );
                }
                let window = params
                    .get("window")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(PAIRING_WINDOW_DEFAULT_S)
                    .clamp(PAIRING_WINDOW_MIN_S, PAIRING_WINDOW_MAX_S) as u16;
                // No key to mint: OTA pairing derives the link key on both ends (X25519).
                // The window shows as open once its request is queued (the dongle answers only
                // when it ends, or at once with a refusal, which closes it again).
                if let Some(req_id) = self.issue_delayed(
                    out,
                    OpKind::PairingOpen,
                    MgmtOp::PairingOpen { window },
                    rpc,
                    window as u64 + PAIRING_SLACK_S,
                ) {
                    self.pairing_req = Some(req_id);
                    self.pairing_until = Some(self.tick + window as u64);
                    self.pairing_refused = None;
                    self.publish_pairing(out, None);
                }
            }
            "reboot" => {
                // A hardware reset through the port's modem lines (on the Radio Dongle they drive
                // the chip's reset, as `tower reset` does), so it also reboots a wedged gateway.
                // Its next `Hello`, a new session, runs the usual reboot resync.
                if !self.serial_up {
                    return self.rpc_err_direct(out, &me, "serial link down");
                }
                out.push(Output::Event(Event::Log(
                    "rebooting the gateway (reset line)".into(),
                )));
                out.push(Output::SerialReset);
                self.rpc_ok_direct(out, &me, serde_json::Value::Null);
            }
            "pairing_cancel" => {
                self.pairing_req = None;
                self.pairing_until = None;
                self.publish_pairing(out, None);
                self.issue(out, OpKind::PairingCancel, MgmtOp::PairingCancel, rpc);
            }
            "queue_list" => {
                // No `addr`: every node's queue. One that names no node is an error, not "all".
                let node = match params.get("addr") {
                    None | Some(serde_json::Value::Null) => 0,
                    Some(_) => match node_param() {
                        Some(node) => node,
                        None => return self.rpc_err_direct(out, &me, "unknown node"),
                    },
                };
                self.issue(out, OpKind::QueueList, MgmtOp::QueueList { node_addr: node }, rpc);
            }
            "queue_drop" => {
                let Some(node) = node_param() else {
                    return self.rpc_err_direct(out, &me, "unknown node");
                };
                // `ref` absent = the node's whole queue. A present one must be a real item
                // id: `as u16` used to truncate 65536+ into some *other* live item.
                let item = match params.get("ref") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(v) => match v.as_u64().and_then(|v| u16::try_from(v).ok()).filter(|&v| v != 0) {
                        Some(it) => Some(it),
                        None => {
                            return self.rpc_err_direct(out, &me, "ref must be a queue item id (1..=65535)");
                        }
                    },
                };
                // Prune the mirror now (the device answer confirms; a NotFound still
                // clears our side, which matches "it isn't queued anymore"). Without a
                // ref the device drops the node's WHOLE queue, so the mirror drops every
                // undelivered entry too: no phantom pendings. Delivered entries are no
                // longer on the device; they stay, awaiting the node's reply.
                self.drop_pending(out, node, item);
                let mut dropped = false;
                if let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node) {
                    // The taf commands go too: those in its queue, the sets that wait here, and
                    // those on their way to it.
                    let before = self.nodes[i].not_delivered();
                    let props = &mut self.nodes[i].props;
                    match item {
                        Some(it) => props.queued.retain(|q| q.item != it),
                        None => {
                            props.queued.clear();
                            dropped = !std::mem::take(&mut props.waiting).is_empty();
                            props.describe_asked = false;
                            for p in &mut self.pending_mgmt {
                                if let OpKind::QueuePush {
                                    node: n,
                                    cmd: Some(taf),
                                    ..
                                } = &mut p.op
                                    && *n == node
                                {
                                    taf.taken_back = true;
                                    dropped = true;
                                }
                            }
                        }
                    }
                    if self.nodes[i].not_delivered() != before {
                        self.node_changed(out, i);
                    }
                }
                self.issue(
                    out,
                    OpKind::QueueDrop { node, item, dropped },
                    MgmtOp::QueueDrop {
                        node_addr: node,
                        item,
                    },
                    rpc,
                );
            }
            "stats_config" => {
                // Absent: the firmware's own `stats-period` default (500 ms).
                let period = params
                    .get("period_ms")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(500)
                    .min(60_000) as u32;
                self.issue(
                    out,
                    OpKind::StatsConfig,
                    MgmtOp::StatsConfig {
                        channel_period_ms: period,
                    },
                    rpc,
                );
            }
            other => self.rpc_err_direct(out, &me, &format!("unknown op \"{other}\"")),
        }
    }

    // ---- housekeeping -------------------------------------------------------------

    fn on_tick(&mut self, out: &mut Vec<Output>) {
        self.tick += 1;
        // Management timeouts.
        let expired: Vec<usize> = self
            .pending_mgmt
            .iter()
            .enumerate()
            .filter(|(_, p)| self.tick >= p.deadline)
            .map(|(i, _)| i)
            .collect();
        let mut resync_queue = false;
        for i in expired.into_iter().rev() {
            let p = self.pending_mgmt.remove(i);
            out.push(Output::Event(Event::Log(format!(
                "management op timed out (req {})",
                p.req_id
            ))));
            // An unanswered enqueue may still have landed on the device (only the reply
            // was lost): reconcile afterwards so such an orphan is dropped, not run with
            // nobody listening, which keeps the "not queued" answer below true. An unanswered
            // drop may never have landed: its dialogs already ended `dequeued`, so the item
            // left queued is just such an orphan.
            resync_queue |= matches!(p.op, OpKind::QueuePush { .. } | OpKind::QueueDrop { .. })
                || (matches!(p.op, OpKind::QueueSync) && self.queue_in_doubt);
            if matches!(p.op, OpKind::PairingOpen) {
                // The window's answer may still come: a late `Paired` is a node the gateway did
                // register, so it is reported when it lands (`on_late_pairing`), not dropped.
                self.late_pairing = Some(p.req_id);
            }
            self.fail_op(out, p.op, Some(p.req_id), p.rpc.as_ref(), NO_ANSWER);
        }
        if resync_queue {
            self.issue(out, OpKind::QueueSync, MgmtOp::QueueList { node_addr: 0 }, None);
        }
        // Waiting sets whose queue report may have been lost: try again now and then.
        let tick = self.tick;
        if self.serial_up
            && self
                .nodes
                .iter()
                .any(|n| !n.props.waiting.is_empty() && tick >= n.props.waiting_tried + WAITING_RETRY_TICKS)
        {
            self.push_waiting(out);
        }
        // A timed-out request, or a `PairingOpen` past its pickup time, frees the slot.
        self.send_next_mgmt(out);
        // The startup registry sync must land eventually: uplinks are held until it does,
        // so a refused/timed-out first NodeList is retried rather than leaving them parked.
        if !self.registry_synced
            && self.serial_up
            && !self.pending_mgmt.iter().any(|p| matches!(p.op, OpKind::NodeList))
        {
            self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
        }
        // Remote-shell timeouts: delivered but never answered; or never delivered and
        // past its queue TTL with no `TX_EXPIRED` report (lost to a missed gateway reboot
        // or link drop), so no pending entry can outlive its TTL.
        for i in 0..self.nodes.len() {
            let node = self.nodes[i].entry.addr;
            let tick = self.tick;
            let (dead, keep): (Vec<PendingShell>, Vec<PendingShell>) =
                std::mem::take(&mut self.nodes[i].pending)
                    .into_iter()
                    .partition(|p| match p.delivered_tick {
                        Some(t) => tick >= t + SHELL_REPLY_TIMEOUT_TICKS,
                        None => tick >= p.expires_tick,
                    });
            self.nodes[i].pending = keep;
            if dead.is_empty() {
                continue;
            }
            for p in &dead {
                let why = if p.delivered_tick.is_some() {
                    "delivered but no reply from the node"
                } else {
                    "queue TTL elapsed with no delivery report from the gateway"
                };
                self.shell_error(out, node, p, why);
            }
            self.publish_pending(out, i);
        }
        // Pairing countdown surface.
        if self.pairing_until.is_some() {
            self.publish_pairing(out, None);
        }
        if self.tick.is_multiple_of(STATS_EVERY_TICKS) {
            self.publish_stats(out);
        }
    }

    // ---- helpers --------------------------------------------------------------------

    /// Allocate a req_id, encode and send `op`, and track the reply. Returns the req_id, or
    /// `None` when the op was failed up front (link down, encode failure) and will never reach
    /// the dongle: a caller that mirrors the op's effect does so only on `Some`.
    fn issue(
        &mut self,
        out: &mut Vec<Output>,
        kind: OpKind,
        op: MgmtOp<'_>,
        rpc: Option<RpcRef>,
    ) -> Option<u16> {
        self.issue_delayed(out, kind, op, rpc, MGMT_TIMEOUT_TICKS)
    }

    fn issue_delayed(
        &mut self,
        out: &mut Vec<Output>,
        kind: OpKind,
        op: MgmtOp<'_>,
        rpc: Option<RpcRef>,
        timeout_ticks: u64,
    ) -> Option<u16> {
        if !self.serial_up {
            // The serial thread drops frames while the port is down: fail now instead of
            // after a timeout (or, for a shell enqueue, never). Engine-internal ops need no
            // answer: the reconnect resync re-issues what matters.
            self.fail_op(out, kind, None, rpc.as_ref(), SERIAL_DOWN);
            return None;
        }
        let req_id = self.next_req;
        self.next_req = self.next_req.checked_add(1).filter(|&v| v != 0).unwrap_or(1);
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        match encode_mgmt(seq, req_id, &op) {
            Some(frame) => {
                self.pending_mgmt.push(PendingMgmt {
                    req_id,
                    op: kind,
                    rpc,
                    data: Vec::new(),
                    next_chunk: 0,
                    truncated: false,
                    deadline: u64::MAX,
                    frame: Some(frame),
                    timeout_ticks,
                    holds_slot_until: u64::MAX,
                });
                self.send_next_mgmt(out);
                Some(req_id)
            }
            None => {
                self.fail_op(out, kind, Some(req_id), rpc.as_ref(), "request encode failed");
                None
            }
        }
    }

    /// Send the oldest waiting request once the dongle's request slot is free. The gateway takes
    /// requests through a one-deep inbox: two sent back to back lose the second (it used to be
    /// the startup queue sync, every time), so one request is out at a time and the rest wait
    /// here in issue order ([`PAIRING_PICKUP_TICKS`] for the one op answered late).
    fn send_next_mgmt(&mut self, out: &mut Vec<Output>) {
        let tick = self.tick;
        if self
            .pending_mgmt
            .iter()
            .any(|p| p.frame.is_none() && tick < p.holds_slot_until)
        {
            return;
        }
        let Some(p) = self.pending_mgmt.iter_mut().find(|p| p.frame.is_some()) else {
            return;
        };
        let frame = p.frame.take().expect("found by frame");
        p.deadline = tick + p.timeout_ticks;
        if matches!(p.op, OpKind::PairingOpen) {
            p.holds_slot_until = tick + PAIRING_PICKUP_TICKS;
        }
        out.push(Output::SerialSend(frame));
    }

    /// The serial link dropped: requests still waiting for the slot were never sent and won't be
    /// (the serial thread drops frames while the port is down), so fail them now. Sent ones wait
    /// out their deadline; the reconnect resync re-issues what the engine needs.
    fn fail_unsent_mgmt(&mut self, out: &mut Vec<Output>) {
        let (unsent, sent): (Vec<PendingMgmt>, Vec<PendingMgmt>) = std::mem::take(&mut self.pending_mgmt)
            .into_iter()
            .partition(|p| p.frame.is_some());
        self.pending_mgmt = sent;
        for p in unsent {
            self.fail_op(out, p.op, Some(p.req_id), p.rpc.as_ref(), SERIAL_DOWN);
        }
    }

    /// The gateway restarted: the requests it had taken and not answered are gone. Those still
    /// waiting for the slot go to it as it is now, but for two kinds. One that drops a single item
    /// of its queue names it by a number of the old session, and would take a new command with that
    /// number. And a set waits with those that were in the queue, so they keep their order.
    fn fail_after_restart(&mut self, out: &mut Vec<Output>) {
        let (gone, unsent): (Vec<PendingMgmt>, Vec<PendingMgmt>) =
            std::mem::take(&mut self.pending_mgmt).into_iter().partition(|p| {
                p.frame.is_none()
                    || match &p.op {
                        OpKind::QueueDropStale | OpKind::QueueDrop { item: Some(_), .. } => true,
                        OpKind::QueuePush { cmd: Some(taf), .. } => taf.set.is_some(),
                        _ => false,
                    }
            });
        self.pending_mgmt = unsent;
        for p in gone {
            self.fail_op(out, p.op, Some(p.req_id), p.rpc.as_ref(), REBOOTED);
        }
        self.send_next_mgmt(out);
    }

    /// An op that will never be answered (timeout, serial down, encode failure): tell
    /// whoever is waiting. An RPC gets its error response; a shell enqueue (which has no
    /// RPC id) gets a terminal `shell/rsp` error (it used to vanish silently while the
    /// client waited out its timeout); a pairing window resets the published state.
    /// `req_id` is `None` for an op failed before it was tracked.
    fn fail_op(
        &mut self,
        out: &mut Vec<Output>,
        op: OpKind,
        req_id: Option<u16>,
        rpc: Option<&RpcRef>,
        error: &str,
    ) {
        match op {
            OpKind::PairingOpen => {
                if let Some(req_id) = req_id {
                    self.end_pairing(out, req_id);
                }
            }
            OpKind::QueuePush {
                node,
                shell: Some(origin),
                ..
            } => {
                let rsp = payload::ShellRsp {
                    id: origin.rpc,
                    chunk: 0,
                    text: String::new(),
                    done: true,
                    result: 1,
                    truncated: false,
                    error: Some(format!("not queued: {error}")),
                };
                out.push(Output::Publish {
                    topic: topics::node_shell_rsp(&self.prefix, node),
                    payload: json(&rsp),
                    retain: false,
                });
                out.push(Output::Event(Event::Shell { node, rsp }));
            }
            // A taf command that did not reach the gateway (a timeout, the link down): a set
            // waits for the next try, anything else is asked for again by the node.
            OpKind::QueuePush {
                node, cmd: Some(taf), ..
            } => self.on_taf_refused(out, node, taf, mgmt::MGMT_FULL, error),
            // The mirror took the new name when the update was queued: restore it from the
            // device (with the link down, the reconnect's listing does). A node may have been added
            // or removed although the answer was lost: the listing tells.
            OpKind::NodeUpdate { .. } | OpKind::NodeAdd { .. } | OpKind::NodeRemove { .. }
                if self.serial_up =>
            {
                self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
            }
            _ => {}
        }
        if let Some(r) = rpc {
            self.rpc_err_direct(out, r, error);
        }
    }

    fn rpc_ok(&self, out: &mut Vec<Output>, p: &PendingMgmt, data: serde_json::Value) {
        if let Some(r) = &p.rpc {
            self.rpc_respond(
                out,
                r.origin,
                RpcResponse {
                    id: r.id.clone(),
                    ok: true,
                    error: None,
                    data,
                },
            );
        }
    }

    fn rpc_err(&self, out: &mut Vec<Output>, p: &PendingMgmt, error: &str) {
        if let Some(r) = &p.rpc {
            self.rpc_err_direct(out, r, error);
        }
    }

    fn rpc_ok_direct(&self, out: &mut Vec<Output>, rpc: &RpcRef, data: serde_json::Value) {
        self.rpc_respond(
            out,
            rpc.origin,
            RpcResponse {
                id: rpc.id.clone(),
                ok: true,
                error: None,
                data,
            },
        );
    }

    fn rpc_err_direct(&self, out: &mut Vec<Output>, rpc: &RpcRef, error: &str) {
        self.rpc_respond(
            out,
            rpc.origin,
            RpcResponse {
                id: rpc.id.clone(),
                ok: false,
                error: Some(error.to_string()),
                data: serde_json::Value::Null,
            },
        );
    }

    /// Route an RPC response by the origin carried since its request came in: the
    /// in-process frontend gets an event, MQTT clients the response topic. (It used to
    /// key off a `tui-` id prefix, so any MQTT client could steer responses into the TUI
    /// or the cable-pairing worker, e.g. answer its predictable `tui-cbl-N` itself.)
    fn rpc_respond(&self, out: &mut Vec<Output>, origin: RpcOrigin, rsp: RpcResponse) {
        match origin {
            RpcOrigin::Frontend => out.push(Output::Event(Event::Rpc(rsp))),
            RpcOrigin::Mqtt => out.push(Output::Publish {
                topic: topics::gateway_rsp(&self.prefix, &rsp.id),
                payload: json(&rsp),
                retain: false,
            }),
        }
    }

    /// Publish a terminal error for a pending shell command (dialog + rsp topic).
    fn shell_error(&self, out: &mut Vec<Output>, node: u32, p: &PendingShell, error: &str) {
        let rsp = payload::ShellRsp {
            id: p.rpc.clone(),
            chunk: p.next_chunk,
            text: String::new(),
            done: true,
            result: 1,
            truncated: p.truncated,
            error: Some(error.to_string()),
        };
        out.push(Output::Publish {
            topic: topics::node_shell_rsp(&self.prefix, node),
            payload: json(&rsp),
            retain: false,
        });
        out.push(Output::Event(Event::Shell { node, rsp }));
    }

    /// Mirror a node the gateway just confirmed (OTA join / cable add) ahead of the
    /// `NodeList` refresh, so its first uplinks (typically the `NodeInfo` that drives
    /// auto-naming) aren't dropped as unregistered in the window before the list answers.
    /// The refresh's merge then replaces the row with device truth.
    fn provisional_node(&mut self, addr: u32, name: &str, flags: u8) {
        if self.nodes.iter().any(|n| n.entry.addr == addr) {
            return;
        }
        self.nodes.push(NodeMirror {
            entry: NodeEntryOwned {
                addr,
                name: name.to_string(),
                flags,
                table: NO_TABLE,
                last_seen: mgmt::LAST_SEEN_NEVER,
                rssi: mgmt::RSSI_NONE,
                uplinks: 0,
                queued: 0,
                renewing: false,
            },
            fingerprint: NO_TABLE,
            table: None,
            before: None,
            fetch: Fetch::default(),
            taught: 0,
            kind: String::new(),
            session_id: None,
            pending: Vec::new(),
            last_counter: None,
            props: PropMirror::default(),
            seen_tick: self.tick,
        });
    }

    /// End the shell dialogs of `node` whose commands a `queue_drop` took from the gateway's queue:
    /// that of `item`, or (`None`) all not yet delivered.
    fn drop_pending(&mut self, out: &mut Vec<Output>, node: u32, item: Option<u16>) {
        let Some(i) = self.nodes.iter().position(|n| n.entry.addr == node) else {
            return;
        };
        let (gone, keep): (Vec<PendingShell>, Vec<PendingShell>) = std::mem::take(&mut self.nodes[i].pending)
            .into_iter()
            .partition(|pd| match item {
                Some(it) => pd.item == it,
                None => pd.delivered_tick.is_none(),
            });
        self.nodes[i].pending = keep;
        if !gone.is_empty() {
            for pd in &gone {
                self.shell_error(out, node, pd, "dequeued");
            }
            self.publish_pending(out, i);
        }
    }

    /// Reconcile the pending-shell mirror with the gateway's real queue (a `QueueSync`
    /// listing of `(node, item)`):
    ///
    /// - an **undelivered** mirror entry the gateway no longer holds was lost: its request
    ///   never reached the device, or it was delivered/dropped while the host link was
    ///   down and the report (and any reply) went with it → fail it loudly;
    /// - a device item the mirror doesn't know is a leftover (a previous `tower gateway`
    ///   process, or an enqueue whose reply was lost) whose reply could only be
    ///   mis-credited → drop it on the device.
    ///
    /// Delivered entries are legitimately gone from the device (awaiting the node's reply).
    fn reconcile_queue(&mut self, device: &[(u32, u16)], out: &mut Vec<Output>) {
        for i in 0..self.nodes.len() {
            let node = self.nodes[i].entry.addr;
            let (lost, keep): (Vec<PendingShell>, Vec<PendingShell>) =
                std::mem::take(&mut self.nodes[i].pending)
                    .into_iter()
                    .partition(|p| p.delivered_tick.is_none() && !device.contains(&(node, p.item)));
            self.nodes[i].pending = keep;
            if !lost.is_empty() {
                for p in &lost {
                    self.shell_error(
                        out,
                        node,
                        p,
                        "no longer queued on the gateway (lost while the host link was down)",
                    );
                }
                self.publish_pending(out, i);
            }
        }
        self.queue_in_doubt = false;
        let known = |n: &NodeMirror, item: u16| {
            n.pending.iter().any(|p| p.item == item) || n.props.queued.iter().any(|q| q.item == item)
        };
        // A tracked taf command the gateway no longer holds was delivered or lapsed meanwhile.
        for i in 0..self.nodes.len() {
            let n = &mut self.nodes[i];
            let (addr, before) = (n.entry.addr, n.props.queued.len());
            n.props.queued.retain(|q| device.contains(&(addr, q.item)));
            if n.props.queued.len() != before {
                self.node_changed(out, i);
            }
        }
        let stale: Vec<(u32, u16)> = device
            .iter()
            .copied()
            .filter(|&(node, item)| !self.nodes.iter().any(|n| n.entry.addr == node && known(n, item)))
            .collect();
        if stale.is_empty() {
            return;
        }
        out.push(Output::Event(Event::Log(format!(
            "dropping {} stale queued downlink(s) this host has no record of (left by a previous `tower gateway`?)",
            stale.len()
        ))));
        for (node, item) in stale {
            self.issue(
                out,
                OpKind::QueueDropStale,
                MgmtOp::QueueDrop {
                    node_addr: node,
                    item: Some(item),
                },
                None,
            );
        }
    }

    /// Node `id` left the registry, seen in the `NodeRemove` answer or in a listing without it:
    /// end each of its pending shell dialogs (`pending`, taken out of its dropped mirror row)
    /// with its one terminal `done`, and clear its retained topics (empty payloads).
    fn node_gone(&self, out: &mut Vec<Output>, id: u32, gone: Option<&NodeMirror>) {
        for pd in gone.iter().flat_map(|n| &n.pending) {
            self.shell_error(out, id, pd, "node removed");
        }
        // Every state its app and any standard one has, not only those this run published (an external
        // broker keeps the retained topics of an earlier run).
        let states: BTreeSet<String> = gone
            .iter()
            .flat_map(|n| n.props.retained.keys().cloned())
            .chain(
                foreign_states(None, gone.map_or([None, None], |n| [n.table, n.before]))
                    .map(|name| topics::node_state(&self.prefix, id, name)),
            )
            .collect();
        for topic in [
            topics::node(&self.prefix, id),
            topics::node_shell_pending(&self.prefix, id),
        ]
        .into_iter()
        .chain(states)
        {
            out.push(Output::Publish {
                topic,
                payload: Vec::new(),
                retain: true,
            });
        }
    }

    /// Merge a fresh `NodeList` into the mirror: keep host-side enrichment (the table,
    /// session, pendings) for surviving nodes, take the registry's table for a new row (at the bridge's
    /// first listing above all), publish adds/changes, clear removals.
    fn merge_registry(&mut self, fresh: Vec<NodeEntryOwned>, out: &mut Vec<Output>) {
        // A rename, flags or table change still waiting for its answer was mirrored when it was
        // issued, and a listing answered before it predates it: keep the mirror's name, flags and
        // table, or the node's next `NodeInfo` would see it unnamed again and auto-name over the
        // rename (or store its table again).
        let updating: Vec<u32> = self
            .pending_mgmt
            .iter()
            .filter_map(|p| match p.op {
                OpKind::NodeUpdate { id } => Some(id),
                _ => None,
            })
            .collect();
        let mut next: Vec<NodeMirror> = Vec::with_capacity(fresh.len());
        let tick = self.tick;
        for mut entry in fresh {
            let old = self.nodes.iter_mut().find(|n| n.entry.addr == entry.addr);
            match old {
                Some(o) => next.push(NodeMirror {
                    fingerprint: o.fingerprint,
                    table: o.table,
                    before: o.before,
                    fetch: std::mem::take(&mut o.fetch),
                    taught: o.taught,
                    kind: o.kind.clone(),
                    entry: {
                        if updating.contains(&entry.addr) {
                            entry.name = std::mem::take(&mut o.entry.name);
                            entry.flags = o.entry.flags;
                            entry.table = o.entry.table;
                        }
                        entry
                    },
                    session_id: o.session_id,
                    pending: std::mem::take(&mut o.pending),
                    last_counter: o.last_counter,
                    props: std::mem::take(&mut o.props),
                    seen_tick: tick,
                }),
                None => next.push(NodeMirror {
                    fingerprint: entry.table,
                    table: tables::get(entry.table),
                    before: None,
                    fetch: Fetch::default(),
                    taught: 0,
                    kind: tables::get(entry.table).map_or_else(String::new, |t| t.name.to_string()),
                    entry,
                    session_id: None,
                    pending: Vec::new(),
                    last_counter: None,
                    props: PropMirror::default(),
                    seen_tick: tick,
                }),
            }
        }
        // Anything left in the old mirror was removed on the device (e.g. a `node_remove` whose
        // answer was lost): clean up as that answer would have.
        let old = std::mem::replace(&mut self.nodes, next);
        for gone in old
            .iter()
            .filter(|o| self.nodes.iter().all(|n| n.entry.addr != o.entry.addr))
        {
            self.node_gone(out, gone.entry.addr, Some(gone));
        }
        for i in 0..self.nodes.len() {
            self.publish_node(out, i);
        }
        self.clear_tables(out);
        self.emit_registry(out);
        // Their number is news (at the start above all: who asks then must not read "0 nodes").
        if old.len() != self.nodes.len() {
            self.publish_stats(out);
        }
    }

    /// Refresh a node's RAM-side liveliness on an uplink (the device tracks this too;
    /// mirroring it keeps the TUI live without polling NodeList).
    fn touch_node(&mut self, id: u32, rssi: i16) {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.entry.addr == id) {
            n.entry.last_seen = 0;
            n.seen_tick = self.tick;
            n.entry.rssi = rssi.clamp(i8::MIN as i16, i8::MAX as i16) as i8;
            n.entry.uplinks = n.entry.uplinks.saturating_add(1);
        }
    }

    fn node_payloads(&self) -> Vec<payload::Node> {
        self.nodes
            .iter()
            .map(|n| payload::Node {
                addr: topics::node_hex(n.entry.addr),
                name: n.entry.name.clone(),
                kind: n.kind.clone(),
                table: (n.fingerprint != NO_TABLE).then(|| tables::hex(n.fingerprint)),
                sleeping: n.entry.flags & mgmt::NODE_FLAG_SLEEPING != 0,
                unnamed: n.entry.flags & mgmt::NODE_FLAG_UNNAMED != 0,
                last_seen: n.last_seen(self.tick),
                rssi: (n.entry.rssi != mgmt::RSSI_NONE).then_some(n.entry.rssi),
                uplinks: n.entry.uplinks,
                queued: n.not_delivered(),
                renewing: n.entry.renewing,
            })
            .collect()
    }

    /// A node changed: its message, and the front ends' view of the nodes, which must not say less
    /// than the message does (its `queued` count above all).
    fn node_changed(&mut self, out: &mut Vec<Output>, i: usize) {
        self.publish_node(out, i);
        self.emit_registry(out);
    }

    /// The node's message alone, for a caller that tells the front ends itself. The table it names goes
    /// ahead of it, once per connection to the broker.
    fn publish_node(&mut self, out: &mut Vec<Output>, i: usize) {
        if let Some(table) = self.nodes[i].table
            && self.published_tables.insert(table.fingerprint)
        {
            out.push(Output::Publish {
                topic: topics::table(&self.prefix, table.fingerprint),
                payload: json(&payload::Table::from(table)),
                retain: true,
            });
        }
        let payloads = self.node_payloads();
        out.push(Output::Publish {
            topic: topics::node(&self.prefix, self.nodes[i].entry.addr),
            payload: json(&payloads[i]),
            retain: true,
        });
    }

    fn publish_pending(&mut self, out: &mut Vec<Output>, i: usize) {
        let entries: Vec<PendingEntry> = self.nodes[i]
            .pending
            .iter()
            .map(|p| PendingEntry {
                r#ref: p.item,
                id: p.rpc.clone(),
                line: p.line.clone(),
            })
            .collect();
        out.push(Output::Publish {
            topic: topics::node_shell_pending(&self.prefix, self.nodes[i].entry.addr),
            payload: json(&entries),
            retain: true,
        });
        // The node's `queued` counts the shell lines still on the gateway.
        self.publish_node(out, i);
        self.emit_registry(out);
    }

    fn emit_registry(&self, out: &mut Vec<Output>) {
        let views: Vec<NodeView> = self
            .nodes
            .iter()
            .map(|n| NodeView {
                addr: n.entry.addr,
                name: n.entry.name.clone(),
                kind: n.kind.clone(),
                table: n.table,
                sleeping: n.entry.flags & mgmt::NODE_FLAG_SLEEPING != 0,
                unnamed: n.entry.flags & mgmt::NODE_FLAG_UNNAMED != 0,
                last_seen: n.last_seen(self.tick),
                rssi: (n.entry.rssi != mgmt::RSSI_NONE).then_some(n.entry.rssi),
                uplinks: n.entry.uplinks,
                queued: n.not_delivered(),
                renewing: n.entry.renewing,
                pending: n
                    .pending
                    .iter()
                    .map(|p| PendingEntry {
                        r#ref: p.item,
                        id: p.rpc.clone(),
                        line: p.line.clone(),
                    })
                    .collect(),
            })
            .collect();
        out.push(Output::Event(Event::Registry(views)));
    }

    fn publish_status(&self, out: &mut Vec<Output>) {
        let state = if self.serial_up { "online" } else { "degraded" };
        out.push(Output::Publish {
            topic: topics::gateway_status(&self.prefix),
            payload: json(&payload::Status {
                state: state.into(),
                schema: payload::SCHEMA,
                gateway: topics::node_hex(self.describe.addr),
                firmware: self.describe.firmware_name.clone(),
                // From the startup `Describe` (`DeviceInfo.firmware_version`), then refreshed by
                // every Hello / Describe: known even if no boot Hello was seen.
                firmware_version: self.describe.firmware_version.clone(),
                session_id: self.hello_session.unwrap_or(0),
                wire: payload::wire_tags(),
                serial_port: self.port_name.clone(),
                serial_up: self.serial_up,
            }),
            retain: true,
        });
    }

    fn publish_stats(&self, out: &mut Vec<Output>) {
        out.push(Output::Publish {
            topic: topics::gateway_stats(&self.prefix),
            payload: json(&payload::Stats {
                uptime: self.tick,
                nodes: self.nodes.len() as u32,
                uplinks: self.uplinks,
                queued: self.nodes.iter().map(|n| n.pending.len() as u32).sum(),
                rssi: self.last_ambient.map(|(d, _)| d),
                channel: self.last_ambient.map(|(_, c)| c),
            }),
            retain: true,
        });
    }

    /// A node joined (the `PairingOpen` answer, or a `late` one that arrived after this side gave
    /// up on the window): mirror it, log and publish it, refresh the registry. Returns the node's
    /// address as the RPC shows it.
    fn on_paired(&mut self, j: Paired, late: bool, out: &mut Vec<Output>) -> String {
        self.provisional_node(j.addr, "", mgmt::NODE_FLAG_UNNAMED);
        // A new key, and a counter that may have started over (a node that was reset).
        if let Some(n) = self.nodes.iter_mut().find(|n| n.entry.addr == j.addr) {
            n.last_counter = None;
        }
        let hex = topics::node_hex(j.addr);
        out.push(Output::Event(Event::Log(if late {
            format!("node {hex} paired after the window's answer timed out: it is registered")
        } else {
            format!("node {hex} paired")
        })));
        self.publish_pairing(out, Some(hex.clone()));
        self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
        hex
    }

    /// The answer to a `PairingOpen` that already timed out here (`late_pairing`). A `Paired`
    /// means the gateway registered a node after all (its window and commit ran past this side's
    /// slack): report it like a join, since dropping it would leave a registered node nobody was
    /// told about. Anything else (the window's expiry or a refusal) only confirms the timeout.
    fn on_late_pairing(&mut self, result: u8, data: &[u8], out: &mut Vec<Output>) {
        if result != mgmt::MGMT_OK {
            return;
        }
        match postcard::from_bytes::<Paired>(data) {
            Ok(j) => {
                let _ = self.on_paired(j, true, out);
            }
            Err(_) => out.push(Output::Event(Event::Log(
                "late pairing answer from the gateway did not decode; run `nodes list`".into(),
            ))),
        }
    }

    /// The `PairingOpen` `req_id` ended unjoined (expired, refused, failed): back to `idle`, but
    /// only if its window is the one shown (`pairing_req`); after a `pairing_cancel` it no
    /// longer is, and its answer must not close a window opened since.
    fn end_pairing(&mut self, out: &mut Vec<Output>, req_id: u16) {
        if self.pairing_req == Some(req_id) {
            self.pairing_req = None;
            self.pairing_until = None;
            self.publish_pairing(out, None);
        }
    }

    fn publish_pairing(&self, out: &mut Vec<Output>, joined: Option<String>) {
        let open = self.pairing_until.is_some();
        let p = payload::Pairing {
            state: if open { "open" } else { "idle" }.into(),
            remaining: self.pairing_until.map(|u| u.saturating_sub(self.tick)),
            joined,
            refused: self.pairing_refused.filter(|_| open).map(topics::node_hex),
        };
        out.push(Output::Publish {
            topic: topics::gateway_pairing(&self.prefix),
            payload: json(&p),
            retain: true,
        });
        out.push(Output::Event(Event::Pairing(p)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_protocol::mgmt::{DeviceRole, MGMT_OK, MGMT_STORAGE, NODE_FLAG_SLEEPING, NODE_FLAG_UNNAMED};
    use tower_protocol::{MsgType, decode_frame};

    /// The MQTT contract: docs/cli/mqtt-api.md held against this engine, with the helpers below
    /// (`engine/tests/contract.rs`).
    mod chaos;
    mod contract;
    mod describing;
    mod lost;

    #[test]
    fn randomize_shell_ids_moves_off_the_defaults() {
        // Cross-restart dedup fix: production stamps a random 32-bit epoch on every
        // downlink shell command, so a fresh host reusing low cmd_ids is not mistaken
        // for a re-delivery the node already ran, and starts its cmd_ids at a random
        // point, so a late reply to the previous process's #1 isn't credited to ours.
        let mut e = engine();
        assert_eq!(e.shell_epoch, 0, "tests keep the deterministic epoch");
        assert_eq!(e.next_cmd, 1, "tests keep the deterministic first cmd_id");
        let (mut epoch_moved, mut cmd_moved) = (false, false);
        for _ in 0..4 {
            e.randomize_shell_ids();
            epoch_moved |= e.shell_epoch != 0;
            cmd_moved |= e.next_cmd != 1;
            assert_ne!(e.next_cmd, 0, "cmd_id 0 is never used");
        }
        assert!(epoch_moved, "a random epoch should differ from 0");
        assert!(cmd_moved, "a random first cmd_id should differ from 1");
    }

    fn engine() -> Engine {
        Engine::new(
            "tower/".into(),
            "/dev/ttyTEST".into(),
            tower_host::mgmt::DeviceInfoOwned {
                role: DeviceRole::Gateway,
                addr: 0x0000_0001,
                band: 0,
                channel: 0,
                node_capacity: 32,
                node_count: 0,
                provisioned: true,
                gw_addr: 0x0000_0001,
                firmware_name: "radio_gateway".into(),
                firmware_version: "v0.1.0".into(),
            },
        )
    }

    /// Decode the MgmtRequest inside an Output::SerialSend.
    fn sent_op(out: &Output) -> Option<(u16, String)> {
        let Output::SerialSend(frame) = out else {
            return None;
        };
        let mut dec = tower_protocol::FrameDecoder::new();
        let inner: Vec<u8> = frame.iter().find_map(|&b| dec.push(b).map(|s| s.to_vec()))?;
        let (mt, _, payload) = decode_frame(&inner).ok()?;
        if mt != MsgType::MgmtRequest {
            return None;
        }
        let req: tower_protocol::msg::MgmtRequest = postcard::from_bytes(payload).ok()?;
        Some((req.req_id, format!("{:?}", req.op)))
    }

    #[test]
    fn a_dongle_back_on_another_port_is_named_there() {
        let mut e = engine();
        let _ = e.handle(Input::SerialDown { error: "gone".into() });
        let out = e.handle(Input::SerialMoved {
            port: "/dev/ttyTEST2".into(),
        });
        assert!(
            out.contains(&Output::Event(Event::SerialPort("/dev/ttyTEST2".into()))),
            "{out:?}"
        );
        assert!(
            out.iter().any(|o| matches!(o, Output::Event(Event::Log(l))
                if l.contains("/dev/ttyTEST2") && l.contains("/dev/ttyTEST"))),
            "{out:?}"
        );
        let out = e.handle(Input::SerialUp);
        let status: serde_json::Value =
            serde_json::from_slice(publishes(&out, "tower/gateway/status")[0]).unwrap();
        assert_eq!(status["serial_port"], "/dev/ttyTEST2");
        assert_eq!(status["serial_up"], true);
    }

    fn publishes<'a>(out: &'a [Output], topic: &str) -> Vec<&'a [u8]> {
        out.iter()
            .filter_map(|o| match o {
                Output::Publish {
                    topic: t, payload, ..
                } if t == topic => Some(payload.as_slice()),
                _ => None,
            })
            .collect()
    }

    /// Feed a complete single-chunk mgmt reply for the most recent request.
    fn reply(e: &mut Engine, req_id: u16, result: u8, data: &[u8]) -> Vec<Output> {
        e.handle(Input::SerialFrame(SerialMsg::Mgmt {
            req_id,
            result,
            chunk: 0,
            last: true,
            data: data.to_vec(),
        }))
    }

    /// The requests waiting for the dongle's request slot, decoded, oldest first.
    fn queued_ops(e: &Engine) -> Vec<String> {
        e.pending_mgmt
            .iter()
            .filter_map(|p| p.frame.clone())
            .filter_map(|f| sent_op(&Output::SerialSend(f)))
            .map(|(_, op)| op)
            .collect()
    }

    fn node_entry_record(id: u32, name: &str, flags: u8) -> Vec<u8> {
        stored_record(id, name, flags, NO_TABLE)
    }

    /// The fingerprint of a standard app's table, by its kind or its firmware name; of any other app
    /// `NO_TABLE`.
    fn table_of(app: &str) -> u32 {
        let kind = app.strip_prefix("radio_").unwrap_or(app);
        Table::standard_named(kind).map_or(NO_TABLE, |t| t.fingerprint)
    }

    /// What every value of the standard app `app` carries of its table.
    fn mark_of(app: &str) -> u16 {
        table::mark(table_of(app))
    }

    fn report(table: u16, values: heapless::Vec<(u8, i32), { radio::MAX_REPORT }>) -> NodeMsg<'static> {
        NodeMsg::Report { table, values }
    }

    /// A registry row with the table's fingerprint that an earlier bridge stored.
    fn stored_record(id: u32, name: &str, flags: u8, table: u32) -> Vec<u8> {
        postcard::to_stdvec(&NodeEntry {
            addr: id,
            name,
            flags,
            table,
            last_seen: 3,
            rssi: -60,
            uplinks: 5,
            queued: 0,
            renewing: false,
        })
        .unwrap()
    }

    /// Install one node into the engine mirror via a NodeList round-trip, then answer the
    /// startup queue sync (sent once the NodeList answer frees the request slot) with an empty
    /// queue, so the slot is free for the test's own requests.
    fn with_node(e: &mut Engine, id: u32, name: &str, flags: u8) {
        let start = e.start();
        let (req_id, op) = start.iter().find_map(sent_op).expect("start issues NodeList");
        assert!(op.contains("NodeList"));
        let out = reply(e, req_id, MGMT_OK, &node_entry_record(id, name, flags));
        assert!(!publishes(&out, &format!("tower/nodes/{}", topics::node_hex(id))).is_empty());
        let (sync, op) = out.iter().find_map(sent_op).expect("then the queue sync");
        assert!(op.contains("QueueList"), "{op}");
        let _ = reply(e, sync, MGMT_OK, &[]);
    }

    /// A node's `last_seen` is its age when the object is published: the listing's count, aged
    /// by the bridge, and from an uplink on, the time since it.
    #[test]
    fn last_seen_ages_between_listings() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        assert_eq!(e.node_payloads()[0].last_seen, Some(3));
        for _ in 0..10 {
            let _ = e.handle(Input::Tick);
        }
        assert_eq!(e.node_payloads()[0].last_seen, Some(13));
        e.touch_node(0xAB12, -50);
        assert_eq!(e.node_payloads()[0].last_seen, Some(0));
        for _ in 0..4 {
            let _ = e.handle(Input::Tick);
        }
        assert_eq!(e.node_payloads()[0].last_seen, Some(4));
    }

    #[test]
    fn status_carries_the_firmware_version_from_describe() {
        // The startup Describe (`DeviceInfo.firmware_version`) seeds the version, so
        // the retained status (what `tower net status` prints) has it before, and without,
        // any boot Hello; the startup probe usually consumes that Hello anyway.
        let mut e = engine();
        let out = e.handle(Input::SerialUp);
        let raw = publishes(&out, &topics::gateway_status("tower/"));
        let st: payload::Status = serde_json::from_slice(raw[0]).unwrap();
        assert_eq!(st.firmware_version, "v0.1.0");
        assert_eq!(st.session_id, 0, "no Hello seen yet");
    }

    #[test]
    fn a_dongle_from_another_checkout_is_logged_as_a_schema_mismatch() {
        // A mid-session reflash to a firmware from another checkout: the serial thread maps its
        // frames to `Foreign` (never decoded); the engine says so, naming the firmware.
        let mut e = engine();
        let out = e.handle(Input::SerialFrame(SerialMsg::Foreign(Mismatch {
            tag: 0xBEEF,
            device: Some("radio_gateway v0.0.9".into()),
        })));
        assert!(out.iter().any(|o| matches!(
            o,
            Output::Event(Event::Log(l)) if l.contains("SCHEMA MISMATCH")
                && l.contains("0xbeef")
                && l.contains("radio_gateway v0.0.9")
                && l.contains("same checkout")
        )));
    }

    #[test]
    fn start_subscribes_and_lists() {
        let mut e = engine();
        let out = e.start();
        let subs: Vec<&String> = out
            .iter()
            .filter_map(|o| match o {
                Output::Subscribe(f) => Some(f),
                _ => None,
            })
            .collect();
        assert!(subs.iter().any(|f| *f == "tower/gateway/cmd"));
        assert!(subs.iter().any(|f| *f == "tower/nodes/+/shell/req"));
        assert!(out.iter().find_map(sent_op).is_some(), "a NodeList goes out");
    }

    #[test]
    fn node_list_reply_publishes_retained_registry() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", NODE_FLAG_SLEEPING);
        // The retained node payload carries the name and the sleeping flag.
        let out = reply_dummy_registry(&mut e);
        let raw = publishes(&out, "tower/nodes/0x0000ab12");
        assert!(!raw.is_empty());
        let n: payload::Node = serde_json::from_slice(raw[0]).unwrap();
        assert_eq!(n.name, "kitchen");
        assert!(n.sleeping);
    }

    /// Re-list helper so assertions read the publish of a fresh merge.
    fn reply_dummy_registry(e: &mut Engine) -> Vec<Output> {
        let mut out = Vec::new();
        e.issue(&mut out, OpKind::NodeList, MgmtOp::NodeList, None);
        let (req_id, _) = out.iter().find_map(sent_op).unwrap();
        reply(
            e,
            req_id,
            MGMT_OK,
            &node_entry_record(0xAB12, "kitchen", NODE_FLAG_SLEEPING),
        )
    }

    /// An uplink carrying `msg` from `src`.
    fn msg_uplink(src: u32, counter: u32, msg: &NodeMsg<'_>) -> Input {
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(msg, &mut env).unwrap();
        Input::SerialFrame(SerialMsg::Uplink {
            src,
            counter,
            rssi: -67,
            lqi: 30,
            data: env[..n].to_vec(),
        })
    }

    /// Answer every management request in flight (and those it releases) with an empty OK, so
    /// the dongle's one-deep inbox is free for the next one.
    fn drain(e: &mut Engine, mut out: Vec<Output>) {
        for _ in 0..16 {
            let sent: Vec<(u16, String)> = out.iter().filter_map(sent_op).collect();
            if sent.is_empty() {
                return;
            }
            out = Vec::new();
            for (id, op) in sent {
                // A listing answers with the mirror as it stands (an empty one would remove the
                // nodes).
                let data: Vec<u8> = if op.contains("NodeList") {
                    let nodes: Vec<(u32, String, u8, u32)> = e
                        .nodes
                        .iter()
                        .map(|n| (n.entry.addr, n.entry.name.clone(), n.entry.flags, n.entry.table))
                        .collect();
                    nodes
                        .iter()
                        .flat_map(|(a, n, f, k)| stored_record(*a, n, *f, *k))
                        .collect()
                } else {
                    Vec::new()
                };
                out.extend(reply(e, id, MGMT_OK, &data));
            }
        }
    }

    /// A registered node whose kind the bridge knows (its `NodeInfo` seen), with the requests
    /// that triggered answered.
    fn with_kind(e: &mut Engine, id: u32, fw: &str) {
        with_node(e, id, "kitchen", 0);
        let out = e.handle(info_uplink(id, 1, fw));
        drain(e, out);
    }

    /// Every request the engine issued: sent now (in `out`) or waiting for the request slot.
    fn all_ops(e: &Engine, out: &[Output]) -> Vec<String> {
        out.iter()
            .filter_map(sent_op)
            .map(|(_, op)| op)
            .chain(queued_ops(e))
            .collect()
    }

    #[test]
    fn a_queue_resync_keeps_the_taf_commands_waiting_for_a_sleeping_node() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_thermostat");
        let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/set/setpoint", b"21.5"));
        let (req, op) = out.iter().find_map(sent_op).expect("the set is queued");
        assert!(op.contains("QueuePush"), "{op}");
        let qid = postcard::to_stdvec(&QueueId { item: 7 }).unwrap();
        let out = reply(&mut e, req, MGMT_OK, &qid);
        drain(&mut e, out);
        // A resync (a serial blip, a management timeout) lists it with a leftover (item 9).
        let mut out = Vec::new();
        e.reconcile_queue(&[(0xAB12, 7), (0xAB12, 9)], &mut out);
        let ops = all_ops(&e, &out);
        assert!(
            ops.iter()
                .any(|o| o.contains("QueueDrop") && o.contains("Some(9)")),
            "{ops:?}"
        );
        assert!(
            !ops.iter().any(|o| o.contains("Some(7)")),
            "the set stays queued: {ops:?}"
        );
        // Delivered: no longer tracked, so a later listing holding item 7 means a leftover.
        let _ = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 7,
            outcome: mgmt::TX_DELIVERED,
            ack_rssi: None,
        })));
        assert!(e.nodes[0].props.queued.is_empty());
    }

    #[test]
    fn a_time_sync_lapses_soon_and_replaces_one_still_queued() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_thermostat");
        let mut out = Vec::new();
        e.queue_time(&mut out, 0xAB12);
        let (req, op) = out.iter().find_map(sent_op).expect("the time is queued");
        assert!(
            op.contains("QueuePush") && op.contains(&format!("ttl: {TIME_TTL_S}")),
            "{op}"
        );
        let qid = postcard::to_stdvec(&QueueId { item: 11 }).unwrap();
        let out = reply(&mut e, req, MGMT_OK, &qid);
        drain(&mut e, out);
        // The node asked again (another `NodeInfo`) before the first was delivered.
        let mut out = Vec::new();
        e.queue_time(&mut out, 0xAB12);
        let ops = all_ops(&e, &out);
        assert!(
            ops.iter()
                .any(|o| o.contains("QueueDrop") && o.contains("Some(11)")),
            "the older time is dropped: {ops:?}"
        );
        assert_eq!(
            ops.iter().filter(|o| o.contains("QueuePush")).count(),
            1,
            "{ops:?}"
        );
    }

    #[test]
    fn states_left_by_an_earlier_run_are_cleared() {
        // A fresh bridge on a broker that still holds another app's retained states for the node:
        // its first `NodeInfo` clears every state that is not one of its kind's.
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(info_uplink(0xAB12, 1, "radio_thermostat"));
        assert_eq!(
            publishes(&out, "tower/nodes/0x0000ab12/state/holdoff"),
            [&b""[..]]
        );
        assert_eq!(
            publishes(&out, "tower/nodes/0x0000ab12/state/power-relay"),
            [&b""[..]]
        );
        assert!(publishes(&out, "tower/nodes/0x0000ab12/state/setpoint").is_empty());
        drain(&mut e, out);
        // Removed: every state of every kind is cleared, published by this run or not.
        let removed = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"r1","op":"node_remove","params":{"addr":"0x0000ab12"}}"#,
        ));
        let (req_id, _) = removed.iter().find_map(sent_op).expect("NodeRemove goes out");
        let out = reply(&mut e, req_id, MGMT_OK, &[]);
        for leaf in ["setpoint", "holdoff", "power-relay", "heartbeat"] {
            let topic = format!("tower/nodes/0x0000ab12/state/{leaf}");
            assert_eq!(publishes(&out, &topic), [&b""[..]], "{topic}");
        }
    }

    #[test]
    fn reflashed_node_drops_the_old_apps_states() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_motion");
        let mut items = heapless::Vec::new();
        items.push((props::motion::HOLDOFF, 10)).unwrap();
        let out = e.handle(msg_uplink(0xAB12, 2, &report(mark_of("motion"), items)));
        assert_eq!(publishes(&out, "tower/nodes/0x0000ab12/state/holdoff").len(), 1);
        // The same board, now a thermostat: `holdoff` is not one of its properties.
        let out = e.handle(info_uplink(0xAB12, 3, "radio_thermostat"));
        let cleared = publishes(&out, "tower/nodes/0x0000ab12/state/holdoff");
        assert_eq!(cleared, [&b""[..]], "the old app's state is cleared");
        // A heartbeat of the same app keeps what it has.
        let out = e.handle(info_uplink(0xAB12, 4, "radio_thermostat"));
        assert!(publishes(&out, "tower/nodes/0x0000ab12/state/holdoff").is_empty());
    }

    #[test]
    fn event_uplink_maps_to_its_topic() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_button");
        let ev = NodeMsg::Event {
            table: mark_of("button"),
            id: props::common::BUTTON,
            value: 2,
            count: 7,
        };
        let out = e.handle(msg_uplink(0xAB12, 42, &ev));
        let raw = publishes(&out, "tower/nodes/0x0000ab12/event/button");
        assert_eq!(raw.len(), 1);
        let ev: payload::PropEvent = serde_json::from_slice(raw[0]).unwrap();
        assert_eq!((ev.value.as_str(), ev.count, ev.counter), (Some("click"), 7, 42));
        assert!(
            out.iter().any(|o| matches!(o, Output::Publish { topic, retain: false, .. } if topic.ends_with("/event/button"))),
            "events are not retained"
        );
        // The graph feed got an RX mark too.
        assert!(!publishes(&out, "tower/radio/rx").is_empty());
    }

    #[test]
    fn report_uplink_maps_to_retained_state_topics() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_thermostat");
        let mut items = heapless::Vec::new();
        items
            .extend_from_slice(&[
                (props::common::TEMPERATURE_SYSTEM, 2150),
                (props::thermostat::SETPOINT, 215),
                (props::thermostat::MODE, 1),
                (props::thermostat::DEMAND, 1),
            ])
            .unwrap();
        let out = e.handle(msg_uplink(0xAB12, 3, &report(mark_of("thermostat"), items)));
        let value = |topic: &str| {
            let raw = publishes(&out, topic);
            assert_eq!(raw.len(), 1, "{topic}");
            serde_json::from_slice::<payload::State>(raw[0])
                .unwrap()
                .value
                .to_string()
        };
        // A grouped state (`temperature/system`) is two topic levels.
        assert_eq!(value("tower/nodes/0x0000ab12/state/temperature/system"), "21.5");
        assert_eq!(value("tower/nodes/0x0000ab12/state/setpoint"), "21.5");
        assert_eq!(value("tower/nodes/0x0000ab12/state/mode"), "\"manual\"");
        assert_eq!(value("tower/nodes/0x0000ab12/state/demand"), "true");
        assert!(
            out.iter()
                .filter(|o| matches!(o, Output::Publish { topic, .. } if topic.contains("/state/")))
                .all(|o| matches!(o, Output::Publish { retain: true, .. })),
            "states are retained"
        );
        // Removing the node clears every retained state it had.
        let removed = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"r1","op":"node_remove","params":{"addr":"0x0000ab12"}}"#,
        ));
        let (req_id, op) = removed.iter().find_map(sent_op).expect("NodeRemove goes out");
        assert!(op.contains("NodeRemove"), "{op}");
        let out = reply(&mut e, req_id, MGMT_OK, &[]);
        for leaf in ["temperature/system", "setpoint", "mode", "demand"] {
            let topic = format!("tower/nodes/0x0000ab12/state/{leaf}");
            assert!(
                out.iter().any(|o| matches!(o, Output::Publish { topic: t, payload, retain: true } if *t == topic && payload.is_empty())),
                "{topic} cleared"
            );
        }
    }

    /// A value from a node that has not said which table it has waits; the node is asked for its
    /// `NodeInfo`, which releases the value.
    #[test]
    fn values_before_the_table_wait_for_describe() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let ev = NodeMsg::Event {
            table: mark_of("motion"),
            id: props::motion::MOTION,
            value: 1,
            count: 1,
        };
        let out = e.handle(msg_uplink(0xAB12, 5, &ev));
        assert!(publishes(&out, "tower/nodes/0x0000ab12/event/motion").is_empty());
        let (_, op) = out.iter().find_map(sent_op).expect("a Describe is queued");
        assert!(op.contains("QueuePush"), "{op}");
        // A second unknown value does not queue another Describe.
        let out = e.handle(msg_uplink(0xAB12, 6, &ev));
        assert!(out.iter().find_map(sent_op).is_none());
        let out = e.handle(info_uplink(0xAB12, 7, "radio_motion"));
        assert_eq!(publishes(&out, "tower/nodes/0x0000ab12/event/motion").len(), 2);
    }

    /// A bridge that starts with a table in the gateway's registry (stored by an earlier run, T23)
    /// knows it before the node's next `NodeInfo`: the node's retained info names it, a set is
    /// checked and queued, a value is published without a `Describe`, and the `NodeInfo` that
    /// follows writes nothing (the table and the flags are what the registry holds).
    #[test]
    fn a_restarted_bridge_takes_the_table_from_the_registry() {
        let mut e = engine();
        let start = e.start();
        let (req, _) = start.iter().find_map(sent_op).expect("start issues NodeList");
        let row = stored_record(0xAB12, "hall", NODE_FLAG_SLEEPING, table_of("thermostat"));
        let out = reply(&mut e, req, MGMT_OK, &row);
        let info: serde_json::Value =
            serde_json::from_slice(publishes(&out, "tower/nodes/0x0000ab12")[0]).unwrap();
        assert_eq!(info["kind"], "thermostat");
        drain(&mut e, out);

        let mut waiting = queued_ops(&e).len();
        let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/set/setpoint", b"21.5"));
        assert_eq!(pushes(&e, &out, &mut waiting), 1, "the set is checked and queued");
        drain(&mut e, out);

        let mut items = heapless::Vec::new();
        items.push((props::thermostat::SETPOINT, 215)).unwrap();
        let out = e.handle(msg_uplink(0xAB12, 3, &report(mark_of("thermostat"), items)));
        assert_eq!(publishes(&out, "tower/nodes/0x0000ab12/state/setpoint").len(), 1);
        assert_eq!(pushes(&e, &out, &mut waiting), 0, "no Describe");

        let out = e.handle(info_uplink(0xAB12, 4, "radio_thermostat"));
        assert!(
            all_ops(&e, &out).iter().all(|op| !op.contains("NodeUpdate")),
            "nothing to store"
        );
    }

    /// The table's fingerprint is stored in the registry with the node's first `NodeInfo`, not again
    /// with the next ones (an EEPROM write per heartbeat), again after the board runs another app
    /// (one without a table stores `NO_TABLE`), and again after a write the gateway refused.
    #[test]
    fn the_table_is_stored_when_it_changes() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", NODE_FLAG_SLEEPING);
        let stored = |app: &str| format!("table: Some({})", table_of(app));
        let table_writes = |e: &Engine, out: &[Output]| -> Vec<String> {
            all_ops(e, out)
                .into_iter()
                .filter(|op| op.contains("NodeUpdate"))
                .collect()
        };
        let out = e.handle(info_uplink(0xAB12, 1, "radio_motion"));
        let w = table_writes(&e, &out);
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(
            w[0].contains("flags: None") && w[0].contains(&stored("motion")),
            "{}",
            w[0]
        );
        drain(&mut e, out);
        let out = e.handle(info_uplink(0xAB12, 2, "radio_motion"));
        assert!(table_writes(&e, &out).is_empty(), "stored once");

        let out = e.handle(info_uplink(0xAB12, 3, "radio_button"));
        let w = table_writes(&e, &out);
        assert!(w.len() == 1 && w[0].contains(&stored("button")), "{w:?}");
        drain(&mut e, out);
        let out = e.handle(info_uplink(0xAB12, 4, "radio_greenhouse"));
        let w = table_writes(&e, &out);
        assert!(w.len() == 1 && w[0].contains(&stored("greenhouse")), "{w:?}");
        drain(&mut e, out);

        // Refused: the bridge lists the registry again, and the next `NodeInfo` writes again.
        let out = e.handle(info_uplink(0xAB12, 5, "radio_climate"));
        let (req, op) = out.iter().find_map(sent_op).expect("the table is written");
        assert!(op.contains(&stored("climate")), "{op}");
        let out = reply(&mut e, req, MGMT_STORAGE, &[]);
        let (req, op) = out.iter().find_map(sent_op).expect("a fresh listing");
        assert!(op.contains("NodeList"), "{op}");
        let row = stored_record(0xAB12, "kitchen", NODE_FLAG_SLEEPING, NO_TABLE);
        let out = reply(&mut e, req, MGMT_OK, &row);
        drain(&mut e, out);
        let out = e.handle(info_uplink(0xAB12, 6, "radio_climate"));
        let w = table_writes(&e, &out);
        assert!(w.len() == 1 && w[0].contains(&stored("climate")), "{w:?}");
    }

    /// `QueuePush` ops one call issued: sent at once (in `out`), or newly waiting for the
    /// dongle's one-deep inbox (`waiting` is the count before the call, updated).
    fn pushes(e: &Engine, out: &[Output], waiting: &mut usize) -> usize {
        let now = queued_ops(e).iter().filter(|op| op.contains("QueuePush")).count();
        let sent = out
            .iter()
            .filter_map(sent_op)
            .filter(|(_, op)| op.contains("QueuePush"))
            .count();
        let new = sent + now.saturating_sub(*waiting);
        *waiting = now;
        new
    }

    #[test]
    fn set_requests_are_validated_and_queued() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_control");
        let set = |e: &mut Engine, prop: &str, body: &str| {
            e.handle(mqtt_in(
                &format!("tower/nodes/0x0000ab12/set/{prop}"),
                body.as_bytes(),
            ))
        };
        let mut waiting = 0;
        let out = set(&mut e, "power-relay", "on");
        assert_eq!(pushes(&e, &out, &mut waiting), 1, "the set is queued");
        for (prop, body) in [
            ("power-relay", "maybe"),
            ("band", "us915"),
            ("tilt", "1"),
            ("nonsense", "1"),
            ("brightness", "101"),
        ] {
            let out = set(&mut e, prop, body);
            assert_eq!(
                pushes(&e, &out, &mut waiting),
                0,
                "{prop} = {body} must be refused"
            );
            assert!(
                out.iter()
                    .any(|o| matches!(o, Output::Event(Event::Log(l)) if l.contains("refusing set"))),
                "{prop}"
            );
        }
        let out = set(&mut e, "effect", "\"fire\"");
        assert_eq!(pushes(&e, &out, &mut waiting), 1);
        // An unknown node.
        let out = e.handle(mqtt_in("tower/nodes/0x00000001/set/power-relay", b"on"));
        assert_eq!(pushes(&e, &out, &mut waiting), 0);
    }

    /// The `QueuePush` ops in `out` (sent now), as `(req_id, op)`.
    fn sent_pushes(out: &[Output]) -> Vec<(u16, String)> {
        out.iter()
            .filter_map(sent_op)
            .filter(|(_, op)| op.contains("QueuePush"))
            .collect()
    }

    fn logged(out: &[Output], needle: &str) -> bool {
        out.iter()
            .any(|o| matches!(o, Output::Event(Event::Log(l)) if l.contains(needle)))
    }

    /// The gateway holds two commands per node. A third `set` used to be dropped without a word
    /// when the gateway refused it as full (after the bridge had logged it as queued): it waits
    /// on the host now and follows when the node takes one of the queued ones.
    #[test]
    fn a_set_the_gateway_has_no_room_for_waits_and_follows() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_control");
        let set = |e: &mut Engine, prop: &str, body: &str| {
            e.handle(mqtt_in(
                &format!("tower/nodes/0x0000ab12/set/{prop}"),
                body.as_bytes(),
            ))
        };
        let qid = |item: u16| postcard::to_stdvec(&QueueId { item }).unwrap();

        // Two sets fill the node's queue on the gateway.
        let out = set(&mut e, "power-relay", "on");
        let (req, _) = sent_pushes(&out)[0].clone();
        assert!(logged(&out, "set power-relay = on queued"));
        let out = reply(&mut e, req, MGMT_OK, &qid(1));
        assert!(sent_pushes(&out).is_empty());
        let out = set(&mut e, "strip", "on");
        let (req, _) = sent_pushes(&out)[0].clone();
        let _ = reply(&mut e, req, MGMT_OK, &qid(2));

        // The third is refused as full: it waits, and the log says so.
        let out = set(&mut e, "brightness", "40");
        let (req, _) = sent_pushes(&out)[0].clone();
        let out = reply(&mut e, req, mgmt::MGMT_FULL, &[]);
        assert!(
            logged(&out, "set brightness = 40 waits for node 0x0000ab12"),
            "{out:?}"
        );
        assert!(sent_pushes(&out).is_empty(), "no retry before the queue has room");
        assert_eq!(e.nodes[0].props.waiting.len(), 1);

        // A fourth joins it without asking the gateway (it must not overtake the third).
        let out = set(&mut e, "speed", "200");
        assert!(sent_pushes(&out).is_empty());
        assert!(logged(&out, "set speed = 200 waits for node"));
        // The node payload counts them all: the two the gateway took and the two waiting here.
        assert_eq!(e.node_payloads()[0].queued, 4);

        // The node takes the first queued item: the oldest waiting set is pushed...
        let out = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 1,
            outcome: mgmt::TX_DELIVERED,
            ack_rssi: None,
        })));
        let pushed = sent_pushes(&out);
        assert_eq!(pushed.len(), 1, "one waiting set goes out: {pushed:?}");
        assert_eq!(e.nodes[0].props.waiting.len(), 1);
        // ... and once the gateway took it, the next one is tried: refused, it waits on.
        let out = reply(&mut e, pushed[0].0, MGMT_OK, &qid(3));
        let pushed = sent_pushes(&out);
        assert_eq!(pushed.len(), 1, "the next waiting set is tried");
        let out = reply(&mut e, pushed[0].0, mgmt::MGMT_FULL, &[]);
        assert!(
            !logged(&out, "waits"),
            "said once, when it began to wait: {out:?}"
        );
        assert!(sent_pushes(&out).is_empty());
        assert_eq!(e.nodes[0].props.waiting.len(), 1);
        assert_eq!(e.nodes[0].props.waiting[0].label, "set speed = 200");
        // Two on the gateway (strip, brightness) and one waiting: one item left, one came.
        assert_eq!(e.node_payloads()[0].queued, 3);
    }

    /// A set of a property still in the gateway's queue replaces it there: only the last value
    /// matters, and the older one would hold one of the node's two places.
    #[test]
    fn a_newer_set_replaces_the_queued_one_of_its_property() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_control");
        let set = |e: &mut Engine, body: &str| {
            e.handle(mqtt_in("tower/nodes/0x0000ab12/set/power-relay", body.as_bytes()))
        };
        let qid = |item: u16| postcard::to_stdvec(&QueueId { item }).unwrap();
        let out = set(&mut e, "on");
        let (req, _) = sent_pushes(&out)[0].clone();
        let out = reply(&mut e, req, MGMT_OK, &qid(1));
        let published = |out: &[Output]| {
            out.iter()
                .any(|o| matches!(o, Output::Publish { topic, .. } if topic == "tower/nodes/0x0000ab12"))
        };
        assert!(published(&out), "the node's queued count is published");
        assert_eq!(e.node_payloads()[0].queued, 1);

        // The drop goes first (the dongle takes one request at a time), then the push.
        let out = set(&mut e, "off");
        let drops = drops_queued(&e, &out);
        assert!(drops.iter().any(|o| o.contains("Some(1)")), "{drops:?}");
        let (drop_req, _) = out
            .iter()
            .filter_map(sent_op)
            .find(|(_, op)| op.contains("QueueDrop"))
            .unwrap();
        let out = reply(&mut e, drop_req, MGMT_OK, &[]);
        let (req, _) = sent_pushes(&out)[0].clone();
        let _ = reply(&mut e, req, MGMT_OK, &qid(2));
        assert_eq!(e.node_payloads()[0].queued, 1, "one place, the newer value");

        // Delivered: the count goes down at once, not at the gateway's next listing.
        let out = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 2,
            outcome: mgmt::TX_DELIVERED,
            ack_rssi: None,
        })));
        assert!(published(&out));
        assert_eq!(e.node_payloads()[0].queued, 0);
    }

    /// A set behind waiting ones waits too, but its property's set still queued on the gateway
    /// is dropped all the same (the node would take the older value, then the newer), and the
    /// place it frees goes to the oldest waiting set.
    #[test]
    fn a_waiting_set_replaces_the_queued_one_of_its_property() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_control");
        let set = |e: &mut Engine, prop: &str, body: &str| {
            e.handle(mqtt_in(
                &format!("tower/nodes/0x0000ab12/set/{prop}"),
                body.as_bytes(),
            ))
        };
        let qid = |item: u16| postcard::to_stdvec(&QueueId { item }).unwrap();
        let out = set(&mut e, "power-relay", "on");
        let _ = reply(&mut e, sent_pushes(&out)[0].0, MGMT_OK, &qid(1));
        let out = set(&mut e, "strip", "on");
        let _ = reply(&mut e, sent_pushes(&out)[0].0, MGMT_OK, &qid(2));
        let out = set(&mut e, "brightness", "40");
        let _ = reply(&mut e, sent_pushes(&out)[0].0, mgmt::MGMT_FULL, &[]);
        assert_eq!(e.nodes[0].props.waiting.len(), 1);

        let out = set(&mut e, "power-relay", "off");
        let drops = drops_queued(&e, &out);
        assert!(drops.iter().any(|o| o.contains("Some(1)")), "{drops:?}");
        assert!(sent_pushes(&out).is_empty(), "it waits behind brightness");
        assert_eq!(e.nodes[0].props.waiting.len(), 2);
        // On the gateway: strip; here: brightness, then power-relay off.
        assert_eq!(e.node_payloads()[0].queued, 3);

        // The drop answered: the freed place goes to the oldest waiting set.
        let (drop_req, _) = out
            .iter()
            .filter_map(sent_op)
            .find(|(_, op)| op.contains("QueueDrop"))
            .unwrap();
        let out = reply(&mut e, drop_req, MGMT_OK, &[]);
        let pushed = sent_pushes(&out);
        assert_eq!(pushed.len(), 1, "{out:?}");
        assert_eq!(e.nodes[0].props.waiting[0].label, "set power-relay = off");
    }

    /// A set taken back never reaches the node, wherever it waits: in the gateway's queue, in the
    /// bridge, or on its way to the gateway, which is told once its answer names the item.
    #[test]
    fn a_set_is_taken_back_from_wherever_it_waits() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_control");
        let set = |e: &mut Engine, prop: &str, body: &str| {
            e.handle(mqtt_in(
                &format!("tower/nodes/0x0000ab12/set/{prop}"),
                body.as_bytes(),
            ))
        };
        let take_back = |e: &mut Engine, prop: &str| {
            e.handle(Input::Frontend(FrontendCmd::TakeBack {
                node: 0xAB12,
                prop: prop.into(),
            }))
        };
        // The inbox of the dongle is one request deep: answer what is asked of it.
        let answer_drops = |e: &mut Engine, out: Vec<Output>, item: u16| {
            let sent: Vec<_> = out.iter().filter_map(sent_op).collect();
            let [(req, op)] = &sent[..] else {
                panic!("one request: {sent:?}")
            };
            assert!(
                op.contains("QueueDrop") && op.contains(&format!("Some({item})")),
                "{op}"
            );
            let _ = reply(e, *req, MGMT_OK, &[]);
        };
        let qid = |item: u16| postcard::to_stdvec(&QueueId { item }).unwrap();

        let out = set(&mut e, "power-relay", "on");
        let _ = reply(&mut e, sent_pushes(&out)[0].0, MGMT_OK, &qid(1));
        assert_eq!(e.node_payloads()[0].queued, 1);
        let out = take_back(&mut e, "power-relay");
        assert_eq!(e.node_payloads()[0].queued, 0);
        answer_drops(&mut e, out, 1);

        // Asked for while the gateway has not answered yet: accepted, and dropped then.
        let out = set(&mut e, "strip", "on");
        let push = sent_pushes(&out)[0].0;
        let out = take_back(&mut e, "strip");
        assert!(out.iter().find_map(sent_op).is_none(), "{out:?}");
        let out = reply(&mut e, push, MGMT_OK, &qid(2));
        assert_eq!(e.node_payloads()[0].queued, 0);
        answer_drops(&mut e, out, 2);
        // And refused for lack of room: it does not wait here either.
        let out = set(&mut e, "strip", "on");
        let _ = take_back(&mut e, "strip");
        let _ = reply(&mut e, sent_pushes(&out)[0].0, mgmt::MGMT_FULL, &[]);
        assert!(e.nodes[0].props.waiting.is_empty());

        let out = set(&mut e, "brightness", "40");
        let _ = reply(&mut e, sent_pushes(&out)[0].0, mgmt::MGMT_FULL, &[]);
        assert_eq!(e.node_payloads()[0].queued, 1);
        for other in ["strip", "nonsense"] {
            // Nothing of it waits: nothing is done, and nothing is said.
            assert!(take_back(&mut e, other).is_empty(), "{other}");
            assert_eq!(e.node_payloads()[0].queued, 1, "{other}");
        }
        let out = take_back(&mut e, "brightness");
        assert_eq!(e.node_payloads()[0].queued, 0);
        assert!(!publishes(&out, "tower/nodes/0x0000ab12").is_empty());
    }

    /// The node's `queued` counts a shell line while it is on the gateway: it goes down when the
    /// node takes it (or its first reply chunk proves it did), once, and the node is published
    /// again then, not only at the gateway's next listing.
    #[test]
    fn a_shell_line_counts_as_queued_until_the_node_takes_it() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 9, "u-1", "help");
        let out = e.handle(mqtt_in(
            "tower/nodes/0x0000ab12/shell/req",
            br#"{"id":"u-2","line":"status"}"#,
        ));
        let (req, _) = sent_pushes(&out)[0].clone();
        let _ = reply(
            &mut e,
            req,
            MGMT_OK,
            &postcard::to_stdvec(&QueueId { item: 10 }).unwrap(),
        );
        assert_eq!(e.node_payloads()[0].queued, 2);
        let node_queued = |out: &[Output]| -> Vec<u8> {
            publishes(out, "tower/nodes/0x0000ab12")
                .iter()
                .map(|raw| serde_json::from_slice::<payload::Node>(raw).unwrap().queued)
                .collect()
        };

        // What the front ends are told last says the same as the node's last message.
        let agree = |out: &[Output]| {
            let told = out.iter().rev().find_map(|o| match o {
                Output::Event(Event::Registry(nodes)) => Some(nodes[0].queued),
                _ => None,
            });
            assert_eq!(told, node_queued(out).last().copied(), "{out:?}");
        };

        // The first line's reply begins before its `TX_DELIVERED` (the node's ACK was lost):
        // it left the queue.
        let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 0, false, "a");
        assert_eq!(node_queued(&out), [1]);
        agree(&out);
        // Its late report does not count it again.
        let out = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 9,
            outcome: mgmt::TX_DELIVERED,
            ack_rssi: None,
        })));
        assert!(node_queued(&out).is_empty(), "{out:?}");
        assert_eq!(e.node_payloads()[0].queued, 1);
        // The reply ends: the node is published, the second line still queued.
        let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 1, true, "b");
        assert_eq!(node_queued(&out), [1]);

        // The second line delivered, then answered: nothing is queued any more.
        let out = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 10,
            outcome: mgmt::TX_DELIVERED,
            ack_rssi: None,
        })));
        assert_eq!(
            node_queued(&out),
            [0],
            "delivered and awaiting the reply is not queued"
        );
        agree(&out);
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let reply = NodeMsg::Shell(radio::NodeShellChunk {
            cmd_id: 2,
            result: 0,
            chunk: 0,
            last: true,
            text: "c",
        });
        let n = radio::encode_node_msg(&reply, &mut env).unwrap();
        let out = e.handle(Input::SerialFrame(SerialMsg::Uplink {
            src: 0xAB12,
            counter: 2, // after the first reply's two chunks
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        }));
        assert_eq!(node_queued(&out), [0]);
    }

    /// Only the last value of a property matters: a newer set replaces the waiting one, in its
    /// place in the order.
    #[test]
    fn a_newer_set_replaces_the_waiting_one_of_its_property() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_control");
        let set = |e: &mut Engine, prop: &str, body: &str| {
            e.handle(mqtt_in(
                &format!("tower/nodes/0x0000ab12/set/{prop}"),
                body.as_bytes(),
            ))
        };
        let out = set(&mut e, "brightness", "10");
        let (req, _) = sent_pushes(&out)[0].clone();
        let _ = reply(&mut e, req, mgmt::MGMT_FULL, &[]);
        let _ = set(&mut e, "speed", "200");
        for v in ["20", "30", "40"] {
            let out = set(&mut e, "brightness", v);
            assert!(sent_pushes(&out).is_empty());
        }
        let labels: Vec<&str> = e.nodes[0]
            .props
            .waiting
            .iter()
            .map(|w| w.label.as_str())
            .collect();
        assert_eq!(labels, ["set brightness = 40", "set speed = 200"]);
    }

    /// Two pushes under way when the queue fills come back refused one after the other, the
    /// second after a later set already waits: the waiting order is still the order asked for.
    #[test]
    fn waiting_sets_keep_the_order_they_were_asked_for_in() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_control");
        let set = |e: &mut Engine, prop: &str, body: &str| {
            e.handle(mqtt_in(
                &format!("tower/nodes/0x0000ab12/set/{prop}"),
                body.as_bytes(),
            ))
        };
        // Both issued before any answer: the first is sent, the second waits for the request slot.
        let out = set(&mut e, "power-relay", "on");
        let (first, _) = sent_pushes(&out)[0].clone();
        let out = set(&mut e, "strip", "on");
        assert!(sent_pushes(&out).is_empty(), "one request at a time");
        // The first is refused: it waits, and the second request goes out.
        let out = reply(&mut e, first, mgmt::MGMT_FULL, &[]);
        let (second, _) = sent_pushes(&out)[0].clone();
        // A third set arrives meanwhile and joins the waiting one.
        let _ = set(&mut e, "speed", "200");
        // The second is refused too: it goes between the two, where it was asked for.
        let _ = reply(&mut e, second, mgmt::MGMT_FULL, &[]);
        let labels: Vec<&str> = e.nodes[0]
            .props
            .waiting
            .iter()
            .map(|w| w.label.as_str())
            .collect();
        assert_eq!(
            labels,
            ["set power-relay = on", "set strip = on", "set speed = 200"]
        );
    }

    /// A waiting set whose queue report was lost is tried again after a while; a refusal of
    /// another kind is logged and the set is gone; a time sync never waits (it would arrive late).
    #[test]
    fn waiting_sets_are_retried_and_other_refusals_are_logged() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_control");
        let set = |e: &mut Engine, prop: &str, body: &str| {
            e.handle(mqtt_in(
                &format!("tower/nodes/0x0000ab12/set/{prop}"),
                body.as_bytes(),
            ))
        };
        let out = set(&mut e, "power-relay", "on");
        let (req, _) = sent_pushes(&out)[0].clone();
        let _ = reply(&mut e, req, mgmt::MGMT_FULL, &[]);
        let mut retried = None;
        for _ in 0..WAITING_RETRY_TICKS + 1 {
            let out = e.handle(Input::Tick);
            if let Some((req, _)) = sent_pushes(&out).first() {
                retried = Some(*req);
                break;
            }
        }
        let req = retried.expect("a blind retry within WAITING_RETRY_TICKS");
        // The node is gone from the gateway meanwhile: logged, not kept.
        let out = reply(&mut e, req, mgmt::MGMT_NOT_FOUND, &[]);
        assert!(
            logged(
                &out,
                "set power-relay = on for node 0x0000ab12 not queued: not found"
            ),
            "{out:?}"
        );
        assert!(e.nodes[0].props.waiting.is_empty());

        // A time sync refused as full is logged and dropped.
        let mut out = Vec::new();
        e.queue_time(&mut out, 0xAB12);
        let (req, _) = sent_pushes(&out)[0].clone();
        let out = reply(&mut e, req, mgmt::MGMT_FULL, &[]);
        assert!(
            logged(&out, "time sync for node 0x0000ab12 not queued"),
            "{out:?}"
        );
        assert!(e.nodes[0].props.waiting.is_empty());
    }

    /// Sets waiting on the host were checked against the node's app: a board flashed with
    /// another one drops them.
    #[test]
    fn waiting_sets_are_dropped_when_the_app_changes() {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_control");
        let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/set/power-relay", b"on"));
        let (req, _) = sent_pushes(&out)[0].clone();
        let _ = reply(&mut e, req, mgmt::MGMT_FULL, &[]);
        assert_eq!(e.nodes[0].props.waiting.len(), 1);
        let out = e.handle(info_uplink(0xAB12, 9, "radio_climate"));
        assert!(logged(&out, "1 waiting set(s) dropped"), "{out:?}");
        assert!(e.nodes[0].props.waiting.is_empty());
    }

    #[test]
    fn a_node_that_wants_time_gets_a_sync() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(
            &NodeMsg::Info(radio::NodeInfo {
                firmware_name: "radio_thermostat",
                firmware_version: "v0.1.0",
                session_id: 1,
                table: table_of("radio_thermostat"),
                sleeping: true,
                wants_time: true,
            }),
            &mut env,
        )
        .unwrap();
        let out = e.handle(Input::SerialFrame(SerialMsg::Uplink {
            src: 0xAB12,
            counter: 2,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        }));
        assert!(pushes(&e, &out, &mut 0) >= 1);
        assert!(
            out.iter()
                .any(|o| matches!(o, Output::Event(Event::Log(l)) if l.contains("time sync")))
        );
    }

    // ---- review fixes -------------------------------------------------------------

    fn mqtt_in(topic: &str, payload: &[u8]) -> Input {
        Input::MqttIn {
            topic: topic.into(),
            payload: payload.to_vec(),
            retain: false,
        }
    }

    fn logs(out: &[Output]) -> Vec<&str> {
        out.iter()
            .filter_map(|o| match o {
                Output::Event(Event::Log(l)) => Some(l.as_str()),
                _ => None,
            })
            .collect()
    }

    fn rpc_rsp(out: &[Output], id: &str) -> RpcResponse {
        let raw = publishes(out, &format!("tower/gateway/rsp/{id}"));
        assert_eq!(raw.len(), 1, "one response for {id}");
        serde_json::from_slice(raw[0]).unwrap()
    }

    #[test]
    fn unnamed_node_is_auto_named_from_info() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "", NODE_FLAG_UNNAMED);
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(
            &NodeMsg::Info(radio::NodeInfo {
                firmware_name: "radio_button",
                firmware_version: "v0.1.0",
                session_id: 1,
                table: table_of("radio_button"),
                sleeping: true,
                wants_time: false,
            }),
            &mut env,
        )
        .unwrap();
        let out = e.handle(Input::SerialFrame(SerialMsg::Uplink {
            src: 0xAB12,
            counter: 1,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        }));
        let op = out.iter().find_map(sent_op).expect("a NodeUpdate goes out");
        assert!(op.1.contains("NodeUpdate"), "{}", op.1);
        assert!(op.1.contains("button:0"), "auto-name in {}", op.1);
    }

    #[test]
    fn shell_req_roundtrip_queue_and_chunks() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", NODE_FLAG_SLEEPING);
        // 1. MQTT shell request → QueuePush.
        let out = e.handle(Input::MqttIn {
            topic: "tower/nodes/0x0000ab12/shell/req".into(),
            payload: serde_json::to_vec(&payload::ShellReq {
                id: "u-1".into(),
                line: "led on".into(),
                ttl: 0,
            })
            .unwrap(),
            retain: false,
        });
        let (req_id, op) = out.iter().find_map(sent_op).expect("QueuePush goes out");
        assert!(op.contains("QueuePush"), "{op}");
        // 2. QueueId reply → retained pending mirror.
        let qid = postcard::to_stdvec(&QueueId { item: 9 }).unwrap();
        let out = reply(&mut e, req_id, MGMT_OK, &qid);
        let pend = publishes(&out, "tower/nodes/0x0000ab12/shell/pending");
        assert!(!pend.is_empty());
        let entries: Vec<payload::PendingEntry> = serde_json::from_slice(pend[0]).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].r#ref, 9);
        assert_eq!(entries[0].line, "led on");
        // 3. The node's reply chunks → shell/rsp; done clears pending.
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(
            &NodeMsg::Shell(radio::NodeShellChunk {
                cmd_id: 1, // first allocated cmd_id
                result: 0,
                chunk: 0,
                last: true,
                text: "ok",
            }),
            &mut env,
        )
        .unwrap();
        let out = e.handle(Input::SerialFrame(SerialMsg::Uplink {
            src: 0xAB12,
            counter: 2,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        }));
        let rsp_raw = publishes(&out, "tower/nodes/0x0000ab12/shell/rsp");
        assert_eq!(rsp_raw.len(), 1);
        let rsp: payload::ShellRsp = serde_json::from_slice(rsp_raw[0]).unwrap();
        assert_eq!(
            (rsp.id.as_str(), rsp.text.as_str(), rsp.done),
            ("u-1", "ok", true)
        );
        // Pending mirror emptied.
        let pend = publishes(&out, "tower/nodes/0x0000ab12/shell/pending");
        assert!(!pend.is_empty());
        let entries: Vec<payload::PendingEntry> = serde_json::from_slice(pend[0]).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn unknown_rpc_answers_error_on_rsp_topic() {
        let mut e = engine();
        let out = e.handle(Input::MqttIn {
            topic: "tower/gateway/cmd".into(),
            payload: serde_json::to_vec(&RpcRequest {
                id: "u-9".into(),
                op: "frobnicate".into(),
                params: serde_json::Value::Null,
            })
            .unwrap(),
            retain: false,
        });
        let raw = publishes(&out, "tower/gateway/rsp/u-9");
        assert_eq!(raw.len(), 1);
        let rsp: RpcResponse = serde_json::from_slice(raw[0]).unwrap();
        assert!(!rsp.ok);
    }

    #[test]
    fn first_hello_after_attach_is_a_reboot() {
        // Reality: the boot Hello of the session we attached to is consumed by the startup
        // `describe` probe, so the engine starts with NO pinned session. The first Hello it
        // ever sees therefore already means "the dongle rebooted since attach"; the old
        // test hid the bug by injecting a pinning Hello first.
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 3, "u-2", "/x");
        let out = e.handle(Input::SerialFrame(SerialMsg::Hello {
            firmware_name: "radio_gateway".into(),
            firmware_version: "v0.1.0".into(),
            session_id: 8,
        }));
        let rsp = last_shell_rsp(&out);
        assert!(rsp.error.is_some(), "the lost queue item fails loudly");
        let ops: Vec<String> = out.iter().filter_map(sent_op).map(|(_, op)| op).collect();
        assert!(ops.iter().any(|o| o.contains("Describe")));
        assert!(
            queued_ops(&e).iter().any(|o| o.contains("NodeList")),
            "next in line"
        );
        // The same session again (a console restart without a reboot) is benign…
        let out = e.handle(Input::SerialFrame(SerialMsg::Hello {
            firmware_name: "radio_gateway".into(),
            firmware_version: "v0.1.0".into(),
            session_id: 8,
        }));
        assert!(out.iter().find_map(sent_op).is_none(), "no resync");
        // …a new one is the next reboot.
        let out = e.handle(Input::SerialFrame(SerialMsg::Hello {
            firmware_name: "radio_gateway".into(),
            firmware_version: "v0.1.0".into(),
            session_id: 9,
        }));
        let ops = all_ops(&e, &out);
        assert!(
            ops.iter().filter(|o| o.contains("Describe")).count() == 1
                && ops.last().unwrap().contains("QueueList"),
            "{ops:?}"
        );
    }

    #[test]
    fn mgmt_timeout_fails_the_rpc() {
        let mut e = engine();
        let out = e.handle(Input::MqttIn {
            topic: "tower/gateway/cmd".into(),
            payload: br#"{"id":"u-3","op":"node_list"}"#.to_vec(),
            retain: false,
        });
        assert!(out.iter().find_map(sent_op).is_some());
        let mut failed = false;
        for _ in 0..(MGMT_TIMEOUT_TICKS + 1) {
            let out = e.handle(Input::Tick);
            if !publishes(&out, "tower/gateway/rsp/u-3").is_empty() {
                failed = true;
            }
        }
        assert!(failed, "the pending RPC must fail after the timeout ticks");
    }

    #[test]
    fn ambient_stat_publishes_and_feeds_the_graph() {
        let mut e = engine();
        let out = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Channel {
            channel: 0,
            rssi: -98,
        })));
        assert!(!publishes(&out, "tower/radio/rssi").is_empty());
        assert!(out.iter().any(|o| matches!(
            o,
            Output::Event(Event::Radio(RadioSample::Ambient { dbm: -98, .. }))
        )));
    }

    #[test]
    fn mqtt_reconnect_republishes_retained_world() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(Input::MqttUp);
        assert!(!publishes(&out, "tower/gateway/status").is_empty());
        assert!(!publishes(&out, "tower/nodes/0x0000ab12").is_empty());
        assert!(!publishes(&out, "tower/nodes/0x0000ab12/shell/pending").is_empty());
        assert!(
            out.iter()
                .any(|o| matches!(o, Output::Subscribe(f) if f == "tower/gateway/cmd"))
        );
    }

    // ---- shared helpers for the outcome-arm tests below ----

    /// Deliver one `NodeMsg::Shell` reply chunk from `src` as an uplink.
    fn shell_chunk_uplink(
        e: &mut Engine,
        src: u32,
        cmd_id: u16,
        chunk: u16,
        last: bool,
        text: &str,
    ) -> Vec<Output> {
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(
            &NodeMsg::Shell(radio::NodeShellChunk {
                cmd_id,
                result: 0,
                chunk,
                last,
                text,
            }),
            &mut env,
        )
        .unwrap();
        e.handle(Input::SerialFrame(SerialMsg::Uplink {
            src,
            counter: chunk as u32,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        }))
    }

    /// The last `ShellRsp` published to any `.../shell/rsp` topic in `out`.
    fn last_shell_rsp(out: &[Output]) -> payload::ShellRsp {
        let raw = out
            .iter()
            .rev()
            .find_map(|o| match o {
                Output::Publish { topic, payload, .. } if topic.ends_with("/shell/rsp") => {
                    Some(payload.clone())
                }
                _ => None,
            })
            .expect("a shell/rsp publish");
        serde_json::from_slice(&raw).unwrap()
    }

    /// Install a node and queue one shell command against it; returns the queue `item`.
    fn queue_shell(e: &mut Engine, id: u32, item: u16, rpc: &str, line: &str) {
        with_node(e, id, "kitchen", NODE_FLAG_SLEEPING);
        let req = format!(r#"{{"id":"{rpc}","line":"{line}"}}"#);
        let out = e.handle(Input::MqttIn {
            topic: format!("tower/nodes/{}/shell/req", topics::node_hex(id)),
            payload: req.into_bytes(),
            retain: false,
        });
        let (req_id, op) = out.iter().find_map(sent_op).expect("QueuePush goes out");
        assert!(op.contains("QueuePush"), "{op}");
        let qid = postcard::to_stdvec(&QueueId { item }).unwrap();
        let _ = reply(e, req_id, MGMT_OK, &qid);
    }

    // ---- shell response: chunk-gap truncation ----

    #[test]
    fn shell_lost_chunk_marks_truncated() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 9, "u-1", "/log tail");
        // Chunk 0 arrives cleanly (cmd_id 1 = the first allocated shell cmd_id).
        let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 0, false, "aa");
        let rsp = last_shell_rsp(&out);
        assert_eq!((rsp.chunk, rsp.text.as_str(), rsp.truncated), (0, "aa", false));
        // Chunk 1 was CRC-dropped: chunk 2 (last) opens a gap → truncated, but the text that
        // did arrive is still delivered.
        let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 2, true, "cc");
        let rsp = last_shell_rsp(&out);
        assert_eq!((rsp.chunk, rsp.text.as_str(), rsp.done), (2, "cc", true));
        assert!(
            rsp.truncated,
            "a chunk-index gap must flag the response truncated"
        );
    }

    /// Whether `out`, or the requests waiting for the dongle's slot, carry a `QueueDrop`.
    fn drops_queued(e: &Engine, out: &[Output]) -> Vec<String> {
        out.iter()
            .filter_map(sent_op)
            .map(|(_, op)| op)
            .chain(queued_ops(e))
            .filter(|op| op.contains("QueueDrop"))
            .collect()
    }

    #[test]
    fn a_reply_to_an_unconfirmed_downlink_drops_it_from_the_queue() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
        // The node's ACK of the downlink was lost: the gateway keeps the item for a retry.
        let out = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 9,
            outcome: mgmt::TX_NOT_DELIVERED,
            ack_rssi: None,
        })));
        assert!(drops_queued(&e, &out).is_empty());
        // Its reply proves the delivery: the item is dropped, once, and the reply still
        // completes the dialog.
        let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 0, false, "aa");
        let drops = drops_queued(&e, &out);
        assert_eq!(drops.len(), 1, "{drops:?}");
        assert!(
            drops[0].contains("node_addr: 43794") && drops[0].contains("item: Some(9)"),
            "{drops:?}"
        );
        assert_eq!(last_shell_rsp(&out).text, "aa");
        let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 1, true, "bb");
        assert!(drops_queued(&e, &out).is_empty(), "the drop is not repeated");
        let rsp = last_shell_rsp(&out);
        assert!(rsp.done && !rsp.truncated);
    }

    #[test]
    fn a_reply_to_a_confirmed_downlink_drops_nothing() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
        let _ = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 9,
            outcome: mgmt::TX_DELIVERED,
            ack_rssi: Some(-50),
        })));
        let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 0, true, "aa");
        assert!(drops_queued(&e, &out).is_empty(), "the gateway already popped it");
    }

    // ---- TX outcomes on a queued shell command ----

    #[test]
    fn tx_expired_fails_pending_shell_and_clears_it() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
        // The gateway reports the queue item's TTL expired before it could be delivered.
        let out = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 9,
            outcome: mgmt::TX_EXPIRED,
            ack_rssi: None,
        })));
        let rsp = last_shell_rsp(&out);
        assert!(rsp.done);
        assert!(
            rsp.error.as_deref().unwrap_or_default().contains("TTL expired"),
            "{:?}",
            rsp.error
        );
        // The pending mirror is cleared.
        let pend = publishes(&out, "tower/nodes/0x0000ab12/shell/pending");
        let entries: Vec<PendingEntry> = serde_json::from_slice(pend.last().unwrap()).unwrap();
        assert!(entries.is_empty());
    }

    #[test]
    fn tx_delivered_then_reply_timeout() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
        // Delivered (node ACKed): the pending stays; we now await the node's shell reply.
        let out = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 9,
            outcome: mgmt::TX_DELIVERED,
            ack_rssi: Some(-50),
        })));
        assert!(
            publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").is_empty(),
            "delivery alone must not answer the dialog"
        );
        // No reply within SHELL_REPLY_TIMEOUT_TICKS → a terminal timeout error.
        let mut timed_out = None;
        for _ in 0..=SHELL_REPLY_TIMEOUT_TICKS {
            let out = e.handle(Input::Tick);
            if !publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").is_empty() {
                timed_out = Some(last_shell_rsp(&out));
            }
        }
        let rsp = timed_out.expect("a delivered-but-unanswered command must time out");
        assert!(rsp.done);
        assert!(
            rsp.error.as_deref().unwrap_or_default().contains("no reply"),
            "{:?}",
            rsp.error
        );
    }

    // ---- on_mgmt_done arms ----

    /// A renewal is asked for (the answer says so, no more), shows in the node's message until the
    /// dongle reports its end, and the end is told before the node's message says that it is over.
    #[test]
    fn a_key_renewal_shows_until_the_dongle_reports_its_end() {
        const NODE: &str = "tower/nodes/0x0000ab12";
        let renewing = |out: &[Output]| -> Vec<bool> {
            publishes(out, NODE)
                .iter()
                .map(|p| serde_json::from_slice::<payload::Node>(p).unwrap().renewing)
                .collect()
        };
        let ended = |e: &mut Engine, node: u32| {
            e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::KeyRenewed {
                node,
            })))
        };
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let ask = |e: &mut Engine, id: &str, result: u8| {
            let request = format!(r#"{{"id":"{id}","op":"renew_key","params":{{"addr":"kitchen"}}}}"#);
            let out = e.handle(Input::MqttIn {
                topic: "tower/gateway/cmd".into(),
                payload: request.into_bytes(),
                retain: false,
            });
            let (req_id, op) = out.iter().find_map(sent_op).expect("NodeRenewKey issued");
            assert!(op.contains("NodeRenewKey { addr: 43794 }"), "{op}");
            assert!(renewing(&out).is_empty(), "nothing is known before the answer");
            reply(e, req_id, result, &[])
        };
        // Refused: the node's message says nothing new.
        assert!(renewing(&ask(&mut e, "u-1", mgmt::MGMT_NOT_FOUND)).is_empty());
        assert_eq!(renewing(&ask(&mut e, "u-2", MGMT_OK)), [true]);
        // Of a node the registry does not have: nothing to say.
        assert!(ended(&mut e, 0xFFFF).is_empty());
        let out = ended(&mut e, 0xAB12);
        assert_eq!(renewing(&out), [false]);
        let at = |topic: &str| {
            out.iter()
                .position(|o| matches!(o, Output::Publish { topic: t, .. } if t == topic))
                .unwrap_or_else(|| panic!("{topic} is published"))
        };
        assert!(at("tower/nodes/0x0000ab12/key-renewed") < at(NODE));
    }

    #[test]
    fn reveal_key_answers_with_hex_key() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(Input::MqttIn {
            topic: "tower/gateway/cmd".into(),
            payload: br#"{"id":"u-rk","op":"reveal_key","params":{"addr":"0x0000ab12"}}"#.to_vec(),
            retain: false,
        });
        let (req_id, op) = out.iter().find_map(sent_op).expect("NodeRevealKey issued");
        assert!(op.contains("NodeRevealKey"), "{op}");
        let key = [
            0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
        ];
        let rec = postcard::to_stdvec(&NodeKey {
            addr: 0xAB12,
            key,
            tx_floor: 3073,
            rx_floor: 42,
        })
        .unwrap();
        let out = reply(&mut e, req_id, MGMT_OK, &rec);
        let raw = publishes(&out, "tower/gateway/rsp/u-rk");
        assert_eq!(raw.len(), 1);
        let rsp: RpcResponse = serde_json::from_slice(raw[0]).unwrap();
        assert!(rsp.ok);
        assert_eq!(rsp.data["addr"], "0x0000ab12");
        assert_eq!(rsp.data["key"], "0123456789abcdef0001020304050607");
        // The counter history travels with the key.
        assert_eq!(rsp.data["tx_floor"], 3073);
        assert_eq!(rsp.data["rx_floor"], 42);
    }

    /// `node_add` hands a moved key's counter floors to the gateway (absent = 0, a freshly
    /// minted key) and refuses floors that are not u32 numbers.
    #[test]
    fn node_add_carries_the_counter_floors() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-a1","op":"node_add","params":{"addr":"0x0000ef56","key":"00112233445566778899aabbccddeeff","tx_floor":3073,"rx_floor":42}}"#,
        ));
        let (_, op) = out.iter().find_map(sent_op).expect("NodeAdd issued");
        assert!(
            op.contains("tx_floor: 3073") && op.contains("rx_floor: 42"),
            "{op}"
        );
        // The first is in flight, so this one waits its turn in the queue (one request at a time).
        e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-a2","op":"node_add","params":{"addr":"0x0000ef57","key":"00112233445566778899aabbccddeeff"}}"#,
        ));
        let op = queued_ops(&e)
            .into_iter()
            .find(|op| op.contains("addr: 61271")) // 0x0000ef57
            .expect("NodeAdd queued");
        assert!(op.contains("tx_floor: 0") && op.contains("rx_floor: 0"), "{op}");
        for (i, bad) in [r#""12""#, "-1", "4294967296", "1.5"].into_iter().enumerate() {
            let req = format!(
                r#"{{"id":"u-b{i}","op":"node_add","params":{{"addr":"0x0000ef58","key":"00112233445566778899aabbccddeeff","tx_floor":{bad}}}}}"#
            );
            let out = e.handle(mqtt_in("tower/gateway/cmd", req.as_bytes()));
            assert!(out.iter().find_map(sent_op).is_none(), "{bad} must be refused");
            assert!(
                rpc_rsp(&out, &format!("u-b{i}"))
                    .error
                    .unwrap()
                    .contains("tx_floor")
            );
        }
    }

    fn click_uplink(src: u32, counter: u32) -> Input {
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(
            &NodeMsg::Event {
                table: mark_of("motion"),
                id: props::common::BUTTON,
                value: 2,
                count: 1,
            },
            &mut env,
        )
        .unwrap();
        Input::SerialFrame(SerialMsg::Uplink {
            src,
            counter,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        })
    }

    /// Replays across a gateway reboot: the dongle's lanes are persisted lazily, so it may
    /// forward an already-seen counter again; the host publishes each counter once, in order,
    /// and a re-key (`node_add`) lets a restarted counter through.
    #[test]
    fn uplink_at_or_below_the_last_counter_is_dropped() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        // Every accepted uplink shows on the raw feed, whatever the node's kind.
        let button = "tower/nodes/0x0000ab12/uplink";
        let first = e.handle(click_uplink(0xAB12, 40));
        assert_eq!(publishes(&first, button).len(), 1);
        // The first value of an unknown kind queued a Describe: answer it.
        drain(&mut e, first);
        assert!(publishes(&e.handle(click_uplink(0xAB12, 40)), button).is_empty());
        assert!(publishes(&e.handle(click_uplink(0xAB12, 12)), button).is_empty());
        // A node reboot jumps its counter to the next reserved block: still published.
        assert_eq!(publishes(&e.handle(click_uplink(0xAB12, 1065)), button).len(), 1);
        // Re-keyed: the node may restart at 1.
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-rk2","op":"node_add","params":{"addr":"0x0000ab12","key":"00112233445566778899aabbccddeeff","name":"kitchen"}}"#,
        ));
        let (req_id, _) = out.iter().find_map(sent_op).expect("NodeAdd issued");
        reply(&mut e, req_id, MGMT_OK, &[]);
        assert_eq!(publishes(&e.handle(click_uplink(0xAB12, 1)), button).len(), 1);
    }

    #[test]
    fn node_remove_clears_retained_topics() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(Input::MqttIn {
            topic: "tower/gateway/cmd".into(),
            payload: br#"{"id":"u-rm","op":"node_remove","params":{"addr":"0x0000ab12"}}"#.to_vec(),
            retain: false,
        });
        let (req_id, op) = out.iter().find_map(sent_op).expect("NodeRemove issued");
        assert!(op.contains("NodeRemove"), "{op}");
        let out = reply(&mut e, req_id, MGMT_OK, &[]);
        // An empty retained payload clears the node and its pending queue for any subscriber that
        // held the retained value (its `state/*` topics too: `report_uplink_maps_to_retained_state_topics`).
        for topic in ["tower/nodes/0x0000ab12", "tower/nodes/0x0000ab12/shell/pending"] {
            let cleared = out.iter().any(|o| {
                matches!(o, Output::Publish { topic: t, payload, retain: true }
                    if t == topic && payload.is_empty())
            });
            assert!(cleared, "missing empty retained publish for {topic}");
        }
        let rsp: RpcResponse = serde_json::from_slice(publishes(&out, "tower/gateway/rsp/u-rm")[0]).unwrap();
        assert!(rsp.ok);
    }

    #[test]
    fn ota_pairing_timeout_answers_joined_null() {
        let mut e = engine();
        let out = e.handle(Input::MqttIn {
            topic: "tower/gateway/cmd".into(),
            payload: br#"{"id":"u-ota","op":"node_add_ota","params":{"window":5}}"#.to_vec(),
            retain: false,
        });
        let (req_id, op) = out.iter().find_map(sent_op).expect("PairingOpen issued");
        assert!(op.contains("PairingOpen"), "{op}");
        // The window closed unjoined: the device answers MGMT_TIMEOUT. That is a normal
        // outcome for a pairing window, so the RPC succeeds with joined:null (not an error).
        let out = reply(&mut e, req_id, mgmt::MGMT_TIMEOUT, &[]);
        let raw = publishes(&out, "tower/gateway/rsp/u-ota");
        assert_eq!(raw.len(), 1);
        let rsp: RpcResponse = serde_json::from_slice(raw[0]).unwrap();
        assert!(rsp.ok, "MGMT_TIMEOUT on a pairing window is not an error");
        assert!(rsp.data["joined"].is_null());
    }

    /// A registered node that asks to pair gets no answer over the radio; its person learns why from
    /// the host, for as long as the window is open.
    #[test]
    fn a_refused_join_is_on_the_pairing_topic_while_the_window_is_open() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let refused = || Input::SerialFrame(SerialMsg::Stat(RadioStat::JoinRefused { node: 0xAB12 }));
        let pairing = |out: &[Output]| -> Option<payload::Pairing> {
            let p = publishes(out, "tower/gateway/pairing").last().copied()?;
            Some(serde_json::from_slice(p).unwrap())
        };
        assert!(e.handle(refused()).is_empty(), "no window here");
        let req_id = open_ota(&mut e, 30);
        let out = e.handle(refused());
        let p = pairing(&out).expect("published");
        assert_eq!(
            (p.state.as_str(), p.refused_node(), p.joined),
            ("open", Some(0xAB12), None)
        );
        assert!(out.iter().any(|o| matches!(o, Output::Event(Event::Log(l))
            if l == "node 0x0000ab12 (kitchen) asks to pair, but it is registered: remove it first")));
        // It stays there with the countdown, and ends with the window.
        assert_eq!(
            pairing(&e.handle(Input::Tick)).unwrap().refused_node(),
            Some(0xAB12)
        );
        let out = reply(&mut e, req_id, mgmt::MGMT_TIMEOUT, &[]);
        assert_eq!(pairing(&out).unwrap().refused, None);
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-2","op":"node_add_ota","params":{}}"#,
        ));
        assert_eq!(
            pairing(&out).unwrap().refused,
            None,
            "the next window starts without it"
        );
    }

    /// Open an OTA window of `window` s over MQTT (RPC id `u-ota`); the PairingOpen's req_id.
    fn open_ota(e: &mut Engine, window: u16) -> u16 {
        let cmd = format!(r#"{{"id":"u-ota","op":"node_add_ota","params":{{"window":{window}}}}}"#);
        let out = e.handle(mqtt_in("tower/gateway/cmd", cmd.as_bytes()));
        let (req_id, op) = out.iter().find_map(sent_op).expect("PairingOpen issued");
        assert!(op.contains("PairingOpen"), "{op}");
        req_id
    }

    #[test]
    fn ota_join_reaches_the_rpc_the_pairing_topic_and_the_log() {
        let mut e = engine();
        let req_id = open_ota(&mut e, 5);
        let paired = postcard::to_stdvec(&Paired { addr: 0xCD34 }).unwrap();
        let out = reply(&mut e, req_id, MGMT_OK, &paired);
        let rsp = rpc_rsp(&out, "u-ota");
        assert!(rsp.ok);
        assert_eq!(rsp.data["joined"], "0x0000cd34");
        let pairing = publishes(&out, "tower/gateway/pairing");
        let p: payload::Pairing = serde_json::from_slice(pairing.last().unwrap()).unwrap();
        assert_eq!(p.state, "idle");
        assert_eq!(p.joined.as_deref(), Some("0x0000cd34"));
        assert!(
            logs(&out).iter().any(|l| l.contains("node 0x0000cd34 paired")),
            "{:?}",
            logs(&out)
        );
    }

    #[test]
    fn ota_window_waits_out_the_pairing_slack() {
        // The gateway may answer up to PAIRING_SLACK_S after the window (a registry commit
        // absorbing an EEPROM compaction): the RPC must still be pending until then.
        let mut e = engine();
        let _ = open_ota(&mut e, 5);
        for _ in 0..(5 + PAIRING_SLACK_S - 1) {
            let out = e.handle(Input::Tick);
            assert!(
                publishes(&out, "tower/gateway/rsp/u-ota").is_empty(),
                "answered too early"
            );
        }
        let out = e.handle(Input::Tick);
        let rsp = rpc_rsp(&out, "u-ota");
        assert!(!rsp.ok, "past the slack the window fails as a device timeout");
    }

    #[test]
    fn late_paired_after_the_host_gave_up_is_reported_not_dropped() {
        let mut e = engine();
        let req_id = open_ota(&mut e, 5);
        for _ in 0..(5 + PAIRING_SLACK_S) {
            let _ = e.handle(Input::Tick);
        }
        // The gateway committed a node after all: it is registered, so it must be reported.
        let paired = postcard::to_stdvec(&Paired { addr: 0xCD34 }).unwrap();
        let out = reply(&mut e, req_id, MGMT_OK, &paired);
        assert!(
            logs(&out)
                .iter()
                .any(|l| l.contains("0x0000cd34") && l.contains("after")),
            "{:?}",
            logs(&out)
        );
        let pairing = publishes(&out, "tower/gateway/pairing");
        let p: payload::Pairing = serde_json::from_slice(pairing.last().unwrap()).unwrap();
        assert_eq!(p.joined.as_deref(), Some("0x0000cd34"));
        assert!(
            e.pending_mgmt.iter().any(|p| matches!(p.op, OpKind::NodeList)),
            "the registry mirror is refreshed"
        );
        assert!(e.nodes.iter().any(|n| n.entry.addr == 0xCD34), "mirrored at once");
        // Reported once: a duplicate of the same answer is stale.
        let out = reply(&mut e, req_id, MGMT_OK, &paired);
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn late_window_expiry_after_the_host_gave_up_is_silent() {
        let mut e = engine();
        let req_id = open_ota(&mut e, 5);
        for _ in 0..(5 + PAIRING_SLACK_S) {
            let _ = e.handle(Input::Tick);
        }
        let out = reply(&mut e, req_id, mgmt::MGMT_TIMEOUT, &[]);
        assert!(out.is_empty(), "the expiry only confirms the timeout: {out:?}");
    }

    // ---- more uplink → topic mappings (alongside `button_uplink_maps_to_topic`) ----

    #[test]
    fn describe_rpc_reports_band_and_channel() {
        // `nodes add --port` provisions the node with these; without them it defaulted
        // to band 0 / channel 0 and could never reach a us915 or channel-1/2 gateway.
        let mut e = engine();
        e.describe.band = 1;
        e.describe.channel = 2;
        let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-d","op":"describe"}"#));
        let (req_id, _) = out.iter().find_map(sent_op).expect("Describe issued");
        // A reply that doesn't parse leaves the startup describe authoritative.
        let out = reply(&mut e, req_id, MGMT_OK, &[]);
        let rsp = rpc_rsp(&out, "u-d");
        assert_eq!(rsp.data["gateway"], "0x00000001");
        assert_eq!(
            (rsp.data["band"].as_u64(), rsp.data["channel"].as_u64()),
            (Some(1), Some(2))
        );
    }

    #[test]
    fn retained_command_is_ignored_and_cleared() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        for topic in ["tower/gateway/cmd", "tower/nodes/0x0000ab12/shell/req"] {
            let out = e.handle(Input::MqttIn {
                topic: topic.into(),
                payload: br#"{"id":"u-r","op":"node_remove","line":"x","params":{"addr":"0x0000ab12"}}"#
                    .to_vec(),
                retain: true,
            });
            assert!(
                out.iter().find_map(sent_op).is_none(),
                "a retained replay never runs"
            );
            assert!(
                out.iter().any(
                    |o| matches!(o, Output::Publish { topic: t, payload, retain: true }
                    if t == topic && payload.is_empty())
                ),
                "the stored copy is cleared on {topic}"
            );
        }
        // The clear echoing back (an empty live publish) is silently ignored.
        assert!(e.handle(mqtt_in("tower/gateway/cmd", b"")).is_empty());
    }

    #[test]
    fn malformed_and_oversized_requests_are_refused() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let long = "x".repeat(payload::MAX_REQUEST_ID + 1);
        for id in ["a/b", "+", long.as_str()] {
            let rpc = format!(r#"{{"id":"{id}","op":"node_list"}}"#);
            let out = e.handle(mqtt_in("tower/gateway/cmd", rpc.as_bytes()));
            assert!(out.iter().find_map(sent_op).is_none(), "{id:?} must not run");
            assert!(
                !out.iter().any(|o| matches!(o, Output::Publish { .. })),
                "no response topic can be built from {id:?}"
            );
            let sh = format!(r#"{{"id":"{id}","line":"x"}}"#);
            let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/shell/req", sh.as_bytes()));
            assert!(out.iter().find_map(sent_op).is_none());
            assert!(!out.iter().any(|o| matches!(o, Output::Publish { .. })));
        }
        let big = format!(
            r#"{{"id":"u-big","op":"node_list","pad":"{}"}}"#,
            "y".repeat(5000)
        );
        let out = e.handle(mqtt_in("tower/gateway/cmd", big.as_bytes()));
        assert!(
            out.iter().find_map(sent_op).is_none(),
            "oversized command refused"
        );
        assert!(logs(&out).iter().any(|l| l.contains("oversized")));
    }

    #[test]
    fn duplicate_request_id_runs_once() {
        // QoS-1 is at-least-once: a redelivered request must not run twice.
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let req = br#"{"id":"u-dup","line":"led on"}"#;
        let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/shell/req", req));
        assert!(out.iter().find_map(sent_op).is_some());
        let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/shell/req", req));
        assert!(out.iter().find_map(sent_op).is_none(), "redelivery dropped");
        assert!(logs(&out).iter().any(|l| l.contains("duplicate")));
    }

    #[test]
    fn rpc_responses_route_by_origin_not_id() {
        let mut e = engine();
        // An MQTT client minting a TUI-looking id still gets its answer on MQTT…
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"tui-cbl-0","op":"frobnicate"}"#,
        ));
        assert!(!rpc_rsp(&out, "tui-cbl-0").ok);
        assert!(!out.iter().any(|o| matches!(o, Output::Event(Event::Rpc(_)))));
        // …and a frontend RPC with any id comes back as an event, never published.
        let out = e.handle(Input::Frontend(FrontendCmd::Rpc(RpcRequest {
            id: "anything".into(),
            op: "frobnicate".into(),
            params: serde_json::Value::Null,
        })));
        assert!(
            out.iter()
                .any(|o| matches!(o, Output::Event(Event::Rpc(r)) if r.id == "anything"))
        );
        assert!(!out.iter().any(|o| matches!(o, Output::Publish { .. })));
    }

    #[test]
    fn unanswered_enqueue_fails_the_shell_dialog() {
        // QueuePush carries no RPC id; its timeout used to vanish silently.
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(mqtt_in(
            "tower/nodes/0x0000ab12/shell/req",
            br#"{"id":"u-q","line":"x"}"#,
        ));
        assert!(out.iter().find_map(sent_op).is_some());
        let mut failed = None;
        for _ in 0..=MGMT_TIMEOUT_TICKS {
            let out = e.handle(Input::Tick);
            if !publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").is_empty() {
                failed = Some(last_shell_rsp(&out));
            }
        }
        let rsp = failed.expect("a terminal shell/rsp error");
        assert_eq!(rsp.id, "u-q");
        assert!(rsp.done && rsp.error.as_deref().unwrap().contains("not queued"));
        assert!(
            e.pending_mgmt.iter().any(|p| matches!(p.op, OpKind::QueueSync)),
            "a queue resync follows, to drop the item if only the reply was lost"
        );
    }

    #[test]
    fn serial_down_fails_requests_immediately() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let _ = e.handle(Input::SerialDown {
            error: "unplugged".into(),
        });
        let out = e.handle(mqtt_in(
            "tower/nodes/0x0000ab12/shell/req",
            br#"{"id":"u-s","line":"x"}"#,
        ));
        assert!(
            !out.iter().any(|o| matches!(o, Output::SerialSend(_))),
            "frame would be dropped"
        );
        let rsp = last_shell_rsp(&out);
        assert!(rsp.error.as_deref().unwrap().contains("serial link is down"));
        let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-l","op":"node_list"}"#));
        assert!(
            rpc_rsp(&out, "u-l")
                .error
                .unwrap()
                .contains("serial link is down")
        );
    }

    #[test]
    fn startup_queue_sync_purges_a_previous_hosts_items() {
        let mut e = engine();
        let start = e.start();
        let ops: Vec<(u16, String)> = start.iter().filter_map(sent_op).collect();
        assert_eq!(ops.len(), 1, "one request at a time: {ops:?}");
        let out = reply(&mut e, ops[0].0, MGMT_OK, &node_entry_record(0xAB12, "k", 0));
        let sync = out
            .iter()
            .find_map(sent_op)
            .expect("the queue sync follows the NodeList");
        assert!(sync.1.contains("QueueList"), "{sync:?}");
        let ops = [ops[0].clone(), sync];
        // The device still holds item 5 for 0xAB12 from a previous `tower gateway`.
        let stale = postcard::to_stdvec(&QueueEntry {
            node_addr: 0xAB12,
            item: 5,
            age: 100,
            ttl: 3600,
            data: &[1, 2, 3],
        })
        .unwrap();
        let out = reply(&mut e, ops[1].0, MGMT_OK, &stale);
        let sent: Vec<String> = out.iter().filter_map(sent_op).map(|(_, op)| op).collect();
        assert!(
            sent.iter()
                .any(|o| o.contains("QueueDrop") && o.contains("Some(5)")),
            "{sent:?}"
        );
        assert!(logs(&out).iter().any(|l| l.contains("stale")));
    }

    #[test]
    fn resync_after_serial_drop_fails_lost_commands() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
        let _ = e.handle(Input::SerialDown {
            error: "unplugged".into(),
        });
        let out = e.handle(Input::SerialUp);
        let (probe, op) = out.iter().find_map(sent_op).expect("SerialUp probes the dongle");
        assert!(op.contains("Describe"), "{op}");
        // Its answer frees the request slot for the queue sync.
        let out = reply(&mut e, probe, MGMT_OK, &[]);
        let sync = out
            .iter()
            .filter_map(sent_op)
            .find(|(_, op)| op.contains("QueueList"))
            .expect("SerialUp reconciles the queue");
        // The gateway no longer holds item 9: the command was lost; say so.
        let out = reply(&mut e, sync.0, MGMT_OK, &[]);
        let rsp = last_shell_rsp(&out);
        assert_eq!(rsp.id, "u-1");
        assert!(rsp.error.as_deref().unwrap().contains("no longer queued"));
        let pend = publishes(&out, "tower/nodes/0x0000ab12/shell/pending");
        let entries: Vec<PendingEntry> = serde_json::from_slice(pend.last().unwrap()).unwrap();
        assert!(entries.is_empty(), "the retained mirror is corrected");
    }

    #[test]
    fn undelivered_pending_expires_without_a_report() {
        // No TX_EXPIRED ever arrives (missed reboot / link drop): the TTL backstop fires.
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", NODE_FLAG_SLEEPING);
        let out = e.handle(mqtt_in(
            "tower/nodes/0x0000ab12/shell/req",
            br#"{"id":"u-t","line":"x","ttl":5}"#,
        ));
        let (req_id, _) = out.iter().find_map(sent_op).unwrap();
        let _ = reply(
            &mut e,
            req_id,
            MGMT_OK,
            &postcard::to_stdvec(&QueueId { item: 4 }).unwrap(),
        );
        let mut failed = None;
        for _ in 0..(5 + SHELL_TTL_GRACE_TICKS + 1) {
            let out = e.handle(Input::Tick);
            if !publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").is_empty() {
                failed = Some(last_shell_rsp(&out));
            }
        }
        let rsp = failed.expect("the pending entry must not live forever");
        assert!(rsp.error.as_deref().unwrap().contains("TTL"), "{:?}", rsp.error);
    }

    #[test]
    fn queue_drop_without_ref_prunes_the_whole_mirror() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-qd","op":"queue_drop","params":{"addr":"0x0000ab12"}}"#,
        ));
        assert!(
            out.iter()
                .filter_map(sent_op)
                .any(|(_, op)| op.contains("item: None"))
        );
        let pend = publishes(&out, "tower/nodes/0x0000ab12/shell/pending");
        let entries: Vec<PendingEntry> = serde_json::from_slice(pend.last().unwrap()).unwrap();
        assert!(entries.is_empty(), "no phantom pendings");
        assert!(last_shell_rsp(&out).error.as_deref() == Some("dequeued"));
    }

    #[test]
    fn queue_drop_rejects_out_of_range_refs() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        for (i, r) in ["65545", "0", "-1", "\"9\""].iter().enumerate() {
            let id = format!("u-r{i}");
            let req =
                format!(r#"{{"id":"{id}","op":"queue_drop","params":{{"addr":"0x0000ab12","ref":{r}}}}}"#);
            let out = e.handle(mqtt_in("tower/gateway/cmd", req.as_bytes()));
            assert!(
                out.iter().find_map(sent_op).is_none(),
                "ref {r} must not truncate into a drop"
            );
            assert!(rpc_rsp(&out, &id).error.unwrap().contains("ref"));
        }
    }

    #[test]
    fn node_names_must_be_unique_printable_and_not_addresses() {
        let mut e = engine();
        let start = e.start();
        let (req_id, _) = start.iter().find_map(sent_op).unwrap();
        let recs = [
            node_entry_record(0xAB12, "kitchen", 0),
            node_entry_record(0xCD34, "garage", 0),
        ]
        .concat();
        let _ = reply(&mut e, req_id, MGMT_OK, &recs);
        for (i, name) in [
            "kitchen",
            " kitchen ",
            "bad\u{1b}[2J",
            "rtl\u{202E}x",
            "0x00000001",
            "",
            "   ",
        ]
        .iter()
        .enumerate()
        {
            let id = format!("u-n{i}");
            let req = serde_json::json!({
                "id": id, "op": "node_rename", "params": { "addr": "0x0000cd34", "name": name }
            });
            let out = e.handle(mqtt_in("tower/gateway/cmd", &serde_json::to_vec(&req).unwrap()));
            assert!(out.iter().find_map(sent_op).is_none(), "{name:?} must be refused");
            assert!(!rpc_rsp(&out, &id).ok);
        }
        // Renaming a node to its own current name is fine; so is a fresh printable name.
        for name in ["garage", "dílna 2"] {
            let req = serde_json::json!({
                "id": "u-ok", "op": "node_rename", "params": { "addr": "0x0000cd34", "name": name }
            });
            let mut e2 = engine();
            e2.nodes = e.nodes.clone();
            e2.registry_synced = true;
            let out = e2.handle(mqtt_in("tower/gateway/cmd", &serde_json::to_vec(&req).unwrap()));
            assert!(out.iter().find_map(sent_op).is_some(), "{name:?} is valid");
        }
        // node_add validates the same way.
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-add","op":"node_add","params":{"addr":"0x0000ef56","key":"00112233445566778899aabbccddeeff","name":"garage"}}"#,
        ));
        assert!(rpc_rsp(&out, "u-add").error.unwrap().contains("already used"));
    }

    /// A name is stored in NFC, and one that would look the same as another node's (another
    /// case, the decomposed form macOS types) is refused naming the other; a long one says its
    /// length in bytes.
    #[test]
    fn a_name_that_looks_like_another_is_refused() {
        let mut e = engine();
        let start = e.start();
        let (req_id, _) = start.iter().find_map(sent_op).unwrap();
        let recs = [
            node_entry_record(0xAB12, "kuchyň", 0),
            node_entry_record(0xCD34, "garage", 0),
        ]
        .concat();
        let _ = reply(&mut e, req_id, MGMT_OK, &recs);
        let rename = |e: &mut Engine, id: &str, name: &str| {
            let req = serde_json::json!({
                "id": id, "op": "node_rename", "params": { "addr": "0x0000cd34", "name": name }
            });
            e.handle(mqtt_in("tower/gateway/cmd", &serde_json::to_vec(&req).unwrap()))
        };
        // The decomposed form is the same name once stored; another case looks the same.
        let out = rename(&mut e, "u-nfd", "kuchyn\u{30C}");
        let error = rpc_rsp(&out, "u-nfd").error.unwrap();
        assert_eq!(error, "name \"kuchyň\" is already used by 0x0000ab12");
        let out = rename(&mut e, "u-case", "Kuchyn\u{30C}");
        let error = rpc_rsp(&out, "u-case").error.unwrap();
        assert!(
            error.contains("is too close to \"kuchyň\" of 0x0000ab12"),
            "{error}"
        );
        let out = rename(&mut e, "u-long", "pracovní stůl u okna");
        assert_eq!(
            rpc_rsp(&out, "u-long").error.unwrap(),
            "name is 22 bytes, at most 16 (a letter such as č or ů takes 2)"
        );
        // A decomposed name of its own is stored composed.
        let _ = rename(&mut e, "u-ok", "dílna\u{30C}");
        assert_eq!(
            e.nodes[1].entry.name, "díln\u{1CE}",
            "a + caron is ǎ, one character"
        );
    }

    fn button_uplink(src: u32) -> Input {
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(
            &NodeMsg::Event {
                table: mark_of("motion"),
                id: props::common::BUTTON,
                value: 2,
                count: 1,
            },
            &mut env,
        )
        .unwrap();
        Input::SerialFrame(SerialMsg::Uplink {
            src,
            counter: 1,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        })
    }

    #[test]
    fn unregistered_uplinks_are_dropped_not_published() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(button_uplink(0xCD34));
        assert!(
            !out.iter().any(|o| matches!(o, Output::Publish { .. })),
            "nothing about an unregistered sender reaches MQTT"
        );
        assert!(logs(&out).iter().any(|l| l.contains("unregistered")));
        assert!(
            out.iter()
                .filter_map(sent_op)
                .any(|(_, op)| op.contains("NodeList")),
            "the first drop re-lists in case the mirror is stale"
        );
        // Bounded noise: the 2nd..9th drops are silent, the 10th logs again.
        for _ in 2..10 {
            assert!(logs(&e.handle(button_uplink(0xCD34))).is_empty());
        }
        assert!(logs(&e.handle(button_uplink(0xCD34)))[0].contains("10 so far"));
    }

    #[test]
    fn uplinks_before_the_first_registry_sync_are_held_then_replayed() {
        let mut e = engine();
        let start = e.start();
        let (req_id, _) = start.iter().find_map(sent_op).unwrap();
        let out = e.handle(button_uplink(0xAB12));
        assert!(out.is_empty(), "held, not dropped, before the mirror exists");
        let out = reply(&mut e, req_id, MGMT_OK, &node_entry_record(0xAB12, "k", 0));
        assert_eq!(
            publishes(&out, "tower/nodes/0x0000ab12/uplink").len(),
            1,
            "replayed once the registry landed"
        );
    }

    #[test]
    fn ota_joined_node_is_mirrored_before_the_list_refresh() {
        // The joined node's first NodeInfo races the NodeList refresh: it must not be
        // dropped as unregistered (that would also skip the auto-name).
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-ota","op":"node_add_ota","params":{"window":5}}"#,
        ));
        let (req_id, _) = out.iter().find_map(sent_op).unwrap();
        let joined = postcard::to_stdvec(&Paired { addr: 0xCD34 }).unwrap();
        let _ = reply(&mut e, req_id, MGMT_OK, &joined);
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(
            &NodeMsg::Info(radio::NodeInfo {
                firmware_name: "radio_button",
                firmware_version: "v0.1.0",
                session_id: 1,
                table: table_of("radio_button"),
                sleeping: true,
                wants_time: false,
            }),
            &mut env,
        )
        .unwrap();
        let out = e.handle(Input::SerialFrame(SerialMsg::Uplink {
            src: 0xCD34,
            counter: 1,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        }));
        // Queued behind the registry refresh the join triggered (one request at a time).
        assert!(
            out.iter().find_map(sent_op).is_none(),
            "the refresh holds the slot"
        );
        let op = queued_ops(&e)
            .into_iter()
            .find(|o| o.contains("NodeUpdate"))
            .expect("auto-name NodeUpdate");
        assert!(op.contains("button:0"), "{op}");
    }

    /// `nodes add --ota --name` renames the node right after the join, while the join's registry
    /// refresh (which still lists it unnamed) is in flight; the node's first `NodeInfo` then
    /// lands before the rename is answered. Found on the bench: the auto-name went out after
    /// the rename and overwrote it.
    #[test]
    fn a_rename_right_after_the_join_is_not_auto_named_over() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-ota","op":"node_add_ota","params":{"window":5}}"#,
        ));
        let (req_id, _) = out.iter().find_map(sent_op).unwrap();
        let joined = postcard::to_stdvec(&Paired { addr: 0xCD34 }).unwrap();
        let out = reply(&mut e, req_id, MGMT_OK, &joined);
        let (list_id, op) = out.iter().find_map(sent_op).expect("the join's registry refresh");
        assert!(op.contains("NodeList"), "{op}");
        let _ = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-ren","op":"node_rename","params":{"addr":"0x0000cd34","name":"porch"}}"#,
        ));
        // The refresh answers with the registry as it was before the rename.
        let mut registry = node_entry_record(0xAB12, "kitchen", 0);
        registry.extend(node_entry_record(0xCD34, "", NODE_FLAG_UNNAMED));
        let out = reply(&mut e, list_id, MGMT_OK, &registry);
        let (update_id, op) = out.iter().find_map(sent_op).expect("the rename goes out");
        assert!(op.contains("NodeUpdate") && op.contains("porch"), "{op}");

        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(
            &NodeMsg::Info(radio::NodeInfo {
                firmware_name: "radio_button",
                firmware_version: "v0.1.0",
                session_id: 1,
                table: table_of("radio_button"),
                sleeping: true,
                wants_time: false,
            }),
            &mut env,
        )
        .unwrap();
        let _ = e.handle(Input::SerialFrame(SerialMsg::Uplink {
            src: 0xCD34,
            counter: 1,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        }));
        assert!(
            !queued_ops(&e).iter().any(|o| o.contains("button")),
            "no auto-name behind the rename: {:?}",
            queued_ops(&e)
        );
        // Answer everything that goes out from here (the rename, the flags update the info
        // queued, their refreshes) as the device would; nothing may auto-name the node.
        let mut out = reply(&mut e, update_id, MGMT_OK, &[]);
        assert!(rpc_rsp(&out, "u-ren").ok);
        let mut registry = node_entry_record(0xAB12, "kitchen", 0);
        registry.extend(node_entry_record(0xCD34, "porch", NODE_FLAG_SLEEPING));
        for _ in 0..8 {
            let Some((id, op)) = out.iter().find_map(sent_op) else {
                break;
            };
            assert!(!op.contains("button"), "auto-named over the rename: {op}");
            out = reply(
                &mut e,
                id,
                MGMT_OK,
                if op.contains("NodeList") { &registry } else { &[] },
            );
        }
        let _ = e.handle(Input::SerialFrame(SerialMsg::Uplink {
            src: 0xCD34,
            counter: 2,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        }));
        assert!(queued_ops(&e).is_empty(), "{:?}", queued_ops(&e));
        assert_eq!(
            e.nodes
                .iter()
                .find(|n| n.entry.addr == 0xCD34)
                .unwrap()
                .entry
                .name,
            "porch"
        );
    }

    /// `queue_list` lists every node's queue without an `addr`, and refuses one that names no
    /// node instead of falling back to "all".
    #[test]
    fn queue_list_refuses_an_unknown_node() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"q-1","op":"queue_list","params":{"addr":"cellar"}}"#,
        ));
        let rsp = rpc_rsp(&out, "q-1");
        assert!(!rsp.ok && rsp.error.as_deref() == Some("unknown node"), "{rsp:?}");
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"q-2","op":"queue_list","params":{"addr":"kitchen"}}"#,
        ));
        let (_, op) = out.iter().find_map(sent_op).expect("a named node is listed");
        assert!(op.contains("43794"), "{op}"); // 0xAB12
    }

    /// `reboot` pulses the dongle's reset line and answers at once; the new session's `Hello` does
    /// the rest. While the serial link is down it is refused, and nothing is pulsed.
    #[test]
    fn reboot_pulses_the_reset_line_only_while_the_link_is_up() {
        let mut e = engine();
        let _ = e.start();
        let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"r-1","op":"reboot"}"#));
        assert!(out.contains(&Output::SerialReset), "{out:?}");
        assert!(rpc_rsp(&out, "r-1").ok);
        let _ = e.handle(Input::SerialDown { error: "gone".into() });
        let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"r-2","op":"reboot"}"#));
        assert!(!out.contains(&Output::SerialReset), "{out:?}");
        let rsp = rpc_rsp(&out, "r-2");
        assert!(
            !rsp.ok && rsp.error.as_deref() == Some("serial link down"),
            "{rsp:?}"
        );
    }

    /// The dongle takes management requests through a one-deep inbox, so the engine sends one
    /// at a time: the next goes out when the previous is answered or times out, a `PairingOpen`
    /// (answered only when its window ends) frees the slot after `PAIRING_PICKUP_TICKS`, and a
    /// serial drop fails what never went out.
    #[test]
    fn management_requests_go_out_one_at_a_time() {
        let mut e = engine();
        let start = e.start();
        let sent: Vec<(u16, String)> = start.iter().filter_map(sent_op).collect();
        assert_eq!(sent.len(), 1, "{sent:?}");
        let rpc = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-q","op":"describe"}"#));
        assert!(rpc.iter().find_map(sent_op).is_none());
        // The rest wait in issue order and leave one by one, on answers or timeouts.
        let waiting = queued_ops(&e).len();
        assert_eq!(waiting, 2, "{:?}", queued_ops(&e));
        let out = reply(&mut e, sent[0].0, MGMT_OK, &[]);
        assert_eq!(out.iter().filter_map(sent_op).count(), 1);
        assert_eq!(queued_ops(&e).len(), waiting - 1);
        for _ in 0..MGMT_TIMEOUT_TICKS {
            let _ = e.handle(Input::Tick);
        }
        assert_eq!(queued_ops(&e).len(), waiting - 2, "a timeout frees the slot too");
        // Drain the rest, then a PairingOpen holds the slot only for its pickup time.
        while let Some(p) = e.pending_mgmt.iter().find(|p| p.frame.is_none()) {
            let req = p.req_id;
            let _ = reply(&mut e, req, MGMT_OK, &[]);
        }
        let _ = open_ota(&mut e, 30);
        let list = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-l","op":"node_list"}"#));
        assert!(list.iter().find_map(sent_op).is_none(), "waits for the pickup");
        let mut sent_after = None;
        for t in 1..=PAIRING_PICKUP_TICKS {
            let out = e.handle(Input::Tick);
            if out
                .iter()
                .filter_map(sent_op)
                .any(|(_, op)| op.contains("NodeList"))
            {
                sent_after = Some(t);
                break;
            }
        }
        assert_eq!(sent_after, Some(PAIRING_PICKUP_TICKS));
        // A serial drop fails the requests that never went out, at once.
        let rpc = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-d","op":"describe"}"#));
        assert!(
            rpc.iter().find_map(sent_op).is_none(),
            "queued behind the NodeList"
        );
        let out = e.handle(Input::SerialDown {
            error: "unplugged".into(),
        });
        assert!(
            !rpc_rsp(&out, "u-d").ok,
            "failed at the drop, not after a timeout"
        );
    }

    #[test]
    fn broker_errors_are_reported_even_before_the_first_connect() {
        let mut e = engine();
        let out = e.handle(Input::MqttDown {
            error: "connection refused: bad user name or password".into(),
        });
        assert!(logs(&out)[0].contains("cannot connect to the broker: connection refused"));
        let _ = e.handle(Input::MqttUp);
        let out = e.handle(Input::MqttDown { error: "eof".into() });
        assert!(logs(&out)[0].starts_with("mqtt lost"));
    }

    /// A `NodeInfo` heartbeat from `src`, running firmware `fw`, as an uplink.
    fn info_uplink(src: u32, counter: u32, fw: &str) -> Input {
        info_naming(src, counter, fw, table_of(fw))
    }

    /// The same with the table it names.
    fn info_naming(src: u32, counter: u32, fw: &str, table: u32) -> Input {
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let n = radio::encode_node_msg(
            &NodeMsg::Info(radio::NodeInfo {
                firmware_name: fw,
                firmware_version: "v0.1.0",
                session_id: 1,
                table,
                sleeping: true,
                wants_time: false,
            }),
            &mut env,
        )
        .unwrap();
        Input::SerialFrame(SerialMsg::Uplink {
            src,
            counter,
            rssi: -60,
            lqi: 30,
            data: env[..n].to_vec(),
        })
    }

    /// One chunk of a successful management answer.
    fn mgmt_chunk(req_id: u16, chunk: u16, last: bool, data: &[u8]) -> Input {
        Input::SerialFrame(SerialMsg::Mgmt {
            req_id,
            result: MGMT_OK,
            chunk,
            last,
            data: data.to_vec(),
        })
    }

    /// Answer every request the engine sends, in order, as the device would: a `NodeList` with
    /// `registry`, anything else with an empty success. Bounded, so a request loop fails the test.
    fn answer_all(e: &mut Engine, registry: &[u8]) {
        for _ in 0..16 {
            let Some(p) = e.pending_mgmt.iter().find(|p| p.frame.is_none()) else {
                return;
            };
            let (req_id, list) = (p.req_id, matches!(p.op, OpKind::NodeList));
            let _ = reply(e, req_id, MGMT_OK, if list { registry } else { &[] });
        }
        panic!("the engine kept sending requests: {:?}", queued_ops(e));
    }

    /// A `NodeList` answer with a lost middle chunk can't prove a node absent, and its records
    /// are spliced from the bytes around the gap: nothing is merged (no node vanishes, no retained
    /// topic is cleared, the startup sync stays pending), the RPC fails, and the registry is
    /// listed again.
    #[test]
    fn a_node_list_with_a_lost_chunk_is_not_merged() {
        let mut e = engine();
        let a = node_entry_record(0xAB12, "kitchen", 0);
        let registry = [a.clone(), node_entry_record(0xCD34, "porch", 0)].concat();
        // Chunks 0 and 2 of a three-chunk answer; chunk 1 (the end of the first record and the
        // start of the second) was lost.
        let gapped = |e: &mut Engine, req_id: u16| {
            let _ = e.handle(mgmt_chunk(req_id, 0, false, &registry[..a.len() - 3]));
            e.handle(mgmt_chunk(req_id, 2, true, &registry[a.len() + 4..]))
        };
        let start = e.start();
        let (list_id, _) = start.iter().find_map(sent_op).unwrap();
        let out = gapped(&mut e, list_id);
        assert!(!e.registry_synced, "the startup sync has not landed");
        assert!(e.nodes.is_empty(), "{:?}", e.nodes);
        assert!(
            queued_ops(&e).iter().any(|o| o.contains("NodeList")),
            "{:?}",
            queued_ops(&e)
        );
        let (sync, op) = out.iter().find_map(sent_op).expect("the queue sync goes out");
        assert!(op.contains("QueueList"), "{op}");
        let out = reply(&mut e, sync, MGMT_OK, &[]);
        let (relist, _) = out
            .iter()
            .find_map(sent_op)
            .expect("the registry is listed again");
        let _ = reply(&mut e, relist, MGMT_OK, &registry);
        assert!(e.registry_synced);

        let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-l","op":"node_list"}"#));
        let (list_id, _) = out.iter().find_map(sent_op).unwrap();
        let out = gapped(&mut e, list_id);
        let names: Vec<(u32, &str)> = e
            .nodes
            .iter()
            .map(|n| (n.entry.addr, n.entry.name.as_str()))
            .collect();
        assert_eq!(names, [(0xAB12, "kitchen"), (0xCD34, "porch")]);
        assert!(
            !out.iter()
                .any(|o| matches!(o, Output::Publish { payload, .. } if payload.is_empty())),
            "no retained topic is cleared: {out:?}"
        );
        assert!(!rpc_rsp(&out, "u-l").ok);
        assert!(
            out.iter()
                .filter_map(sent_op)
                .any(|(_, op)| op.contains("NodeList")),
            "the registry is listed again"
        );
    }

    /// A removal the bridge learns of only from a listing (a `node_remove` whose answer timed out
    /// although the dongle did remove the node) cleans up as the removal's answer does: each
    /// pending shell dialog ends with its one `done`, and every retained topic of the node clears.
    #[test]
    fn a_removal_seen_only_in_a_listing_cleans_up_like_node_remove() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 3, "u-2", "/x");
        let _ = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-rm","op":"node_remove","params":{"addr":"0x0000ab12"}}"#,
        ));
        let mut out = Vec::new();
        for _ in 0..=MGMT_TIMEOUT_TICKS {
            out.extend(e.handle(Input::Tick));
        }
        assert!(!rpc_rsp(&out, "u-rm").ok, "the removal's answer was lost");
        // The bridge asks for the listing by itself.
        let (list_id, op) = out.iter().filter_map(sent_op).next_back().unwrap();
        assert!(op.contains("NodeList"), "{op}");
        let out = reply(&mut e, list_id, MGMT_OK, &[]);
        assert!(e.nodes.is_empty());
        assert_eq!(publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").len(), 1);
        let rsp = last_shell_rsp(&out);
        assert_eq!(rsp.id, "u-2");
        assert!(
            rsp.done && rsp.error.as_deref() == Some("node removed"),
            "{rsp:?}"
        );
        for topic in ["tower/nodes/0x0000ab12", "tower/nodes/0x0000ab12/shell/pending"] {
            assert!(
                out.iter().any(
                    |o| matches!(o, Output::Publish { topic: t, payload, retain: true }
                    if t == topic && payload.is_empty())
                ),
                "missing empty retained publish for {topic}"
            );
        }
    }

    /// A rename refused up front (the serial link is down) never reaches the dongle, so the
    /// mirror keeps the old name.
    #[test]
    fn a_rename_refused_while_the_serial_link_is_down_is_not_mirrored() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let _ = e.handle(Input::SerialDown { error: "gone".into() });
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-ren","op":"node_rename","params":{"addr":"0x0000ab12","name":"porch"}}"#,
        ));
        assert!(!rpc_rsp(&out, "u-ren").ok);
        assert_eq!(e.nodes[0].entry.name, "kitchen");
        assert!(
            publishes(&out, "tower/nodes/0x0000ab12").is_empty(),
            "nothing renamed to publish"
        );
    }

    /// An auto-name still waiting for the request slot when the serial link drops is never sent,
    /// though the mirror took it: the reconnect lists the registry, which restores the device's
    /// truth (still unnamed), so the next heartbeat names the node for real.
    #[test]
    fn an_auto_name_lost_at_a_serial_drop_is_undone_by_the_reconnect() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "", NODE_FLAG_UNNAMED);
        // A request in flight holds the slot, so the auto-name waits.
        let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-d","op":"describe"}"#));
        let (held, _) = out.iter().find_map(sent_op).unwrap();
        let _ = e.handle(info_uplink(0xAB12, 1, "radio_button"));
        assert!(
            queued_ops(&e).iter().any(|o| o.contains("button:0")),
            "{:?}",
            queued_ops(&e)
        );
        let _ = e.handle(Input::SerialDown { error: "gone".into() });
        let _ = e.handle(Input::SerialUp);
        let _ = reply(&mut e, held, MGMT_OK, &[]);
        answer_all(&mut e, &node_entry_record(0xAB12, "", NODE_FLAG_UNNAMED));
        let n = &e.nodes[0].entry;
        assert!(
            n.name.is_empty() && n.flags & NODE_FLAG_UNNAMED != 0,
            "the device's truth: {n:?}"
        );
        let out = e.handle(info_uplink(0xAB12, 2, "radio_button"));
        assert!(
            out.iter()
                .filter_map(sent_op)
                .any(|(_, op)| op.contains("button:0")),
            "named again"
        );
    }

    /// A rename needs the node in the mirror. The dongle's `NodeUpdate` replaces the flags, so the
    /// host sends the node's flags with `unnamed` cleared (sent without flags, the node stayed
    /// unnamed and its next heartbeat auto-named over the rename), and the duplicate-name check
    /// needs the other names. Until the startup listing lands, the node is an `unknown node`.
    #[test]
    fn a_rename_needs_the_node_mirrored_and_clears_unnamed() {
        let mut e = engine();
        let start = e.start();
        let (list_id, _) = start.iter().find_map(sent_op).unwrap();
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-ren","op":"node_rename","params":{"addr":"0x0000cd34","name":"porch"}}"#,
        ));
        assert_eq!(rpc_rsp(&out, "u-ren").error.as_deref(), Some("unknown node"));
        assert!(
            !queued_ops(&e).iter().any(|o| o.contains("NodeUpdate")),
            "{:?}",
            queued_ops(&e)
        );
        let record = node_entry_record(0xCD34, "", NODE_FLAG_UNNAMED | NODE_FLAG_SLEEPING);
        let out = reply(&mut e, list_id, MGMT_OK, &record);
        let (sync, _) = out.iter().find_map(sent_op).unwrap();
        let _ = reply(&mut e, sync, MGMT_OK, &[]);
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-ren2","op":"node_rename","params":{"addr":"0x0000cd34","name":"porch"}}"#,
        ));
        let (_, op) = out.iter().find_map(sent_op).expect("the rename goes out");
        assert!(op.contains(&format!("flags: Some({NODE_FLAG_SLEEPING})")), "{op}");
    }

    /// A cancelled window stays the dongle's until it answers the cancelled `PairingOpen`: a new
    /// `node_add_ota` is refused until then, and once that answer is in, a new window opens and
    /// shows on `gateway/pairing`.
    #[test]
    fn a_new_pairing_window_waits_for_the_cancelled_one_to_close() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", 0);
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-a","op":"node_add_ota","params":{"window":30}}"#,
        ));
        let (open_a, _) = out.iter().find_map(sent_op).unwrap();
        let _ = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-c","op":"pairing_cancel"}"#,
        ));
        let mut cancel = None;
        for _ in 0..PAIRING_PICKUP_TICKS {
            cancel = cancel.or(e.handle(Input::Tick).iter().find_map(sent_op));
        }
        let (cancel, op) = cancel.expect("the cancel goes out after the pickup");
        assert!(op.contains("PairingCancel"), "{op}");
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-b","op":"node_add_ota","params":{"window":30}}"#,
        ));
        assert!(!rpc_rsp(&out, "u-b").ok, "window A is still open on the dongle");
        // The dongle takes the cancel: window A resolves unjoined, then the cancel is acked.
        let out = reply(&mut e, open_a, mgmt::MGMT_TIMEOUT, &[]);
        assert!(rpc_rsp(&out, "u-a").data["joined"].is_null());
        let out = reply(&mut e, cancel, MGMT_OK, &[]);
        assert!(rpc_rsp(&out, "u-c").ok);
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-b2","op":"node_add_ota","params":{"window":30}}"#,
        ));
        assert!(
            out.iter()
                .filter_map(sent_op)
                .any(|(_, op)| op.contains("PairingOpen"))
        );
        let pairing = publishes(&out, "tower/gateway/pairing");
        let p: payload::Pairing = serde_json::from_slice(pairing.last().unwrap()).unwrap();
        assert_eq!((p.state.as_str(), p.remaining), ("open", Some(30)));
    }

    /// An auto-name fits the dongle's name limit: a long kind is clipped (on a char boundary) so
    /// `kind:n` stays within `MAX_NODE_NAME`; the dongle refused a longer one, and the node, still
    /// unnamed, was named again on every heartbeat.
    #[test]
    fn auto_names_fit_the_name_limit() {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "", NODE_FLAG_UNNAMED);
        let out = e.handle(info_uplink(0xAB12, 1, "radio_greenhouse_monitor"));
        let (_, op) = out.iter().find_map(sent_op).expect("the auto-name goes out");
        assert!(op.contains("\"greenhouse-mon:0\""), "{op}");
        assert_eq!(e.nodes[0].entry.name, "greenhouse-mon:0");
        for n in [0, 9, 10, 12345] {
            let name = auto_name("ěěěěěěěěěě", n);
            assert!(name.len() <= mgmt::MAX_NODE_NAME, "{name}");
            assert!(name.ends_with(&format!("ě:{n}")), "{name}");
        }
    }

    /// An unanswered `queue_drop` may not have reached the dongle, whose item would then still run
    /// with nobody listening (its dialog already ended `dequeued`): the queue is resynced, as after
    /// an unanswered enqueue, so such an item is dropped as stale.
    #[test]
    fn an_unanswered_queue_drop_resyncs_the_queue() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 3, "u-2", "/x");
        let out = e.handle(mqtt_in(
            "tower/gateway/cmd",
            br#"{"id":"u-d","op":"queue_drop","params":{"addr":"0x0000ab12","ref":3}}"#,
        ));
        assert_eq!(last_shell_rsp(&out).error.as_deref(), Some("dequeued"));
        let mut out = Vec::new();
        for _ in 0..=MGMT_TIMEOUT_TICKS {
            out.extend(e.handle(Input::Tick));
        }
        assert!(!rpc_rsp(&out, "u-d").ok);
        assert!(
            e.pending_mgmt.iter().any(|p| matches!(p.op, OpKind::QueueSync)),
            "a queue resync follows"
        );
    }

    /// A long streamed reply keeps its dialog alive: every arriving chunk restarts the reply
    /// timeout, which only ends a reply the node has gone quiet on.
    #[test]
    fn a_streaming_reply_is_not_cut_while_its_chunks_keep_coming() {
        let mut e = engine();
        queue_shell(&mut e, 0xAB12, 9, "u-1", "/log tail");
        let _ = e.handle(Input::SerialFrame(SerialMsg::Stat(RadioStat::Tx {
            dest: 0xAB12,
            item: 9,
            outcome: mgmt::TX_DELIVERED,
            ack_rssi: None,
        })));
        let rsp = "tower/nodes/0x0000ab12/shell/rsp";
        for chunk in 0..3 {
            for _ in 0..SHELL_REPLY_TIMEOUT_TICKS - 1 {
                assert!(
                    publishes(&e.handle(Input::Tick), rsp).is_empty(),
                    "cut mid-stream"
                );
            }
            let out = shell_chunk_uplink(&mut e, 0xAB12, 1, chunk, false, "aa");
            assert!(last_shell_rsp(&out).error.is_none());
        }
        let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 3, true, "bb");
        let last = last_shell_rsp(&out);
        assert!(last.done && last.error.is_none() && !last.truncated, "{last:?}");
    }

    /// A refused enqueue answers the dialog in the shell's code space: the generic failure `1`,
    /// the dongle's reason in `error`. Its management code (`MGMT_FULL` = 4, `MGMT_BUSY` = 5)
    /// would read as another shell result (`5` is the shell's "denied").
    #[test]
    fn a_refused_enqueue_reports_the_generic_shell_failure() {
        for code in [mgmt::MGMT_FULL, mgmt::MGMT_BUSY, mgmt::MGMT_NOT_FOUND] {
            let mut e = engine();
            with_node(&mut e, 0xAB12, "kitchen", 0);
            let out = e.handle(mqtt_in(
                "tower/nodes/0x0000ab12/shell/req",
                br#"{"id":"u-q","line":"x"}"#,
            ));
            let (req_id, _) = out.iter().find_map(sent_op).unwrap();
            let out = reply(&mut e, req_id, code, &[]);
            let rsp = last_shell_rsp(&out);
            assert_eq!(rsp.result, 1, "code {code}");
            assert!(rsp.done);
            assert_eq!(rsp.error.as_deref(), payload::mgmt_error_str(code));
        }
    }
}
