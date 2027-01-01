//! Management schema: the typed op/reply contract of the gateway link.
//!
//! A host drives a device with [`MgmtRequest`](crate::msg::MgmtRequest) frames
//! (`{ req_id, op: MgmtOp }`; requests always fit a single frame). The device answers
//! with one or more [`MgmtResponse`](crate::msg::MgmtResponse) frames carrying the same
//! `req_id`, each with at most one postcard record, whose type depends on the op; the one that ends
//! the answer says how it went ([`MgmtResult`]). Only an [`MgmtResult::Ok`] has records.
//!
//! | op               | served by | reply records       |
//! |------------------|-----------|---------------------|
//! | [`MgmtOp::Describe`]      | both      | one [`DeviceInfo`]  |
//! | [`MgmtOp::NodeList`]      | gateway   | [`NodeEntry`] × N   |
//! | [`MgmtOp::NodeAdd`]       | gateway   | none                |
//! | [`MgmtOp::NodeRemove`]    | gateway   | none                |
//! | [`MgmtOp::NodeUpdate`]    | gateway   | none                |
//! | [`MgmtOp::NodeKeyReveal`] | gateway   | one [`NodeKey`]     |
//! | [`MgmtOp::NodeKeyRenew`]  | gateway   | none (the end: [`GatewayEvent::KeyRenewed`](crate::msg::GatewayEvent::KeyRenewed)) |
//! | [`MgmtOp::PairingOpen`]   | gateway   | one [`Paired`] (delayed; see below) |
//! | [`MgmtOp::PairingCancel`] | gateway   | none                |
//! | [`MgmtOp::QueuePush`]     | gateway   | one [`QueueId`]     |
//! | [`MgmtOp::QueueList`]     | gateway   | [`QueueEntry`] × N  |
//! | [`MgmtOp::QueueDrop`]     | gateway   | none                |
//! | [`MgmtOp::RssiConfig`]    | gateway   | none                |
//! | [`MgmtOp::Provision`]     | node      | one [`Provisioned`] |
//! | [`MgmtOp::JoinOpen`]      | node      | one [`Joined`] (delayed) |
//!
//! **Role probing.** `Describe` doubles as the authoritative "is this a gateway?"
//! check: a device answers with its [`DeviceRole`]; an op a device does not serve gets
//! [`MgmtResult::Unsupported`]. This is stronger than matching `Hello.firmware_name`, which is
//! display-only. The [`DeviceInfo`] reply also carries the firmware name and version, so a host
//! that attaches to an already-running device (and so never sees its boot `Hello`) can still
//! report them; the reply's own frame header carries the schema tag, so the lockstep check
//! needs nothing from the record.
//!
//! **Delayed responses.** `PairingOpen` / `JoinOpen` reply when their radio window
//! *resolves*: a join commits, the window expires ([`MgmtResult::Timeout`]), or it is
//! cancelled. That may be up to `window` seconds after the request, plus a tail: the
//! gateway's window runs from the request's arrival and it answers a JOIN_REQ only while a
//! whole handshake still fits, but its registry commit (and, for an expiry, its next loop
//! turn) can add a few seconds (a synchronous EEPROM compaction is the ~5 s worst case), and a
//! node's `Joined` follows its commit round (a confirmed uplink under the new key, retried for
//! up to ~20 s). A host waits the window plus such a slack, and treats an answer that still
//! arrives after it gave up as real (a late `Paired` is a registered node). The `req_id`
//! correlation makes this safe; a second open while one runs answers [`MgmtResult::Busy`].
//!
//! **Who makes AES keys.** OTA pairing derives the link key on both ends by an X25519 key
//! agreement (no key travels, in either direction). Over the cable the host mints it: device
//! PRNGs here are deterministic and explicitly non-cryptographic, so the key travels
//! host→device in `NodeAdd`/`Provision`, never the other way, except for the deliberate,
//! explicit [`MgmtOp::NodeKeyReveal`].
//!
//! The enums are **exhaustive**: postcard encodes variants by index, so appending one is
//! a schema change (it moves [`CONSOLE_TAG`](crate::CONSOLE_TAG); every end rebuilds from the
//! same checkout).

