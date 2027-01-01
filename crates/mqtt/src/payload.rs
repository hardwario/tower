//! JSON payloads for every topic in `topics.rs`: the other half of the gateway's
//! public MQTT API (its requests and answers are in [`api`](crate::api)). Golden-string tests pin the
//! serialized shapes (the MQTT analog of tower-protocol's golden vectors): renaming or reordering a
//! field here breaks external subscribers, so it must be a conscious change. `Status.schema` versions
//! the whole tree: clients refuse a mismatch, like the serial side refuses a frame
//! carrying another schema tag.
//!
//! One name per thing, in every payload: a node (and the gateway) is its `addr`, a signal strength is
//! `rssi`, a place in the gateway's queue is a `ref`, and what nobody knows is `null`, never a zero or
//! an empty text.

use serde::{Deserialize, Serialize};
use tower_protocol::mgmt::TxOutcome;
use tower_protocol::props;
use tower_protocol::table::{self, Description, PropDescription, TypeDescription};

use crate::api::Error;

/// Version of this topic/payload tree, carried in the retained `gateway/status`; clients
/// refuse a mismatch. Bump it with any change an external subscriber would notice (a topic or
/// key renamed, removed or retyped). Units live in the field docs, not in the key names.
pub const SCHEMA: u32 = 9;

/// How the gateway is ([`Status::state`]).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum GatewayState {
    /// The bridge runs and has its dongle.
    Online,
    /// The bridge runs without its dongle: nothing new comes, and every request fails.
    Degraded,
    /// The bridge is gone (the last will).
    #[default]
    Offline,
}

impl GatewayState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Online => "online",
            Self::Degraded => "degraded",
            Self::Offline => "offline",
        }
    }
}

/// `gateway/status` (retained). The LWT publishes only `{state:"offline", schema}`
/// (the broker can't know the rest once we're gone), so every other field is
/// `#[serde(default)]`: without that, `tower gateway status` could not even *parse* the one
/// payload that means "gateway died", which is the state the command exists to report.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct Status {
    pub state: GatewayState,
    pub schema: u32,
    /// The dongle's radio address.
    pub addr: String,
    pub firmware: String,
    pub firmware_version: String,
    /// The dongle's console session; `null` until the bridge has seen it start.
    pub session_id: Option<u32>,
    /// The bridge's schema tags, `console 0xXXXX radio 0xXXXX` (the console tag is the
    /// dongle's too: startup refuses any other).
    pub wire: String,
    pub serial_port: String,
}

/// This build's schema tags as `Status.wire` shows them (and `system status` on a
/// device): `console 0xXXXX radio 0xXXXX`.
pub fn wire_tags() -> String {
    format!(
        "console {:#06x} radio {:#06x}",
        tower_protocol::CONSOLE_TAG,
        tower_protocol::radio::RADIO_TAG
    )
}

impl Status {
    /// The last-will payload: everything a broker can say once we're gone.
    pub fn offline() -> serde_json::Value {
        serde_json::json!({ "state": GatewayState::Offline, "schema": SCHEMA })
    }
}

/// `gateway/stats` (retained, refreshed on a slow tick).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Stats {
    /// Seconds.
    pub uptime: u64,
    pub nodes: u32,
    pub uplinks: u64,
    /// The `queued` of all nodes together.
    pub queued: u32,
    /// Last ambient channel-RSSI sample, if any.
    pub rssi: Option<i8>,
    pub channel: Option<u8>,
}

/// Whether the pairing window is open ([`Pairing::state`]).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PairingState {
    Idle,
    Open,
}

/// `gateway/pairing` (retained).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Pairing {
    pub state: PairingState,
    /// Seconds until the open window closes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remaining: Option<u64>,
    /// The node that joined (set on the final `idle` transition after a join, and on a late
    /// join the gateway reported after the host had given up on the window).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub joined: Option<String>,
    /// The node that asked to join in this window, last of several, and is registered already: it
    /// gets no answer until it is removed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

impl Pairing {
    pub fn is_open(&self) -> bool {
        self.state == PairingState::Open
    }

    /// The address in [`refused`](Self::refused).
    pub fn refused_node(&self) -> Option<u32> {
        crate::topics::parse_node_hex(self.refused.as_deref()?)
    }
}

/// How a node uses the radio: `tower_protocol::props::Class` in the API's words.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Class {
    /// It sleeps between uplinks: a command waits for the next one.
    Sleeping,
    /// It keeps its receiver on: a command is sent at once.
    Listening,
}

impl From<props::Class> for Class {
    fn from(class: props::Class) -> Self {
        match class {
            props::Class::Sleeping => Self::Sleeping,
            props::Class::Listening => Self::Listening,
        }
    }
}

impl From<Class> for props::Class {
    fn from(class: Class) -> Self {
        match class {
            Class::Sleeping => Self::Sleeping,
            Class::Listening => Self::Listening,
        }
    }
}

impl Class {
    pub fn name(self) -> &'static str {
        props::Class::from(self).name()
    }
}

/// How a node keeps up with its `heartbeat` ([`Node::health`]). The bridge says it, so that everybody who
/// shows it says the same.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Health {
    /// Heard within the last two heartbeats.
    Good,
    /// Silent for more than two.
    Late,
    /// Silent for more than four: out of range, or out of power.
    Lost,
    /// Not heard yet, since the gateway started.
    Unknown,
}

