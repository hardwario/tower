//! Management schema: the typed op/reply contract of the gateway link.
//!
//! A host drives a device with [`MgmtRequest`](crate::msg::MgmtRequest) frames
//! (`{ req_id, op: MgmtOp }`; requests always fit a single frame). The device answers
//! with one or more [`MgmtResponse`](crate::msg::MgmtResponse) chunks carrying the same
//! `req_id`. The `data` fields of all chunks concatenate into a stream of postcard
//! records whose type depends on the op; reassemble, then decode with repeated
//! `postcard::take_from_bytes`. `result` is authoritative only on the `last` chunk;
//! a non-[`MGMT_OK`] result carries no records.
//!
//! | op               | served by | reply records       |
//! |------------------|-----------|---------------------|
//! | [`MgmtOp::Describe`]      | both      | one [`DeviceInfo`]  |
//! | [`MgmtOp::NodeList`]      | gateway   | [`NodeEntry`] × N (chunked) |
//! | [`MgmtOp::NodeAdd`]       | gateway   | none                |
//! | [`MgmtOp::NodeRemove`]    | gateway   | none                |
//! | [`MgmtOp::NodeUpdate`]    | gateway   | none                |
//! | [`MgmtOp::NodeRevealKey`] | gateway   | one [`NodeKey`]     |
//! | [`MgmtOp::NodeRenewKey`]  | gateway   | none (the end: [`RadioStat::KeyRenewed`](crate::msg::RadioStat::KeyRenewed)) |
//! | [`MgmtOp::PairingOpen`]   | gateway   | one [`Paired`] (delayed; see below) |
//! | [`MgmtOp::PairingCancel`] | gateway   | none                |
//! | [`MgmtOp::QueuePush`]     | gateway   | one [`QueueId`]     |
//! | [`MgmtOp::QueueList`]     | gateway   | [`QueueEntry`] × N (chunked) |
//! | [`MgmtOp::QueueDrop`]     | gateway   | none                |
//! | [`MgmtOp::StatsConfig`]   | gateway   | none                |
//! | [`MgmtOp::Provision`]     | node      | one [`ProvisionAck`] |
//! | [`MgmtOp::JoinOpen`]      | node      | one [`Joined`] (delayed) |
//!
//! **Role probing.** `Describe` doubles as the authoritative "is this a gateway?"
//! check: a device answers with its [`DeviceRole`]; an op a device does not serve gets
//! [`MGMT_UNSUPPORTED`]. This is stronger than matching `Hello.firmware_name`, which is
//! display-only. The [`DeviceInfo`] reply also carries the firmware name and version, so a host
//! that attaches to an already-running device (and so never sees its boot `Hello`) can still
//! report them; the reply's own frame header carries the schema tag, so the lockstep check
//! needs nothing from the record.
//!
//! **Delayed responses.** `PairingOpen` / `JoinOpen` reply when their radio window
//! *resolves*: a join commits, the window expires ([`MGMT_TIMEOUT`]), or it is
//! cancelled. That may be up to `window` seconds after the request, plus a tail: the
//! gateway's window runs from the request's arrival and it answers a JOIN_REQ only while a
//! whole handshake still fits, but its registry commit (and, for an expiry, its next loop
//! turn) can add a few seconds (a synchronous EEPROM compaction is the ~5 s worst case), and a
//! node's `Joined` follows its commit round (a confirmed uplink under the new key, retried for
//! up to ~20 s). A host waits the window plus such a slack, and treats an answer that still
//! arrives after it gave up as real (a late `Paired` is a registered node). The `req_id`
//! correlation makes this safe; a second open while one runs answers [`MGMT_BUSY`].
//!
//! **Who makes AES keys.** OTA pairing derives the link key on both ends by an X25519 key
//! agreement (no key travels, in either direction). Over the cable the host mints it: device
//! PRNGs here are deterministic and explicitly non-cryptographic, so the key travels
//! host→device in `NodeAdd`/`Provision`, never the other way, except for the deliberate,
//! explicit [`MgmtOp::NodeRevealKey`].
//!
//! This enum set is **exhaustive**: postcard encodes variants by index, so appending an op is
//! a schema change (it moves [`CONSOLE_TAG`](crate::CONSOLE_TAG); every end rebuilds from the
//! same checkout).

use postcard_schema::Schema;
use serde::{Deserialize, Serialize};

// --- result codes (MgmtResponse.result) ---------------------------------------

/// Op succeeded; the documented reply records (if any) are in `data`.
pub const MGMT_OK: u8 = 0;
/// The device does not serve this op (e.g. `NodeList` asked of a node).
pub const MGMT_UNSUPPORTED: u8 = 1;
/// An argument failed validation (name too long, bad band, zero id, …).
pub const MGMT_BAD_ARG: u8 = 2;
/// The referenced node / queue item does not exist.
pub const MGMT_NOT_FOUND: u8 = 3;
/// Capacity exhausted (registry slots, queue pool, per-node queue depth).
pub const MGMT_FULL: u8 = 4;
/// A conflicting operation is in flight (e.g. a pairing window is already open).
pub const MGMT_BUSY: u8 = 5;
/// Persisting to EEPROM failed; nothing was committed.
pub const MGMT_STORAGE: u8 = 6;
/// A window op resolved without an event (pairing window expired unjoined).
pub const MGMT_TIMEOUT: u8 = 7;