use core::fmt;

use postcard_schema::Schema;
use serde::{Deserialize, Serialize};

use crate::props::Class;

/// How an op ended ([`MgmtResponse::end`](crate::msg::MgmtResponse::end)).
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub enum MgmtResult {
    /// The op succeeded; the documented records (if any) are in the answer.
    Ok,
    /// The device does not serve this op (e.g. `NodeList` asked of a node).
    Unsupported,
    /// An argument failed validation (a name too long, an address of zero, ...).
    BadArgument,
    /// The node or the queue item named does not exist.
    NotFound,
    /// Capacity exhausted (registry slots, queue pool, per-node queue depth).
    Full,
    /// A conflicting operation is in flight (e.g. a pairing window is already open).
    Busy,
    /// Persisting to EEPROM failed; nothing was committed.
    Storage,
    /// A window op resolved without an event (the pairing window expired unjoined).
    Timeout,
}

impl fmt::Display for MgmtResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            MgmtResult::Ok => "ok",
            MgmtResult::Unsupported => "not supported by this device",
            MgmtResult::BadArgument => "bad argument",
            MgmtResult::NotFound => "not found",
            MgmtResult::Full => "capacity exhausted",
            MgmtResult::Busy => "busy",
            MgmtResult::Storage => "storage error",
            MgmtResult::Timeout => "timed out",
        })
    }
}

/// What became of one transmission of a downlink
/// ([`GatewayEvent::Downlink`](crate::msg::GatewayEvent::Downlink)).
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub enum TxOutcome {
    /// Confirmed delivery: the node ACKed.
    Delivered,
    /// All retransmissions exhausted without an ACK.
    NotDelivered,
    /// Radio busy (CSMA / mode); will be retried on the node's next uplink.
    Busy,
    /// Blocked by the duty-cycle governor; retried later.
    DutyLimited,
    /// Radio / crypto error.
    Error,
    /// Queue item expired (TTL) with no acknowledged delivery: never transmitted, or transmitted
    /// with no ACK (the node may have run it).
    Expired,
}

/// The radio band a network runs on. What it is on the air (frequencies, channels, the access rules)
/// is the SDK's `tower::radio::config`.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Band {
    /// EU 868 MHz.
    #[default]
    Eu868,
    /// US 915 MHz.
    Us915,
}

impl Band {
    /// Every band, in the order of the setting's values ([`props::BANDS`](crate::props::BANDS)).
    pub const ALL: [Band; 2] = [Band::Eu868, Band::Us915];

    /// Its name, as the `band` setting has it: `eu868`, `us915`.
    pub const fn name(self) -> &'static str {
        crate::props::BANDS[self as usize]
    }

    /// The band of a name.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.name() == name)
    }

    /// The band of the `band` setting's value.
    pub fn from_index(index: i32) -> Option<Self> {
        Self::ALL.get(usize::try_from(index).ok()?).copied()
    }
}