impl Health {
    /// Of a node last heard `silent` seconds ago, whose full report comes every `heartbeat` seconds.
    pub fn of(silent: Option<u64>, heartbeat: u32) -> Self {
        let heartbeat = u64::from(heartbeat);
        match silent {
            None => Self::Unknown,
            Some(s) if s <= 2 * heartbeat => Self::Good,
            Some(s) if s <= 4 * heartbeat => Self::Late,
            Some(_) => Self::Lost,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Good => "good",
            Self::Late => "late",
            Self::Lost => "lost",
            Self::Unknown => "unknown",
        }
    }
}

/// An empty text in this program is `null` in the message: nobody gave the name, or knows the kind.
mod or_null {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(text: &str, s: S) -> Result<S::Ok, S::Error> {
        (!text.is_empty()).then_some(text).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
        Ok(Option::<String>::deserialize(d)?.unwrap_or_default())
    }
}

/// `nodes/{addr}` (retained; an empty MQTT payload, not JSON, clears a removed node).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Node {
    pub addr: String,
    /// Empty here, `null` in the message: no name given yet.
    #[serde(with = "or_null")]
    pub name: String,
    /// What the node is: the `kind` in its property table (e.g. `button`). Until that table is here, the
    /// one in the node's firmware name; empty (`null`) until its first `NodeInfo` heartbeat.
    #[serde(with = "or_null")]
    pub kind: String,
    /// Which property table the node has: the topic `tables/{table}` has it ([`Table`]). `null` until
    /// the node's first `NodeInfo`.
    pub table: Option<String>,
    pub class: Class,
    /// Unix time of the last uplink; `null` = none since the gateway started.
    pub last_seen: Option<u64>,
    pub health: Health,
    pub rssi: Option<i8>,
    pub uplinks: u32,
    /// Commands the node has not got yet: on the gateway, and sets waiting in the bridge. What they
    /// are is on `nodes/{addr}/queue`.
    pub queued: u32,
    /// Its key is being replaced: asked for (`node_key_renew`) and not finished.
    pub renewing: bool,
}

impl Node {
    /// The fingerprint in [`table`](Self::table).
    pub fn fingerprint(&self) -> Option<u32> {
        crate::topics::parse_node_hex(self.table.as_deref()?)
    }

    /// The node's table, if this process knows it: a standard app's, or one [learned](Table::learn).
    pub fn known_table(&self) -> Option<&'static table::Table> {
        crate::tables::get(self.fingerprint()?)
    }
}

/// `tables/{fingerprint}` (retained): a property table, what the nodes whose `nodes/{addr}` names it
/// report and take. It never changes (another table has another fingerprint), and the topic is cleared
/// when no node names it any more.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Table {
    /// The `kind` of its nodes.
    pub kind: String,
    pub class: Class,
    /// Its nodes ask the bridge for the time.
    pub time: bool,
    pub props: Vec<TableProp>,
}

/// What may be done with a property ([`TableProp::access`]): `props::Access` in the API's words.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Access {
    State,
    Control,
    Event,
    Setting,
    LocalSetting,
}

impl From<props::Access> for Access {
    fn from(access: props::Access) -> Self {
        match access {
            props::Access::State => Self::State,
            props::Access::Control => Self::Control,
            props::Access::Event => Self::Event,
            props::Access::Setting { .. } => Self::Setting,
            props::Access::LocalSetting { .. } => Self::LocalSetting,
        }
    }
}

impl Access {
    /// The access with a setting's `default`; `None` if there is one where none belongs, or none where
    /// one does.
    fn with(self, default: Option<i32>) -> Option<props::Access> {
        Some(match (self, default) {
            (Self::State, None) => props::Access::State,
            (Self::Control, None) => props::Access::Control,
            (Self::Event, None) => props::Access::Event,
            (Self::Setting, Some(default)) => props::Access::Setting { default },
            (Self::LocalSetting, Some(default)) => props::Access::LocalSetting { default },
            _ => return None,
        })
    }
}

/// What a property's value is ([`TableProp::type`]).
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Type {
    Bool,
    Number,
    Enum,
    Color,
}

/// One property of a [`Table`].
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TableProp {
    /// Its number on the radio.
    pub id: u8,
    /// `{prop}` in the topics.
    pub name: String,
    pub access: Access,
    pub r#type: Type,
    /// A number's: its unit (absent: none), its range and how many decimals it has.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub unit: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min: Option<serde_json::Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max: Option<serde_json::Number>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub decimals: Option<u8>,
    /// An enumeration's names.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
    /// A setting's value until somebody sets it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
}

/// A number's wire value as JSON.
fn json_number(value: i32, decimals: u8) -> serde_json::Number {
    let text = props::Fixed(value, decimals).to_string();
    text.parse().unwrap_or_else(|_| value.into())
}

