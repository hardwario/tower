//! Message payloads (the postcard schema). Borrowed (`&str`) so they serialize
//! no-alloc on the target and decode zero-copy on the host. Both ends share these
//! exact definitions; postcard is not self-describing, so the order of fields and variants is the
//! wire format (postcard encodes enums by variant **index**), here and in [`mgmt`](crate::mgmt),
//! [`radio`](crate::radio) and [`props`](crate::props). Any change moves the schema tag
//! ([`schema_tag`](crate::schema_tag)).

use core::fmt;

use heapless::Vec;
use postcard_schema::Schema;
use serde::{Deserialize, Serialize};

use crate::mgmt::{MgmtResult, TxOutcome};

/// Log severity. Order matches the `log` crate (Error highest).
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub enum Level {
    Error,
    Warn,
    Info,
    Debug,
    Trace,
}

/// Target → host: one-time announcement on boot / VBUS-present edge. The schema tag in every
/// frame header is the real lockstep guard; these fields carry the firmware identity for
/// display (and for the mismatch message when a later frame carries another tag).
/// `firmware_name` is the baked-in app/example name; `firmware_version` its version string
/// (e.g. `"v1.2.0"`). `session_id` is a per-boot id (a persisted boot counter) so the host can
/// tell a device **reboot** from a continuous link.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct Hello<'a> {
    pub firmware_name: &'a str,
    pub firmware_version: &'a str,
    pub session_id: u32,
}

/// Target → host: a structured log record. The host prepends local time + colorizes.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct Log<'a> {
    pub level: Level,
    pub uptime_us: u64,
    pub module: &'a str,
    pub message: &'a str,
}

/// Target → host: raw text from `print!`/`println!`, rendered verbatim.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct Print<'a> {
    pub text: &'a str,
}

/// Target → host: a self-describing event (key=value pairs) so the host renders any
/// app's event without a shared per-app schema.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct Event<'a> {
    #[serde(borrow)]
    pub name: &'a str,
    #[serde(borrow)]
    pub fields: Vec<(&'a str, &'a str), 8>,
}

/// How a shell command ended. What went wrong in particular is in the command's text.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub enum ShellResult {
    Ok,
    /// No such command, setting or object.
    NotFound,
    /// An argument is missing, unknown or out of range.
    BadArgument,
    /// Persisting to EEPROM failed.
    Storage,
    /// Refused because the line arrived over the radio and the command is **console-only**:
    /// destructive or link-breaking operations (a factory wipe, re-addressing a node) need physical
    /// access to the cable, never just a queued MQTT command.
    Denied,
    /// The device is doing something that excludes this one; try again.
    Busy,
    /// The command did not do what it was asked to (a module that does not answer, ...).
    Failed,
}

impl fmt::Display for ShellResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ShellResult::Ok => "ok",
            ShellResult::NotFound => "not found",
            ShellResult::BadArgument => "bad argument",
            ShellResult::Storage => "storage error",
            ShellResult::Denied => "only on the cable",
            ShellResult::Busy => "busy",
            ShellResult::Failed => "failed",
        })
    }
}

/// One chunk of a shell response: target → host on the console, and node → host over the radio
/// ([`NodeMsg::Shell`](crate::radio::NodeMsg::Shell)). `chunk` counts from 0, so a receiver sees
/// that one was lost on the way.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct ShellResponse<'a> {
    pub cmd_id: u16,
    pub chunk: u16,
    /// Set on the last chunk.
    pub end: Option<ShellResult>,
    /// Over the radio at most [`RADIO_SHELL_CHUNK`](crate::radio::RADIO_SHELL_CHUNK) bytes.
    pub text: &'a str,
}

/// What a completion candidate is; drives host coloring + the auto-insert separator.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub enum CandidateKind {
    Menu,
    Command,
    Arg,
    Value,
}

/// One completion candidate (text from the static command tree).
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct Candidate<'a> {
    pub text: &'a str,
    pub kind: CandidateKind,
}

/// Target → host: completion result for a `ShellComplete`. `token_start` is the byte
/// offset in the request line the host should replace; `more`: there are candidates that did not
/// fit, more than [`MAX_CANDIDATES`] or more than one frame holds ([`CompletionBudget`]).
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct ShellCompletions<'a> {
    pub req_id: u16,
    pub token_start: u16,
    pub common_prefix: &'a str,
    #[serde(borrow)]
    pub candidates: Vec<Candidate<'a>, MAX_CANDIDATES>,
    pub more: bool,
}

/// The most candidates in one [`ShellCompletions`].
pub const MAX_CANDIDATES: usize = 16;

/// Byte budget for one [`ShellCompletions`], so it always fits **one** wire frame.
///
/// The reply is a single frame (the host matches it by `req_id`); 16 candidates averaging
/// more than ~12 bytes overflow the 247-byte payload, the encode fails, the reply is
/// dropped and the host's TAB just times out. The completer therefore admits candidates
/// only while this budget holds, and flags `more` when it stops early.
///
/// Accounting mirrors postcard exactly, with worst cases for the values only known after
/// the candidate list is final: `req_id` + `token_start` (u16 varints, ≤ 3 bytes each),
/// the candidates' `Vec` length (1 byte, ≤ 16 items), `more` (1 byte), each candidate as
/// `str` (varint length + bytes) + `kind` (a 1-byte unit-variant index), and the
/// `common_prefix` reserved at the **first** candidate's full length (the prefix can't be
/// longer than any candidate).
#[derive(Debug, Clone, Copy)]
pub struct CompletionBudget {
    used: usize,
    room: usize,
    any: bool,
}