impl fmt::Display for Band {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Highest radio channel index ([`DeviceInfo::channel`], [`Provision::channel`]): duty-cycle mode
/// uses channels `0..=MAX_CHANNEL`, a node and its gateway on the same one. A higher index would
/// tune the synthesizer off the band's plan (channel 104 is ~889 MHz, outside EU 863-870 MHz).
pub const MAX_CHANNEL: u8 = 2;

/// Longest node name accepted by `NodeAdd` / `NodeUpdate` (bytes, UTF-8).
pub const MAX_NODE_NAME: usize = 16;

// --- ops -------------------------------------------------------------------------

/// One management operation.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub enum MgmtOp<'a> {
    /// Identify the device: role, network parameters, firmware. Both roles.
    Describe,
    /// List the registry, a [`NodeEntry`] per node. Gateway.
    NodeList,
    /// Install a node: persist it and start accepting its traffic.
    /// Either a key the host just minted (cable pairing: it provisioned the node on its own
    /// serial port; both floors `0`) or a key moved from another gateway, with the two counter
    /// floors its [`NodeKey`] export carried: the CCM nonce is `src ‖ counter ‖ …` and the
    /// counter belongs to the device, so a key installed on a device whose counter restarted
    /// would repeat that key's nonces. Gateway.
    NodeAdd {
        addr: u32,
        key: [u8; 16],
        /// Empty: the host names it once its first `NodeInfo` says what it is.
        name: &'a str,
        class: Class,
        /// Raise this gateway's own TX counter to at least this (durably) before the key is
        /// stored or used: the exporting gateway's [`NodeKey::tx_floor`]. `u32::MAX` (an unknown
        /// history) is refused with [`MgmtResult::BadArgument`]: re-key that node instead.
        tx_floor: u32,
        /// Start the node's replay lane at this counter: the exporting gateway's
        /// [`NodeKey::rx_floor`], so the node's recorded frames do not replay into the new one.
        rx_floor: u32,
    },
    /// Forget a node: registry, RAM peer slot, and its queued downlinks. Gateway.
    NodeRemove { addr: u32 },
    /// Update mutable metadata; `None` keeps the current value. Gateway.
    NodeUpdate {
        addr: u32,
        name: Option<&'a str>,
        class: Option<Class>,
        /// The node's table ([`NodeEntry::table`]), stored as given: the gateway never interprets it.
        table: Option<u32>,
    },
    /// Return the node's AES key as a [`NodeKey`] record (the only path that ever
    /// discloses a stored key). [`MgmtResult::Busy`] while a renewal of it is unfinished: the node may
    /// have the old key or the new one. Gateway.
    NodeKeyReveal { addr: u32 },
    /// Have the node's AES key replaced over the air (docs/firmware/radio.md, "Key renewal"). The
    /// answer says that it is on the gateway's list, not that it is done: a sleeping node is asked
    /// after its next uplink, and one that is away when it is back. The end is a
    /// [`GatewayEvent::KeyRenewed`](crate::msg::GatewayEvent::KeyRenewed); until then
    /// [`NodeEntry::renewing`] is set. The list is in RAM. Gateway.
    NodeKeyRenew { addr: u32 },
    /// Open the OTA pairing window for `window_s` seconds (the link key is derived by the
    /// pairing's X25519 key agreement). Replies (delayed) [`Paired`] or [`MgmtResult::Timeout`].
    /// Gateway.
    PairingOpen { window_s: u16 },
    /// Close an open pairing window; its pending response resolves [`MgmtResult::Timeout`].
    PairingCancel,
    /// Enqueue an opaque downlink (a `radio::NodeCmd` envelope built by the host)
    /// for delivery on the node's next uplink. Replies [`QueueId`]. Gateway.
    QueuePush {
        node_addr: u32,
        ttl_s: u16,
        data: &'a [u8],
    },
    /// List the pending downlinks, a [`QueueEntry`] each: one node's, or all (`None`). Gateway.
    QueueList { node_addr: Option<u32> },
    /// Drop one queued item (`Some(item)`) or a node's whole queue (`None`). Gateway.
    QueueDrop { node_addr: u32, item: Option<u16> },
    /// Set how often the gateway measures the RSSI of its channel
    /// ([`GatewayEvent::ChannelRssi`](crate::msg::GatewayEvent::ChannelRssi)); `0` = never. RAM-only
    /// override of the persisted `rssi-period` setting. Gateway.
    RssiConfig { period_ms: u32 },
    /// Over-the-cable provisioning: persist the network credentials on a node.
    /// Node (served only while on USB, which is exactly the cable-pairing case).
    Provision(Provision),
    /// Ask a node to run its OTA join for `window_s` seconds. Replies (delayed)
    /// [`Joined`] or [`MgmtResult::Timeout`]. Node.
    JoinOpen { window_s: u16 },
}

/// Network credentials installed on a node by [`MgmtOp::Provision`].
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct Provision {
    /// `Some` overrides the node's UID-derived radio address; `None` keeps it.
    pub addr: Option<u32>,
    pub gw_addr: u32,
    pub key: [u8; 16],
    pub band: Band,
    pub channel: u8,
}