impl From<&table::Table> for Table {
    fn from(t: &table::Table) -> Self {
        let props = t.props.iter().map(|p| {
            let mut out = TableProp {
                id: p.id,
                name: p.name.into(),
                access: p.access.into(),
                r#type: Type::Bool,
                unit: None,
                min: None,
                max: None,
                decimals: None,
                names: None,
                default: p.access.default().map(|v| prop_value(&p.ty, v)),
            };
            match p.ty {
                props::Type::Bool => {}
                props::Type::Number {
                    min,
                    max,
                    decimals,
                    unit,
                } => {
                    out.r#type = Type::Number;
                    out.unit = (!unit.is_empty()).then(|| unit.into());
                    out.min = Some(json_number(min, decimals));
                    out.max = Some(json_number(max, decimals));
                    out.decimals = Some(decimals);
                }
                props::Type::Enum(names) => {
                    out.r#type = Type::Enum;
                    out.names = Some(names.iter().map(|n| (*n).into()).collect());
                }
                props::Type::Color => out.r#type = Type::Color,
            }
            out
        });
        Table {
            kind: t.name.into(),
            class: t.class.into(),
            time: t.time,
            props: props.collect(),
        }
    }
}

impl Table {
    /// Take the table a bridge published as `tables/{fingerprint}`, so that its nodes can be read
    /// ([`Node::known_table`]): a client of the MQTT API has no other source of it. It is made into the
    /// bytes the node has, which must have that fingerprint, and checked like them.
    pub fn learn(&self, fingerprint: u32) -> Result<&'static table::Table, String> {
        let props = self
            .props
            .iter()
            .map(|p| p.describe())
            .collect::<Option<Vec<_>>>()
            .ok_or("not a property table")?;
        let bytes = Description {
            name: self.kind.clone(),
            class: self.class.into(),
            time: self.time,
            props,
        }
        .encode()
        .map_err(|flaw| flaw.to_string())?;
        let is = table::fingerprint(&bytes);
        if is != fingerprint {
            return Err(format!(
                "not the table its topic says (but {})",
                crate::tables::hex(is)
            ));
        }
        crate::tables::learn(&bytes)
    }
}

impl TableProp {
    fn describe(&self) -> Option<PropDescription> {
        let wire = |n: &serde_json::Number, decimals: u8| {
            let v = (n.as_f64()? * 10f64.powi(decimals.into())).round();
            (v >= i32::MIN.into() && v <= i32::MAX.into()).then_some(v as i32)
        };
        let ty = match self.r#type {
            Type::Bool => TypeDescription::Bool,
            Type::Number => {
                let decimals = self.decimals.filter(|d| *d <= table::MAX_DECIMALS)?;
                TypeDescription::Number {
                    min: wire(self.min.as_ref()?, decimals)?,
                    max: wire(self.max.as_ref()?, decimals)?,
                    decimals,
                    unit: self.unit.clone().unwrap_or_default(),
                }
            }
            Type::Enum => TypeDescription::Enum(self.names.clone()?),
            Type::Color => TypeDescription::Color,
        };
        let default = match (&self.default, &ty) {
            (None, _) => None,
            (Some(serde_json::Value::Bool(on)), TypeDescription::Bool) => Some(i32::from(*on)),
            (Some(serde_json::Value::String(name)), TypeDescription::Enum(names)) => {
                Some(i32::try_from(names.iter().position(|n| n == name)?).ok()?)
            }
            (Some(serde_json::Value::String(color)), TypeDescription::Color) => {
                Some(props::Type::Color.parse(color)?)
            }
            (Some(serde_json::Value::Number(n)), TypeDescription::Number { decimals, .. }) => {
                Some(wire(n, *decimals)?)
            }
            _ => return None,
        };
        Some(PropDescription {
            id: self.id,
            name: self.name.clone(),
            ty,
            access: self.access.with(default)?,
        })
    }
}

/// `nodes/{addr}/key-renewed`: the node proved that it holds its new key (`node_key_renew`).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct KeyRenewed {
    pub ts: u64,
}

/// `nodes/{addr}/state/{prop}` and `nodes/{addr}/setting/{prop}` (retained): a property's current value,
/// as its type says (`true`, `21.5`, `"auto"`; see [`prop_value`]).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct State {
    pub value: serde_json::Value,
    pub ts: u64,
}

/// `nodes/{addr}/event/{prop}`: one event.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PropEvent {
    /// The event's detail, as its type says (`"click"`, a count).
    pub value: serde_json::Value,
    /// The node's running count of this event since its boot (a gap = events lost on the air).
    pub count: u32,
    /// Net-layer frame counter (dedup key for QoS-1 redelivery).
    pub counter: u32,
    pub ts: u64,
}

/// `nodes/{addr}/rejected/{prop}`: a set that will not reach the node, and why.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Rejected {
    /// The value as it was asked for (a text that is no JSON, as a string).
    pub value: serde_json::Value,
    pub error: Error,
    pub ts: u64,
}

/// A property's wire value as JSON: a boolean, a number (fixed-point values exact: `21.5`), an
/// enum's name (an out-of-range index stays a number), or a colour (`"#ff8000"`).
pub fn prop_value(ty: &props::Type, value: i32) -> serde_json::Value {
    match *ty {
        props::Type::Bool => serde_json::Value::Bool(value != 0),
        props::Type::Number { decimals, .. } => json_number(value, decimals).into(),
        props::Type::Enum(names) => usize::try_from(value)
            .ok()
            .and_then(|i| names.get(i))
            .map_or_else(|| value.into(), |n| serde_json::Value::String((*n).to_string())),
        props::Type::Color => ty.display(value).to_string().into(),
    }
}