// --- TX outcome codes (RadioStat::Tx.outcome) ----------------------------------

/// Confirmed delivery: the node ACKed.
pub const TX_DELIVERED: u8 = 0;
/// All retransmissions exhausted without an ACK.
pub const TX_NOT_DELIVERED: u8 = 1;
/// Radio busy (CSMA / mode); will be retried on the node's next uplink.
pub const TX_BUSY: u8 = 2;
/// Blocked by the duty-cycle governor; retried later.
pub const TX_DUTY_LIMITED: u8 = 3;
/// Radio / crypto error.
pub const TX_ERROR: u8 = 4;
/// Queue item expired (TTL) with no acknowledged delivery: never transmitted, or transmitted
/// with no ACK (the node may have run it).
pub const TX_EXPIRED: u8 = 5;

// --- node entry flags -----------------------------------------------------------

/// The node is battery powered and sleeps between uplinks (downlinks are queued).
pub const NODE_FLAG_SLEEPING: u8 = 1 << 0;
/// The node has no operator-assigned name yet; the host may auto-name it from the
/// first `NodeInfo` uplink (see the `radio` module) via [`MgmtOp::NodeUpdate`].
pub const NODE_FLAG_UNNAMED: u8 = 1 << 1;

/// `NodeEntry.last_seen` when the node has not been heard since gateway boot.
pub const LAST_SEEN_NEVER: u32 = u32::MAX;
/// `NodeEntry.rssi` when no uplink RSSI has been captured yet.
pub const RSSI_NONE: i8 = i8::MAX;

/// `Provision.band` / `DeviceInfo.band` values.
pub const BAND_EU868: u8 = 0;
pub const BAND_US915: u8 = 1;
/// Highest radio channel index (`DeviceInfo.channel`, `Provision.channel`): duty-cycle mode
/// uses channels `0..=MAX_CHANNEL`, a node and its gateway on the same one. A higher index would
/// tune the synthesizer off the band's plan (channel 104 is ~889 MHz, outside EU 863-870 MHz).
pub const MAX_CHANNEL: u8 = 2;

/// Longest node name accepted by `NodeAdd` / `NodeUpdate` (bytes, UTF-8).
pub const MAX_NODE_NAME: usize = 16;

// --- ops -------------------------------------------------------------------------

/// One management operation. Variant order is the wire format (postcard encodes by
/// variant index). Never reorder; appending is a wire change.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub enum MgmtOp<'a> {
    /// Identify the device: role, network parameters, firmware. Both roles.
    Describe,
    /// Stream the registry as [`NodeEntry`] records. Gateway.
    NodeList,
    /// Install a node: persist `(addr, key, name, flags)` and start accepting its traffic.
    /// Either a key the host just minted (cable pairing: it provisioned the node on its own
    /// serial port; both floors `0`) or a key moved from another gateway, with the two counter
    /// floors its [`NodeKey`] export carried: the CCM nonce is `src ‖ counter ‖ …` and the
    /// counter belongs to the device, so a key installed on a device whose counter restarted
    /// would repeat that key's nonces. Gateway.
    NodeAdd {
        addr: u32,
        key: [u8; 16],
        name: &'a str,
        flags: u8,
        /// Raise this gateway's own TX counter to at least this (durably) before the key is
        /// stored or used: the exporting gateway's [`NodeKey::tx_floor`]. `u32::MAX` (an unknown
        /// history) is refused with [`MGMT_BAD_ARG`]: re-key that node instead.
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
        flags: Option<u8>,
        /// The node's table ([`NodeEntry::table`]), stored as given: the gateway never interprets it.
        table: Option<u32>,
    },
    /// Return the node's AES key as a [`NodeKey`] record (the only path that ever
    /// discloses a stored key). [`MGMT_BUSY`] while a renewal of it is unfinished: the node may
    /// have the old key or the new one. Gateway.
    NodeRevealKey { addr: u32 },
    /// Have the node's AES key replaced over the air (docs/firmware/radio.md, "Key renewal"). The
    /// answer says that it is on the gateway's list, not that it is done: a sleeping node is asked
    /// after its next uplink, and one that is away when it is back. The end is a
    /// [`RadioStat::KeyRenewed`](crate::msg::RadioStat::KeyRenewed); until then
    /// [`NodeEntry::renewing`] is set. The list is in RAM. Gateway.
    NodeRenewKey { addr: u32 },
    /// Open the OTA pairing window for `window` seconds (the link key is derived by the
    /// pairing's X25519 key agreement). Replies (delayed) [`Paired`] or [`MGMT_TIMEOUT`].
    /// Gateway.
    PairingOpen { window: u16 },
    /// Close an open pairing window; its pending response resolves [`MGMT_TIMEOUT`].
    PairingCancel,
    /// Enqueue an opaque downlink (a `radio::NodeCmd` envelope built by the host)
    /// for delivery on the node's next uplink. Replies [`QueueId`]. Gateway.
    QueuePush {
        node_addr: u32,
        ttl: u16,
        data: &'a [u8],
    },
    /// Stream pending downlinks as [`QueueEntry`] records; `node_addr = 0` = all. Gateway.
    QueueList { node_addr: u32 },
    /// Drop one queued item (`Some(item)`) or a node's whole queue (`None`). Gateway.
    QueueDrop { node_addr: u32, item: Option<u16> },
    /// Set the ambient channel-RSSI sampling cadence (`0` = off). RAM-only override
    /// of the persisted `stats-period` setting. Gateway.
    StatsConfig { channel_period_ms: u32 },
    /// Over-the-cable provisioning: persist the network credentials on a node.
    /// Node (served only while on USB, which is exactly the cable-pairing case).
    Provision(Provision),
    /// Ask a node to run its OTA join for `window` seconds. Replies (delayed)
    /// [`Joined`] or [`MGMT_TIMEOUT`]. Node.
    JoinOpen { window: u16 },
}

