//! What goes into the engine and what comes out of it.

use tower_host::session::Mismatch;
use tower_protocol::mgmt::MgmtResult;
use tower_protocol::msg::GatewayEvent;
use tower_protocol::table::Table;

use crate::api::{self, Error};
use crate::payload::{self, Class, Health, Queued};
use crate::topics;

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
    Uplink(Uplink),
    Mgmt {
        req_id: u16,
        chunk: u16,
        /// Set on the last frame of the answer.
        end: Option<MgmtResult>,
        /// One record, or nothing.
        data: Vec<u8>,
    },
    Gateway(GatewayEvent),
    Dropped(u32),
    /// Frames carrying another schema tag: the dongle now runs a firmware built from another
    /// checkout (a mid-session reflash). None of them is decoded; the serial thread forwards the
    /// first one and those naming the firmware (`serial::schema_gate`).
    Foreign(Mismatch),
}

/// What the gateway heard from a node (`tower_protocol::msg::Uplink`, owned).
#[derive(Debug, Clone)]
pub struct Uplink {
    pub node_addr: u32,
    pub counter: u32,
    pub rssi: i8,
    pub lqi: u8,
    pub data: Vec<u8>,
}

/// The wall clock of the bridge's computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    /// Unix time, seconds.
    pub unix: u64,
    pub utc_offset_min: i16,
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
    /// The bridge ends here, the last input it takes: say so to the subscribers, as the last will does
    /// when it crashes. (A connection closed in order has none.)
    Stop(Leave),
}

/// What an ending bridge leaves on the broker, beside its status `offline`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Leave {
    /// All that it keeps there: nobody follows it.
    Everything,
    /// The nodes in Home Assistant alone, for a bridge that follows it on the same dongle: taken away and
    /// brought back, they would lose what was made of them there.
    Devices,
    /// Another gateway follows it.
    Nothing,
}

/// What a front end in this process can ask for.
#[derive(Debug)]
pub enum FrontendCmd {
    /// Answered with [`Event::Rpc`] of the same `id`.
    Rpc {
        id: String,
        request: api::Request,
    },
    Shell {
        node: u32,
        req: payload::ShellReq,
    },
    /// Set the property `prop` of `node` to `value`, a payload as `nodes/{addr}/set/{prop}` takes
    /// it; what becomes of it is an [`Event::Set`], and the node's next report confirms it.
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
    /// What became of a property to set (its `Display` is the log line).
    Set(SetNews),
    /// A remote-shell response chunk (or terminal error) for a node's dialog.
    Shell { node: u32, rsp: payload::ShellRsp },
    /// One radio-graph sample.
    Radio(RadioSample),
    /// Pairing window state changed.
    Pairing(payload::Pairing),
    /// The response to a frontend-initiated RPC (`Input::Frontend` origin only).
    Rpc(api::Response),
    /// One MQTT message crossed the broker link (mirrored by the runner; the
    /// engine itself never emits this). TUI feed food; the service ignores it.
    Mqtt(MqttMsg),
}

/// What became of a property to set, whoever asked for it.
#[derive(Debug, Clone, PartialEq)]
pub struct SetNews {
    pub node: u32,
    pub prop: String,
    /// The value, as it was asked for.
    pub value: serde_json::Value,
    pub fate: SetFate,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SetFate {
    /// In the gateway's queue: the node takes it after its next uplink, or at once.
    Queued,
    /// It waits in the bridge, and for what. (Said once.)
    Waiting(Error),
    /// A newer value of the property took its place.
    Replaced,
    /// It will not reach the node (published as `nodes/{addr}/rejected/{prop}` too).
    Rejected(Error),
}

impl std::fmt::Display for SetNews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let value = payload::value_text(&self.value);
        write!(
            f,
            "{}: set {} = {value}: ",
            topics::node_hex(self.node),
            self.prop
        )?;
        match &self.fate {
            SetFate::Queued => f.write_str("queued for the node"),
            SetFate::Waiting(why) => write!(f, "waits ({why})"),
            SetFate::Replaced => f.write_str("a newer value takes its place"),
            SetFate::Rejected(why) => write!(f, "not done: {why}"),
        }
    }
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

/// The frontend's view of one node (mirror row + its queue).
#[derive(Debug, Clone, PartialEq)]
pub struct NodeView {
    pub addr: u32,
    /// Empty: no name yet.
    pub name: String,
    /// What it is, in a word (`payload::Node::kind`).
    pub kind: String,
    /// The property table its values are read by; `None` until it is known.
    pub table: Option<&'static Table>,
    pub class: Class,
    /// Unix time of its last uplink.
    pub last_seen: Option<u64>,
    pub health: Health,
    pub rssi: Option<i8>,
    pub uplinks: u32,
    /// The entries of `queue` the node has not got yet.
    pub queued: u32,
    /// Its key is being replaced: asked for (`node_key_renew`) and not finished.
    pub renewing: bool,
    pub queue: Vec<Queued>,
}

/// One radio-graph sample (TUI chart food).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RadioSample {
    Ambient { channel: u8, rssi: i8 },
    Rx { node: u32, rssi: i8 },
    Tx { node: u32, delivered: bool },
}