/// A property's value as a person reads it: a text without its quotes, the rest as its JSON.
pub fn value_text(value: &serde_json::Value) -> String {
    match value {
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// What a `set` payload asks for, before any type is known: a JSON value, what is under `"value"` in an
/// object, or plain text.
pub fn set_value(data: &[u8]) -> Result<serde_json::Value, String> {
    let text = std::str::from_utf8(data)
        .map_err(|_| "the payload is not UTF-8".to_string())?
        .trim();
    match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Object(mut map)) => map
            .remove("value")
            .ok_or_else(|| "an object payload needs a \"value\"".to_string()),
        Ok(v) => Ok(v),
        Err(_) => Ok(serde_json::Value::String(text.to_string())),
    }
}

/// Parse a `nodes/{addr}/set/{prop}` payload into the property's wire value: a JSON value
/// (`21.5`, `true`, `"auto"`), an object `{"value": ...}`, or plain text (`on`, `21.5`, `auto`).
pub fn parse_set(ty: &props::Type, data: &[u8]) -> Result<i32, String> {
    let text = match set_value(data)? {
        serde_json::Value::Bool(b) => (if b { "on" } else { "off" }).to_string(),
        // Written out as `f64` does it: an integer that JSON spells `20.0` without the fraction, which its
        // type does not take, and a small number without an exponent.
        serde_json::Value::Number(n) => match n.as_f64().filter(|_| n.is_f64()) {
            Some(f) => f.to_string(),
            None => n.to_string(),
        },
        serde_json::Value::String(s) => s,
        _ => return Err("the value must be a number, a boolean or a string".into()),
    };
    ty.parse(&text)
        .ok_or_else(|| format!("{text:?} is not a valid value"))
}

/// `nodes/{addr}/uplink`: the raw decoded envelope (debug feed).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Uplink {
    pub counter: u32,
    pub rssi: i8,
    pub lqi: u8,
    pub len: usize,
    pub hex: String,
    pub ts: u64,
}

/// `nodes/{addr}/shell/req` (client → gateway): enqueue one remote-shell line.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ShellReq {
    /// Client-minted correlation id (uuid) echoed in every `ShellRsp` chunk.
    pub id: String,
    pub line: String,
    /// Seconds it may wait for the node; 0/absent = the gateway default (3600 s).
    #[serde(default)]
    pub ttl: u16,
}

/// `nodes/{addr}/shell/rsp` (gateway → clients): one piece of the output. The last one (`done`) says how
/// it ended, as an RPC response does: `ok`, or an `error`, of the command on the node or of its way there
/// ([`ErrorCode::is_the_nodes`](crate::api::ErrorCode::is_the_nodes)).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ShellRsp {
    pub id: String,
    pub chunk: u16,
    pub text: String,
    /// A chunk gap was detected: the text is incomplete.
    pub truncated: bool,
    pub done: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Error>,
}

impl ShellRsp {
    /// The end of a dialog that the bridge writes: the line did not run, or nobody can tell.
    pub fn failed(id: String, chunk: u16, truncated: bool, error: Error) -> Self {
        Self {
            id,
            chunk,
            text: String::new(),
            truncated,
            done: true,
            ok: Some(false),
            error: Some(error),
        }
    }

    /// The `error`, if the node itself said it: the command ran and failed.
    pub fn nodes_error(&self) -> Option<&Error> {
        self.error.as_ref().filter(|e| e.code.is_the_nodes())
    }

    /// The `error`, if the command did not run, or nobody can tell.
    pub fn lost(&self) -> Option<&Error> {
        self.error.as_ref().filter(|e| !e.code.is_the_nodes())
    }
}

/// An entry of `nodes/{addr}/queue` (retained): a command on its way to the node.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Queued {
    /// Its place in the gateway's queue, for `queue_drop`; `null` while it waits in the bridge.
    pub r#ref: Option<u16>,
    pub state: QueueState,
    #[serde(flatten)]
    pub what: Command,
}

/// How far a command has come.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QueueState {
    /// In the bridge, until the gateway's queue has room.
    Waiting,
    /// On the gateway, until the node takes it.
    Queued,
    /// The node has it; its reply is not here yet (a shell line's).
    Delivered,
}

/// What a command is.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Command {
    /// A property to set.
    Set {
        prop: String,
        value: serde_json::Value,
    },
    /// A remote shell line, and the `id` of its request.
    Shell {
        id: String,
        line: String,
    },
    /// The bridge's own: the time a node asked for, and a node that is asked to say what it is.
    Time,
    Describe,
}

/// `radio/rssi`: ambient channel sample.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RadioRssi {
    pub rssi: i8,
    pub channel: u8,
    pub ts: u64,
}

/// `radio/tx`: one gateway TX attempt (graph marker + queue outcome).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RadioTx {
    /// The node it was sent to.
    pub addr: String,
    /// Its place in the queue; `null`: it was not in there (the radio's own traffic).
    pub r#ref: Option<u16>,
    pub outcome: Outcome,
    pub ack_rssi: Option<i8>,
    pub ts: u64,
}

/// What became of a transmission: `TxOutcome` in the API's words.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Delivered,
    NotDelivered,
    Busy,
    DutyLimited,
    Error,
    Expired,
}

impl From<TxOutcome> for Outcome {
    fn from(outcome: TxOutcome) -> Self {
        match outcome {
            TxOutcome::Delivered => Self::Delivered,
            TxOutcome::NotDelivered => Self::NotDelivered,
            TxOutcome::Busy => Self::Busy,
            TxOutcome::DutyLimited => Self::DutyLimited,
            TxOutcome::Error => Self::Error,
            TxOutcome::Expired => Self::Expired,
        }
    }
}