/// Network credentials installed on a node by [`MgmtOp::Provision`].
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct Provision {
    /// `Some` overrides the node's UID-derived radio address; `None` keeps it.
    pub addr: Option<u32>,
    pub gw_addr: u32,
    pub key: [u8; 16],
    /// [`BAND_EU868`] / [`BAND_US915`].
    pub band: u8,
    pub channel: u8,
}

/// What kind of device answered [`MgmtOp::Describe`]. Variant order pinned by test.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub enum DeviceRole {
    Gateway,
    Node,
    Other,
}

/// Reply record for [`MgmtOp::Describe`].
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct DeviceInfo<'a> {
    pub role: DeviceRole,
    /// The device's own radio address (a gateway's coordinator address; a node's own address).
    pub addr: u32,
    pub band: u8,
    pub channel: u8,
    /// Registry slots (gateway); 0 on a node.
    pub node_capacity: u8,
    pub node_count: u8,
    /// Node: has a persisted gateway + key; gateway: always `true`.
    pub provisioned: bool,
    /// Node: the gateway it is paired to (`0` = none); gateway: equals `addr`.
    pub gw_addr: u32,
    pub firmware_name: &'a str,
    /// The firmware version string (the same as `Hello.firmware_version`, e.g. `"v0.1.0"`),
    /// so a host that missed the boot `Hello` can still report it.
    pub firmware_version: &'a str,
}

/// Reply record for [`MgmtOp::NodeList`]: one registered node.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct NodeEntry<'a> {
    pub addr: u32,
    /// ≤ [`MAX_NODE_NAME`] bytes; empty while [`NODE_FLAG_UNNAMED`].
    pub name: &'a str,
    /// [`NODE_FLAG_SLEEPING`] | [`NODE_FLAG_UNNAMED`].
    pub flags: u8,
    /// The fingerprint of the node's property table ([`table`](crate::table)), which the host stored
    /// with [`MgmtOp::NodeUpdate`] when the node's `NodeInfo` named it, so a host that restarts knows
    /// it at once; [`NO_TABLE`](crate::table::NO_TABLE) until then (and after a pairing or a
    /// `NodeAdd`). Persisted in the registry, opaque to the gateway.
    pub table: u32,
    /// Seconds since the last uplink; [`LAST_SEEN_NEVER`] = not since gateway boot.
    /// RAM-only on the device (per-uplink EEPROM writes would burn the part).
    pub last_seen: u32,
    /// Last uplink RSSI; [`RSSI_NONE`] = none captured yet.
    pub rssi: i8,
    /// Uplinks since gateway boot.
    pub uplinks: u32,
    /// Downlink items currently queued for this node.
    pub queued: u8,
    /// The node's key is to be renewed ([`MgmtOp::NodeRenewKey`]) or its new one is not proved yet.
    pub renewing: bool,
}

/// Reply record for [`MgmtOp::NodeRevealKey`]: the key plus the counter history that must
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
/// `item` echoed in `RadioStat::Tx` reports. Monotonic from 1 per gateway boot.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub struct QueueId {
    pub item: u16,
}

/// Reply record for [`MgmtOp::QueueList`]: one pending downlink.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct QueueEntry<'a> {
    pub node_addr: u32,
    pub item: u16,
    pub age: u16,
    pub ttl: u16,
    pub data: &'a [u8],
}

/// Reply record for [`MgmtOp::Provision`]: the node's effective radio address.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub struct ProvisionAck {
    pub addr: u32,
}

/// Delayed reply record for [`MgmtOp::JoinOpen`]: the node joined a gateway and the gateway
/// acknowledged a confirmed uplink under the new key, the node's commit point (until then the
/// pairing is provisional, and it is discarded when the gateway never acknowledges it).
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub struct Joined {
    pub gw_addr: u32,
}