/// What kind of device answered [`MgmtOp::Describe`], with what only that kind has.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceRole {
    Gateway {
        /// Registry slots.
        capacity: u8,
        /// Registered nodes.
        nodes: u8,
    },
    Node {
        /// The gateway it is paired with: it has that gateway's address and a key.
        gw_addr: Option<u32>,
    },
}

/// Reply record for [`MgmtOp::Describe`].
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct DeviceInfo<'a> {
    pub role: DeviceRole,
    /// The device's own radio address.
    pub addr: u32,
    pub band: Band,
    pub channel: u8,
    pub firmware_name: &'a str,
    /// The firmware version string (the same as `Hello.firmware_version`, e.g. `"v1.2.0"`),
    /// so a host that missed the boot `Hello` can still report it.
    pub firmware_version: &'a str,
}

/// Reply record for [`MgmtOp::NodeList`]: one registered node.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct NodeEntry<'a> {
    pub addr: u32,
    /// ≤ [`MAX_NODE_NAME`] bytes; empty until the operator or the host names it.
    pub name: &'a str,
    /// Whether a downlink waits for the node's next uplink or goes out at once.
    pub class: Class,
    /// The fingerprint of the node's property table ([`table`](crate::table)), which the host stored
    /// with [`MgmtOp::NodeUpdate`] when the node's `NodeInfo` named it, so a host that restarts knows
    /// it at once; [`NO_TABLE`](crate::table::NO_TABLE) until then (and after a pairing or a
    /// `NodeAdd`). Persisted in the registry, opaque to the gateway.
    pub table: u32,
    /// Seconds since the last uplink; `None` = none since gateway boot.
    /// RAM-only on the device (per-uplink EEPROM writes would burn the part).
    pub seen_s_ago: Option<u32>,
    /// RSSI of the last uplink; `None` = none since gateway boot.
    pub rssi: Option<i8>,
    /// Uplinks since gateway boot.
    pub uplinks: u32,
    /// Downlink items currently queued for this node.
    pub queued: u8,
    /// The node's key is to be renewed ([`MgmtOp::NodeKeyRenew`]) or its new one is not proved yet.
    pub renewing: bool,
}

/// Reply record for [`MgmtOp::NodeKeyReveal`]: the key plus the counter history that must
/// travel with it, for a [`MgmtOp::NodeAdd`] on another gateway (or on this one after its store
/// was lost). Both floors are a snapshot taken when the key was read: they cover only what had
/// been sent until then, so read them from the live gateway at the moment its keys move, and
/// let it send nothing more under them.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct NodeKey {
    pub addr: u32,
    pub key: [u8; 16],
    /// The gateway's TX counter floor: every counter it has sent, under any key, is below it.
    /// `u32::MAX` = its counter history is unknown (a lost watermark): the key cannot move.
    pub tx_floor: u32,
    /// The highest counter the gateway accepted from this node (`0` if never heard).
    pub rx_floor: u32,
}

/// Delayed reply record for [`MgmtOp::PairingOpen`]: a node joined the window (its handshake
/// ended in a valid JOIN_CONFIRM and the gateway committed it to its registry).
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Paired {
    pub addr: u32,
}

/// Reply record for [`MgmtOp::QueuePush`]: the handle for `QueueDrop` and the
/// `item` echoed in `GatewayEvent::Downlink` reports. Monotonic from 1 per gateway boot.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub struct QueueId {
    pub item: u16,
}

/// Reply record for [`MgmtOp::QueueList`]: one pending downlink.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct QueueEntry<'a> {
    pub node_addr: u32,
    pub item: u16,
    pub age_s: u16,
    pub ttl_s: u16,
    pub data: &'a [u8],
}

/// Reply record for [`MgmtOp::Provision`]: the node's effective radio address.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Provisioned {
    pub addr: u32,
}

/// Delayed reply record for [`MgmtOp::JoinOpen`]: the node joined a gateway and the gateway
/// acknowledged a confirmed uplink under the new key, the node's commit point (until then the
/// pairing is provisional, and it is discarded when the gateway never acknowledges it).
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Joined {
    pub gw_addr: u32,
}