/// `gateway/cmd`: a request as it crosses the broker ([`api::Request`](crate::api::Request) is what it
/// says).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RpcRequest {
    /// Client-minted uuid; the response arrives on `gateway/rsp/{id}`.
    pub id: String,
    pub op: String,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub params: serde_json::Value,
}

/// Longest accepted request correlation id (`RpcRequest.id` / `ShellReq.id`). A uuid is 36.
pub const MAX_REQUEST_ID: usize = 64;

/// Is `id` an acceptable client correlation id? Non-empty, ≤ [`MAX_REQUEST_ID`] bytes,
/// uuid-ish charset (`[A-Za-z0-9_.-]`). The id is echoed into a response *topic*
/// (`gateway/rsp/{id}`) and into every response payload, so it is validated before use: a
/// `/`, `+` or `#` would forge or invalidate the topic, and a multi-KB id would push the
/// response past the MQTT outgoing packet cap, which makes rumqttc drop the gateway's whole
/// broker link (last-will "offline") instead of failing the one reply.
pub fn valid_request_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_REQUEST_ID
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// JSON object keys whose values are secrets: the AES node `key` (`node_add` params,
/// `node_key_reveal` responses), plus the credential names an auth layer would carry.
const SECRET_FIELDS: &[&str] = &["key", "password", "secret", "token"];

/// What a redacted secret value is replaced with (a JSON string, so the payload stays JSON).
const REDACTED: &str = "\"<redacted>\"";