impl Default for CompletionBudget {
    fn default() -> Self {
        Self::new()
    }
}

impl CompletionBudget {
    /// Fixed overhead of an empty reply: `req_id` (≤3) + `token_start` (≤3) + the empty
    /// `common_prefix` (1) + the `Vec` length (1) + `more` (1).
    const BASE: usize = 3 + 3 + 1 + 1 + 1;

    /// The budget of one frame.
    pub const fn new() -> Self {
        Self::with_room(crate::MAX_PAYLOAD)
    }

    /// The budget of a payload of at most `room` bytes.
    pub const fn with_room(room: usize) -> Self {
        Self {
            used: Self::BASE,
            room,
            any: false,
        }
    }

    /// Account one candidate of `text_len` bytes; `false` (nothing accounted) if the reply
    /// would no longer fit; the caller stops adding and sets `more`.
    pub fn try_add(&mut self, text_len: usize) -> bool {
        let mut cost = varint_len(text_len) + text_len + 1;
        if !self.any {
            // The common prefix, worst case = this first candidate (its empty-prefix byte is
            // already in BASE, so add the difference).
            cost += varint_len(text_len) - 1 + text_len;
        }
        if self.used + cost > self.room {
            return false;
        }
        self.used += cost;
        self.any = true;
        true
    }

    /// Worst-case encoded payload size of the candidates admitted so far.
    #[must_use]
    pub fn used(&self) -> usize {
        self.used
    }
}

/// postcard's varint (LEB128) length of `n`: the length prefix of every `&str`/`Vec`.
const fn varint_len(mut n: usize) -> usize {
    let mut l = 1;
    while n >= 0x80 {
        n >>= 7;
        l += 1;
    }
    l
}

/// Target → host: overflow marker; `count` log/print frames were dropped.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct Dropped {
    pub count: u32,
}

/// Target → host: one decrypted, authenticated radio uplink, forwarded verbatim by
/// the gateway. The gateway does NOT interpret `data`: it is a radio-application
/// envelope (see the [`radio`](crate::radio) module) the **host** decodes; new node
/// app types therefore never require a gateway firmware change. `counter` is the
/// net-layer frame counter (dedup/diagnostics); `rssi`/`lqi` are the reception
/// metadata for the host's link table and graph.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct Uplink<'a> {
    pub node_addr: u32,
    pub counter: u32,
    pub rssi: i8,
    pub lqi: u8,
    /// ≤ 74 bytes (the radio MTU, [`radio::MAX_RADIO_PAYLOAD`](crate::radio::MAX_RADIO_PAYLOAD)).
    pub data: &'a [u8],
}

/// Target → host: one frame of a management reply (see the [`mgmt`](crate::mgmt) module for the ops
/// and their records). `chunk` counts from 0, so the host sees that one was lost on the way.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct MgmtResponse<'a> {
    pub req_id: u16,
    pub chunk: u16,
    /// Set on the last frame of the answer.
    pub end: Option<MgmtResult>,
    /// One postcard record of the op's, or empty.
    pub data: &'a [u8],
}

/// Target → host: something the gateway has to tell that is neither a node's message nor an answer.
#[derive(Serialize, Deserialize, Schema, Clone, Copy, PartialEq, Eq, Debug)]
pub enum GatewayEvent {
    /// Ambient RSSI of the current receive channel, sampled as often as
    /// [`MgmtOp::RssiConfig`](crate::mgmt::MgmtOp::RssiConfig) or the gateway's `rssi-period` setting
    /// says. It feeds the host's channel graph.
    ChannelRssi { channel: u8, rssi: i8 },
    /// What became of one transmission of the queued downlink `item` (or of the item itself, when it
    /// expired). `ack_rssi` is the receiver-side RSSI the node reported inside its ACK (`None` = no
    /// ACK).
    Downlink {
        node_addr: u32,
        item: u16,
        outcome: TxOutcome,
        ack_rssi: Option<i8>,
    },
    /// The node proved that it holds the new key of a renewal
    /// ([`MgmtOp::NodeKeyRenew`](crate::mgmt::MgmtOp::NodeKeyRenew)): the old one is gone from
    /// both ends.
    KeyRenewed { node_addr: u32 },
    /// In the open pairing window a node asked to join that the gateway has already: it gets no
    /// answer (it has to be removed first). Once per node and window.
    JoinRefused { node_addr: u32 },
}

/// Host → target: a shell command line. `cmd_id` correlates the response.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct ShellCommand<'a> {
    pub cmd_id: u16,
    pub line: &'a str,
}

/// Host → target: one management operation (see the [`mgmt`](crate::mgmt) module
/// for the op set and reply contract). Requests always fit a single frame; `req_id`
/// correlates the (possibly long, possibly delayed) [`MgmtResponse`].
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct MgmtRequest<'a> {
    pub req_id: u16,
    #[serde(borrow)]
    pub op: crate::mgmt::MgmtOp<'a>,
}

/// Host → target: a completion request. `req_id` correlates `ShellCompletions`.
#[derive(Serialize, Deserialize, Schema, Clone, PartialEq, Eq, Debug)]
pub struct ShellComplete<'a> {
    pub req_id: u16,
    pub line: &'a str,
    pub cursor: u16,
}