/// `payload` with the value of every [`SECRET_FIELDS`] object key replaced by
/// `"<redacted>"`, for the TUI's MQTT traffic mirror, which must never paint a node key on
/// screen (the TUI's only key display is the confirm-then-auto-hide reveal modal). Works on
/// the RAW bytes like the TUI's highlighter (no re-serialization: everything but the secret
/// values renders byte-identical, key order included) and is total: malformed or partial
/// JSON still gets every recognizable secret value blanked. Key names are compared
/// *decoded*, so an escaped spelling (`"k\u0065y"`) is caught too. Borrows when nothing was
/// redacted.
pub fn redact_secrets(payload: &[u8]) -> std::borrow::Cow<'_, [u8]> {
    use std::borrow::Cow;
    let Ok(raw) = std::str::from_utf8(payload) else {
        return Cow::Borrowed(payload); // not JSON text; the mirror shows only "(N B binary)"
    };
    let b = raw.as_bytes();
    // End of the JSON string token starting at `i` (which is a `"`), exclusive.
    let string_end = |mut i: usize| -> usize {
        i += 1;
        while i < b.len() {
            match b[i] {
                b'\\' => i += 2,
                b'"' => return i + 1,
                _ => i += 1,
            }
        }
        b.len()
    };
    // End of the JSON value starting at `i` (string / container / scalar), exclusive.
    let value_end = |i: usize| -> usize {
        match b.get(i) {
            Some(b'"') => string_end(i),
            Some(b'{' | b'[') => {
                let mut depth = 0usize;
                let mut j = i;
                while j < b.len() {
                    match b[j] {
                        b'"' => {
                            j = string_end(j);
                            continue;
                        }
                        b'{' | b'[' => depth += 1,
                        b'}' | b']' => {
                            depth -= 1;
                            if depth == 0 {
                                return j + 1;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                b.len()
            }
            _ => {
                let mut j = i;
                while j < b.len() && !matches!(b[j], b',' | b'}' | b']') {
                    j += 1;
                }
                // Keep trailing whitespace outside the replaced span.
                while j > i && b[j - 1].is_ascii_whitespace() {
                    j -= 1;
                }
                j
            }
        }
    };
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'"' {
            i += 1;
            continue;
        }
        let end = string_end(i);
        // An object key is a string followed (after whitespace) by ':'.
        let mut j = end;
        while j < b.len() && b[j].is_ascii_whitespace() {
            j += 1;
        }
        let is_secret_key = j < b.len()
            && b[j] == b':'
            && serde_json::from_str::<String>(&raw[i..end])
                .is_ok_and(|k| SECRET_FIELDS.contains(&k.as_str()));
        if !is_secret_key {
            i = end;
            continue;
        }
        let mut v = j + 1;
        while v < b.len() && b[v].is_ascii_whitespace() {
            v += 1;
        }
        let v_end = value_end(v);
        if v_end > v {
            spans.push((v, v_end));
        }
        i = v_end.max(end);
    }
    if spans.is_empty() {
        return Cow::Borrowed(payload);
    }
    let mut out = Vec::with_capacity(payload.len());
    let mut at = 0;
    for (s, e) in spans {
        out.extend_from_slice(&b[at..s]);
        out.extend_from_slice(REDACTED.as_bytes());
        at = e;
    }
    out.extend_from_slice(&b[at..]);
    Cow::Owned(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden JSON strings: the public API. Field names/order are load-bearing for
    /// external subscribers; change them consciously (and bump `SCHEMA`).
    #[test]
    fn golden_status() {
        let s = Status {
            state: GatewayState::Online,
            schema: SCHEMA,
            addr: "0x0000ab12".into(),
            firmware: "radio_gateway".into(),
            firmware_version: "1.2.0".into(),
            session_id: Some(7),
            wire: "console 0x1234 radio 0xabcd".into(),
            serial_port: "/dev/ttyACM0".into(),
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"state":"online","schema":9,"addr":"0x0000ab12","firmware":"radio_gateway","firmware_version":"1.2.0","session_id":7,"wire":"console 0x1234 radio 0xabcd","serial_port":"/dev/ttyACM0"}"#
        );
        // The last will is all a subscriber gets of a dead gateway, and it reads as one.
        let will = Status::offline().to_string();
        assert_eq!(will, r#"{"schema":9,"state":"offline"}"#);
        let read: Status = serde_json::from_str(&will).unwrap();
        assert_eq!((read.state, read.session_id), (GatewayState::Offline, None));
    }

    #[test]
    fn golden_prop_event() {
        let e = PropEvent {
            value: "click".into(),
            count: 42,
            counter: 1234,
            ts: 1_700_000_000,
        };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"value":"click","count":42,"counter":1234,"ts":1700000000}"#
        );
    }

    #[test]
    fn golden_node() {
        let n = Node {
            addr: "0x0000ab12".into(),
            name: "kitchen".into(),
            kind: "button".into(),
            table: Some("0x1234abcd".into()),
            class: Class::Sleeping,
            last_seen: Some(1_700_000_000),
            health: Health::Good,
            rssi: Some(-67),
            uplinks: 12,
            queued: 1,
            renewing: false,
        };
        assert_eq!(
            serde_json::to_string(&n).unwrap(),
            r#"{"addr":"0x0000ab12","name":"kitchen","kind":"button","table":"0x1234abcd","class":"sleeping","last_seen":1700000000,"health":"good","rssi":-67,"uplinks":12,"queued":1,"renewing":false}"#
        );
        // What nobody knows is `null`, and reads back as the empty text it is here.
        let new = Node {
            name: String::new(),
            kind: String::new(),
            table: None,
            last_seen: None,
            health: Health::Unknown,
            rssi: None,
            ..n
        };
        let text = serde_json::to_string(&new).unwrap();
        assert_eq!(
            text,
            r#"{"addr":"0x0000ab12","name":null,"kind":null,"table":null,"class":"sleeping","last_seen":null,"health":"unknown","rssi":null,"uplinks":12,"queued":1,"renewing":false}"#
        );
        assert_eq!(serde_json::from_str::<Node>(&text).unwrap(), new);
    }

    /// Two heartbeats of silence are late, four are lost.
    #[test]
    fn health_follows_the_heartbeat() {
        let of = |silent| Health::of(Some(silent), 900);
        assert_eq!((of(0), of(1800)), (Health::Good, Health::Good));
        assert_eq!((of(1801), of(3600)), (Health::Late, Health::Late));
        assert_eq!(of(3601), Health::Lost);
        assert_eq!(Health::of(None, 900), Health::Unknown);
    }

    #[test]
    fn golden_shell_rsp() {
        let r = ShellRsp {
            id: "abc".into(),
            chunk: 0,
            text: "ok".into(),
            truncated: false,
            done: true,
            ok: Some(true),
            error: None,
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"id":"abc","chunk":0,"text":"ok","truncated":false,"done":true,"ok":true}"#
        );
        let more = ShellRsp {
            done: false,
            ok: None,
            ..r
        };
        assert_eq!(
            serde_json::to_string(&more).unwrap(),
            r#"{"id":"abc","chunk":0,"text":"ok","truncated":false,"done":false}"#
        );
        let lost = ShellRsp::failed("abc".into(), 2, true, crate::api::ErrorCode::NoAnswer.into());
        assert_eq!(
            serde_json::to_string(&lost).unwrap(),
            r#"{"id":"abc","chunk":2,"text":"","truncated":true,"done":true,"ok":false,"error":{"code":"no_answer","message":"no answer in time"}}"#
        );
        assert!(lost.lost().is_some() && lost.nodes_error().is_none());
    }

    #[test]
    fn golden_stats() {
        // `Stats` has no `skip_serializing_if`: absent ambient samples serialize as `null`
        // (present as the value); pin both so a subscriber sees stable keys.
        let s = Stats {
            uptime: 3600,
            nodes: 2,
            uplinks: 42,
            queued: 1,
            rssi: None,
            channel: None,
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"uptime":3600,"nodes":2,"uplinks":42,"queued":1,"rssi":null,"channel":null}"#
        );
        let s = Stats {
            rssi: Some(-98),
            channel: Some(3),
            ..s
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"uptime":3600,"nodes":2,"uplinks":42,"queued":1,"rssi":-98,"channel":3}"#
        );
    }

    #[test]
    fn golden_pairing() {
        // `remaining`/`joined`/`refused` are `skip_serializing_if = Option::is_none`: the open
        // window carries the countdown, the idle state omits the keys entirely, a join names the node.
        let open = Pairing {
            state: PairingState::Open,
            remaining: Some(45),
            joined: None,
            refused: None,
        };
        assert_eq!(
            serde_json::to_string(&open).unwrap(),
            r#"{"state":"open","remaining":45}"#
        );
        let idle = Pairing {
            state: PairingState::Idle,
            remaining: None,
            joined: None,
            refused: None,
        };
        assert_eq!(serde_json::to_string(&idle).unwrap(), r#"{"state":"idle"}"#);
        let joined = Pairing {
            state: PairingState::Idle,
            remaining: None,
            joined: Some("0x0000ab12".into()),
            refused: None,
        };
        assert_eq!(
            serde_json::to_string(&joined).unwrap(),
            r#"{"state":"idle","joined":"0x0000ab12"}"#
        );
        let refused = Pairing {
            refused: Some("0x0000ab12".into()),
            ..open
        };
        assert_eq!(
            serde_json::to_string(&refused).unwrap(),
            r#"{"state":"open","remaining":45,"refused":"0x0000ab12"}"#
        );
    }

    #[test]
    fn golden_state() {
        let t = State {
            value: prop_value(&props::COMMON[0].ty, 2150),
            ts: 1_700_000_000,
        };
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"value":21.5,"ts":1700000000}"#
        );
    }

    /// Property values in JSON, every type.
    #[test]
    fn prop_values_follow_their_type() {
        use tower_protocol::props::Type;
        let n = |v| {
            prop_value(
                &Type::Number {
                    min: -1000,
                    max: 1000,
                    decimals: 1,
                    unit: "",
                },
                v,
            )
            .to_string()
        };
        assert_eq!(n(215), "21.5");
        assert_eq!(n(-5), "-0.5");
        let i = prop_value(
            &Type::Number {
                min: 0,
                max: 100,
                decimals: 0,
                unit: "%",
            },
            42,
        );
        assert_eq!(i.to_string(), "42");
        assert_eq!(prop_value(&Type::Bool, 1), serde_json::Value::Bool(true));
        let e = Type::Enum(&["auto", "manual"]);
        assert_eq!(prop_value(&e, 1), serde_json::Value::String("manual".into()));
        assert_eq!(prop_value(&e, 7).to_string(), "7");
    }

    /// `set` payloads: JSON values, an object with `value`, plain text; refusals.
    #[test]
    fn set_payloads_parse() {
        use tower_protocol::props::Type;
        let t = Type::Number {
            min: 50,
            max: 300,
            decimals: 1,
            unit: "",
        };
        assert_eq!(parse_set(&t, b"21.5"), Ok(215));
        assert_eq!(parse_set(&t, b" 21 "), Ok(210));
        assert_eq!(parse_set(&t, br#"{"value": 22.5}"#), Ok(225));
        assert_eq!(parse_set(&t, br#""19.5""#), Ok(195));
        assert!(parse_set(&t, b"99").is_err(), "out of range");
        assert!(parse_set(&t, b"21.55").is_err(), "too fine");
        assert!(parse_set(&t, br#"{"v": 1}"#).is_err());
        let pct = Type::Number {
            min: 0,
            max: 100,
            decimals: 0,
            unit: "%",
        };
        assert_eq!(parse_set(&pct, b"20.0"), Ok(20), "a JSON integer spelled with .0");
        // Smaller than what `serde_json` writes without an exponent.
        let tiny = Type::Number {
            min: 0,
            max: 1_000_000,
            decimals: 9,
            unit: "",
        };
        assert_eq!(parse_set(&tiny, b"0.000002"), Ok(2_000));
        assert_eq!(parse_set(&tiny, br#"{"value": 1e-9}"#), Ok(1));
        assert_eq!(parse_set(&Type::Bool, b"true"), Ok(1));
        assert_eq!(parse_set(&Type::Bool, b"off"), Ok(0));
        assert!(parse_set(&Type::Bool, b"[1]").is_err());
        let e = Type::Enum(&["auto", "manual", "off"]);
        assert_eq!(parse_set(&e, b"manual"), Ok(1));
        assert_eq!(parse_set(&e, br#""off""#), Ok(2));
        assert!(parse_set(&e, b"eco").is_err());
        assert!(parse_set(&e, &[0xff]).is_err());
    }

    #[test]
    fn golden_uplink() {
        let u = Uplink {
            counter: 5,
            rssi: -67,
            lqi: 30,
            len: 3,
            hex: "aabbcc".into(),
            ts: 1_700_000_000,
        };
        assert_eq!(
            serde_json::to_string(&u).unwrap(),
            r#"{"counter":5,"rssi":-67,"lqi":30,"len":3,"hex":"aabbcc","ts":1700000000}"#
        );
    }

    #[test]
    fn golden_radio_rssi() {
        let r = RadioRssi {
            rssi: -98,
            channel: 0,
            ts: 1_700_000_000,
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"rssi":-98,"channel":0,"ts":1700000000}"#
        );
    }

    #[test]
    fn golden_radio_tx() {
        // `ack_rssi` has no skip: a missing ACK serializes as `null`.
        let t = RadioTx {
            addr: "0x0000ab12".into(),
            r#ref: Some(9),
            outcome: Outcome::Delivered,
            ack_rssi: Some(-42),
            ts: 1_700_000_000,
        };
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"addr":"0x0000ab12","ref":9,"outcome":"delivered","ack_rssi":-42,"ts":1700000000}"#
        );
        let t = RadioTx {
            r#ref: None,
            outcome: Outcome::DutyLimited,
            ack_rssi: None,
            ..t
        };
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"addr":"0x0000ab12","ref":null,"outcome":"duty_limited","ack_rssi":null,"ts":1700000000}"#
        );
    }

    #[test]
    fn golden_queue() {
        // The `r#ref` field serializes as the bare key `ref` (its raw-identifier prefix is
        // a Rust keyword escape, not part of the wire name).
        let queue = vec![
            Queued {
                r#ref: Some(9),
                state: QueueState::Queued,
                what: Command::Shell {
                    id: "u-1".into(),
                    line: "led on".into(),
                },
            },
            Queued {
                r#ref: Some(10),
                state: QueueState::Queued,
                what: Command::Time,
            },
            Queued {
                r#ref: None,
                state: QueueState::Waiting,
                what: Command::Set {
                    prop: "setpoint".into(),
                    value: serde_json::json!(21.5),
                },
            },
        ];
        let text = serde_json::to_string(&queue).unwrap();
        assert_eq!(
            text,
            r#"[{"ref":9,"state":"queued","kind":"shell","id":"u-1","line":"led on"},{"ref":10,"state":"queued","kind":"time"},{"ref":null,"state":"waiting","kind":"set","prop":"setpoint","value":21.5}]"#
        );
        assert_eq!(serde_json::from_str::<Vec<Queued>>(&text).unwrap(), queue);
    }

    #[test]
    fn golden_rejected() {
        let r = Rejected {
            value: 99.into(),
            error: Error::new(crate::api::ErrorCode::BadArgument, "\"99\" is not a valid value"),
            ts: 1_700_000_000,
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"value":99,"error":{"code":"bad_argument","message":"\"99\" is not a valid value"},"ts":1700000000}"#
        );
    }

    #[test]
    fn shell_req_defaults() {
        let r: ShellReq = serde_json::from_str(r#"{"id":"x","line":"led on"}"#).unwrap();
        assert_eq!(r.ttl, 0, "absent ttl defaults to 0 (gateway default)");
    }

    #[test]
    fn rpc_roundtrip() {
        let req: RpcRequest = serde_json::from_str(r#"{"id":"u1","op":"node_list"}"#).unwrap();
        assert_eq!(req.op, "node_list");
        assert!(req.params.is_null());
        assert_eq!(
            serde_json::to_string(&req).unwrap(),
            r#"{"id":"u1","op":"node_list"}"#
        );
    }

    #[test]
    fn request_id_validation() {
        assert!(valid_request_id("3f2b8c1e-4d5a-4b6c-8d7e-9f0a1b2c3d4e"));
        assert!(valid_request_id("tui-cbl-7"));
        assert!(!valid_request_id(""));
        assert!(!valid_request_id("a/b"), "a slash would forge the response topic");
        assert!(
            !valid_request_id("a+"),
            "wildcards are invalid in a publish topic"
        );
        assert!(!valid_request_id("#"));
        assert!(!valid_request_id(&"x".repeat(MAX_REQUEST_ID + 1)));
        assert!(valid_request_id(&"x".repeat(MAX_REQUEST_ID)));
    }

    #[test]
    fn redact_secrets_blanks_key_values_only() {
        // node_add params (inbound) and a node_key_reveal response (outbound) carry the AES key.
        let req = br#"{"id":"u1","op":"node_add","params":{"addr":"0x0000ab12","key":"00112233445566778899aabbccddeeff","name":"k"}}"#;
        assert_eq!(
            redact_secrets(req).as_ref(),
            br#"{"id":"u1","op":"node_add","params":{"addr":"0x0000ab12","key":"<redacted>","name":"k"}}"#
                .as_slice()
        );
        let rsp = br#"{"id":"u2","ok":true,"result":{"addr":"0x0000ab12", "key" : "a0a1a2a3a4a5a6a7a8a9aaabacadaeaf" }}"#;
        let red = redact_secrets(rsp);
        let s = std::str::from_utf8(&red).unwrap();
        assert!(!s.contains("a0a1a2a3"), "{s}");
        assert!(s.contains(r#""key" : "<redacted>" }"#), "{s}");
        assert!(serde_json::from_str::<serde_json::Value>(s).is_ok(), "stays JSON");
        // A value that merely EQUALS "key" (not an object key) is not a secret.
        let plain = br#"{"name":"key","line":"x key"}"#;
        assert!(matches!(redact_secrets(plain), std::borrow::Cow::Borrowed(_)));
    }

    #[test]
    fn redact_secrets_catches_escaped_names_and_non_string_values() {
        // An escaped key name decodes to "key": still redacted.
        let esc = br#"{"k\u0065y":"deadbeef"}"#;
        assert_eq!(
            redact_secrets(esc).as_ref(),
            br#"{"k\u0065y":"<redacted>"}"#.as_slice()
        );
        // A non-string secret (array of bytes / number) is replaced wholesale.
        let arr = br#"{"key":[1,2,[3]],"n":1}"#;
        assert_eq!(
            redact_secrets(arr).as_ref(),
            br#"{"key":"<redacted>","n":1}"#.as_slice()
        );
        let num = br#"{"password": 1234 ,"x":0}"#;
        assert_eq!(
            redact_secrets(num).as_ref(),
            br#"{"password": "<redacted>" ,"x":0}"#.as_slice()
        );
        // Truncated JSON is still scrubbed (the lexer is total).
        let cut = br#"{"key":"0011223"#;
        assert_eq!(redact_secrets(cut).as_ref(), br#"{"key":"<redacted>""#.as_slice());
        // Non-UTF-8 passes through untouched (rendered as "(N B binary)").
        assert_eq!(redact_secrets(&[0xFF, 0x00]).as_ref(), &[0xFF, 0x00]);
    }
}
