//! JSON payloads for every topic in `topics.rs`: the other half of the gateway's
//! public MQTT API. Golden-string tests pin the serialized shapes (the MQTT analog of
//! tower-protocol's golden vectors): renaming or reordering a field here breaks
//! external subscribers, so it must be a conscious change. `Status.schema` versions
//! the whole tree: clients refuse a mismatch, like the serial side refuses a frame
//! carrying another schema tag.

use serde::{Deserialize, Serialize};
use tower_protocol::props::{self, Access, Class};
use tower_protocol::table::{self, Description, PropDescription, TypeDescription};

/// Version of this topic/payload tree, carried in the retained `gateway/status`; clients
/// refuse a mismatch. Bump it with any change an external subscriber would notice (a topic or
/// key renamed, removed or retyped). Units live in the field docs, not in the key names.
pub const SCHEMA: u32 = 8;

/// `gateway/status` (retained). The LWT publishes only `{state:"offline", schema}`
/// (the broker can't know the rest once we're gone), so every other field is
/// `#[serde(default)]`: without that, `net status` could not even *parse* the one
/// payload that means "gateway died", which is the state the command exists to report.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Default)]
#[serde(default)]
pub struct Status {
    /// `online` (serial + mqtt up) | `degraded` (serial down) | `offline` (LWT).
    pub state: String,
    pub schema: u32,
    pub gateway: String,
    pub firmware: String,
    pub firmware_version: String,
    pub session_id: u32,
    /// The bridge's schema tags, `console 0xXXXX radio 0xXXXX` (the console tag is the
    /// dongle's too: startup refuses any other).
    pub wire: String,
    pub serial_port: String,
    pub serial_up: bool,
}

/// This build's schema tags as `Status.wire` shows them (and `system resource print` on a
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
        serde_json::json!({ "state": "offline", "schema": SCHEMA })
    }
}

/// `gateway/stats` (retained, refreshed on a slow tick).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Stats {
    pub uptime: u64,
    pub nodes: u32,
    pub uplinks: u64,
    pub queued: u32,
    /// Last ambient channel-RSSI sample, if any.
    pub rssi: Option<i16>,
    pub channel: Option<u8>,
}

/// `gateway/pairing` (retained).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Pairing {
    /// `idle` | `open`.
    pub state: String,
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
    /// The address in [`refused`](Self::refused).
    pub fn refused_node(&self) -> Option<u32> {
        crate::topics::parse_node_hex(self.refused.as_deref()?)
    }
}

/// `nodes/{addr}` (retained; an empty MQTT payload, not JSON, clears a removed node).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Node {
    pub addr: String,
    pub name: String,
    /// What the node is: the name in its property table (e.g. `button`). Until that table is here, the
    /// one in the node's firmware name; empty until its first `NodeInfo` heartbeat.
    pub kind: String,
    /// Which property table the node has: the topic `tables/{table}` has it ([`Table`]). `null` until
    /// the node's first `NodeInfo`.
    pub table: Option<String>,
    pub sleeping: bool,
    /// No operator/auto name assigned yet.
    pub unnamed: bool,
    /// Seconds since the last uplink when the bridge published this: the dongle's count at the
    /// last registry refresh, or 0 at an uplink the bridge saw since, aged until the publish (a
    /// retained copy is as old as its publish). `null` = never (since gateway boot).
    pub last_seen: Option<u32>,
    pub rssi: Option<i8>,
    pub uplinks: u32,
    /// Commands for the node not yet delivered: on the gateway, and sets waiting in the bridge.
    pub queued: u8,
    /// Its key is being replaced: asked for (`renew_key`) and not finished.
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
/// report and take. It never changes (another table has another fingerprint) and is not cleared.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct Table {
    /// The `kind` of its nodes.
    pub name: String,
    /// `sleeping` | `listening`.
    pub class: String,
    /// Its nodes ask the bridge for the time.
    pub time: bool,
    pub props: Vec<TableProp>,
}

/// One property of a [`Table`].
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct TableProp {
    /// Its number on the radio.
    pub id: u8,
    /// `{prop}` in the topics.
    pub name: String,
    /// `state` | `control` | `event` | `setting` | `local-setting`.
    pub access: String,
    /// `bool` | `number` | `enum`.
    pub r#type: String,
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

const CLASSES: [(Class, &str); 2] = [(Class::Sleeping, "sleeping"), (Class::Listening, "listening")];
const ACCESSES: [(Access, &str); 5] = [
    (Access::State, "state"),
    (Access::Control, "control"),
    (Access::Event, "event"),
    (Access::Param, "setting"),
    (Access::LocalParam, "local-setting"),
];

fn word_of<T: Copy + PartialEq>(words: &[(T, &'static str)], value: T) -> String {
    let word = words.iter().find(|(v, _)| *v == value);
    word.map(|(_, w)| (*w).to_string()).unwrap_or_default()
}

fn by_word<T: Copy>(words: &[(T, &'static str)], word: &str) -> Option<T> {
    words.iter().find(|(_, w)| *w == word).map(|(v, _)| *v)
}

/// A number's wire value as JSON.
fn json_number(value: i32, decimals: u8) -> serde_json::Number {
    let mut text = String::new();
    let _ = props::write_fixed(&mut text, value, decimals);
    text.parse().unwrap_or_else(|_| value.into())
}

impl From<&table::Table> for Table {
    fn from(t: &table::Table) -> Self {
        let props = t.props.iter().map(|p| {
            let mut out = TableProp {
                id: p.id,
                name: p.name.into(),
                access: word_of(&ACCESSES, p.access),
                r#type: "bool".into(),
                unit: None,
                min: None,
                max: None,
                decimals: None,
                names: None,
                default: p.ty.parse(p.default).map(|v| prop_value(&p.ty, v)),
            };
            match p.ty {
                props::Type::Bool => {}
                props::Type::Number {
                    min,
                    max,
                    decimals,
                    unit,
                } => {
                    out.r#type = "number".into();
                    out.unit = (!unit.is_empty()).then(|| unit.into());
                    out.min = Some(json_number(min, decimals));
                    out.max = Some(json_number(max, decimals));
                    out.decimals = Some(decimals);
                }
                props::Type::Enum(names) => {
                    out.r#type = "enum".into();
                    out.names = Some(names.iter().map(|n| (*n).into()).collect());
                }
            }
            out
        });
        Table {
            name: t.name.into(),
            class: word_of(&CLASSES, t.class),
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
        let form = || "not a property table".to_string();
        let props = self
            .props
            .iter()
            .map(|p| p.describe())
            .collect::<Option<Vec<_>>>()
            .ok_or_else(form)?;
        let bytes = Description {
            name: self.name.clone(),
            class: by_word(&CLASSES, &self.class).ok_or_else(form)?,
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
        let ty = match self.r#type.as_str() {
            "bool" => TypeDescription::Bool,
            "number" => {
                let decimals = self.decimals.filter(|d| *d <= table::MAX_DECIMALS)?;
                let wire = |n: &serde_json::Number| {
                    let v = (n.as_f64()? * 10f64.powi(decimals.into())).round();
                    (v >= i32::MIN.into() && v <= i32::MAX.into()).then_some(v as i32)
                };
                TypeDescription::Number {
                    min: wire(self.min.as_ref()?)?,
                    max: wire(self.max.as_ref()?)?,
                    decimals,
                    unit: self.unit.clone().unwrap_or_default(),
                }
            }
            "enum" => TypeDescription::Enum(self.names.clone()?),
            _ => return None,
        };
        // As the node has it: a flag in words, a number with all its decimals.
        let default = match (&self.default, &ty) {
            (None, _) => String::new(),
            (Some(serde_json::Value::Bool(on)), _) => (if *on { "on" } else { "off" }).into(),
            (Some(serde_json::Value::String(name)), _) => name.clone(),
            (Some(serde_json::Value::Number(n)), TypeDescription::Number { decimals, .. }) => {
                format!("{:.*}", usize::from(*decimals), n.as_f64()?)
            }
            _ => return None,
        };
        Some(PropDescription {
            id: self.id,
            name: self.name.clone(),
            ty,
            access: by_word(&ACCESSES, &self.access)?,
            default,
        })
    }
}

/// `nodes/{addr}/key-renewed`: the node proved that it holds its new key (`renew_key`).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct KeyRenewed {
    pub ts: u64,
}

/// `nodes/{addr}/state/{prop}` (retained): a property's current value, as its type says (`true`,
/// `21.5`, `"auto"`; see [`prop_value`]).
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

/// A property's wire value as JSON: a boolean, a number (fixed-point values exact: `21.5`), or an
/// enum's name (an out-of-range index stays a number).
pub fn prop_value(ty: &props::Type, value: i32) -> serde_json::Value {
    match *ty {
        props::Type::Bool => serde_json::Value::Bool(value != 0),
        props::Type::Number { decimals: 0, .. } => value.into(),
        props::Type::Number { decimals, .. } => {
            let mut text = String::new();
            let _ = props::write_fixed(&mut text, value, decimals);
            text.parse::<serde_json::Number>()
                .map(serde_json::Value::Number)
                .unwrap_or_else(|_| value.into())
        }
        props::Type::Enum(names) => usize::try_from(value)
            .ok()
            .and_then(|i| names.get(i))
            .map_or_else(|| value.into(), |n| serde_json::Value::String((*n).to_string())),
    }
}

/// Parse a `nodes/{addr}/set/{prop}` payload into the property's wire value: a JSON value
/// (`21.5`, `true`, `"auto"`), an object `{"value": ...}`, or plain text (`on`, `21.5`, `auto`).
pub fn parse_set(ty: &props::Type, data: &[u8]) -> Result<i32, String> {
    let text = std::str::from_utf8(data)
        .map_err(|_| "the payload is not UTF-8".to_string())?
        .trim();
    let value = match serde_json::from_str::<serde_json::Value>(text) {
        Ok(serde_json::Value::Object(mut map)) => map
            .remove("value")
            .ok_or_else(|| "an object payload needs a \"value\"".to_string())?,
        Ok(v) => v,
        Err(_) => serde_json::Value::String(text.to_string()),
    };
    let text = match value {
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
pub struct UplinkDebug {
    pub counter: u32,
    pub rssi: i16,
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
    /// Queue TTL; 0/absent = the gateway default (3600 s).
    #[serde(default)]
    pub ttl: u16,
}

/// `nodes/{addr}/shell/rsp` (gateway → clients): one response chunk.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct ShellRsp {
    pub id: String,
    pub chunk: u16,
    pub text: String,
    pub done: bool,
    /// Authoritative only when `done` (mirrors the shell-response discipline).
    pub result: u8,
    /// A chunk gap was detected: the text is incomplete.
    pub truncated: bool,
    /// Set on gateway-side failures (queue expiry, undeliverable) instead of a node reply.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// One entry of `nodes/{addr}/shell/pending` (retained; whole queue mirrored per node).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct PendingEntry {
    /// The gateway's queue item id, the `nodes dequeue` handle.
    pub r#ref: u16,
    /// The originating request's correlation id.
    pub id: String,
    pub line: String,
}

/// `radio/rssi`: ambient channel sample.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RadioRssi {
    pub dbm: i16,
    pub channel: u8,
    pub ts: u64,
}

/// `radio/rx`: one received packet (graph marker).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RadioRx {
    pub src: String,
    pub rssi: i16,
    pub lqi: u8,
    pub len: usize,
    pub ts: u64,
}

/// `radio/tx`: one gateway TX attempt (graph marker + queue outcome).
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RadioTx {
    pub dest: String,
    /// Queue item id (0 = not a queue item).
    pub item: u16,
    /// `delivered` | `not-delivered` | `busy` | `duty-limited` | `error` | `expired`.
    pub outcome: String,
    pub ack_rssi: Option<i8>,
    pub ts: u64,
}

/// `gateway/cmd`: an RPC request from a client command.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RpcRequest {
    /// Client-minted uuid; the response arrives on `gateway/rsp/{id}`.
    pub id: String,
    pub op: String,
    #[serde(default)]
    pub params: serde_json::Value,
}

/// `gateway/rsp/{uuid}`: the RPC response.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
pub struct RpcResponse {
    pub id: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "serde_json::Value::is_null")]
    pub data: serde_json::Value,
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
/// `reveal_key` responses), plus the credential names an auth layer would carry.
const SECRET_FIELDS: &[&str] = &["key", "password", "secret", "token"];

/// What a redacted secret value is replaced with (a JSON string, so the payload stays JSON).
const REDACTED: &str = "\"<redacted>\"";

/// `payload` with the value of every [`SECRET_FIELDS`] object key replaced by
/// `"<redacted>"`, for the TUI's MQTT traffic mirror, which must never paint a node key on
/// screen (the TUI's only key display is the confirm-then-auto-hide reveal modal). Works on
/// the RAW bytes like the TUI's highlighter (no re-serialization: everything but the secret
/// values renders byte-identical, key order included) and is total: malformed or partial
/// JSON still gets every recognizable secret value blanked. Key names are compared
/// *decoded*, so an escaped spelling (`"key"`) is caught too. Borrows when nothing was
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

/// Map a `mgmt::TX_*` outcome code to its wire string.
pub fn tx_outcome_str(code: u8) -> &'static str {
    match code {
        tower_protocol::mgmt::TX_DELIVERED => "delivered",
        tower_protocol::mgmt::TX_NOT_DELIVERED => "not-delivered",
        tower_protocol::mgmt::TX_BUSY => "busy",
        tower_protocol::mgmt::TX_DUTY_LIMITED => "duty-limited",
        tower_protocol::mgmt::TX_EXPIRED => "expired",
        _ => "error",
    }
}

/// Map a `mgmt::MGMT_*` result code to a human error string (`None` = ok).
pub fn mgmt_error_str(code: u8) -> Option<&'static str> {
    use tower_protocol::mgmt as m;
    match code {
        m::MGMT_OK => None,
        m::MGMT_UNSUPPORTED => Some("operation not supported by this device"),
        m::MGMT_BAD_ARG => Some("invalid argument"),
        m::MGMT_NOT_FOUND => Some("not found"),
        m::MGMT_FULL => Some("capacity exhausted"),
        m::MGMT_BUSY => Some("busy (conflicting operation in flight)"),
        m::MGMT_STORAGE => Some("device storage error"),
        m::MGMT_TIMEOUT => Some("window expired"),
        _ => Some("unknown device error"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Golden JSON strings: the public API. Field names/order are load-bearing for
    /// external subscribers; change them consciously (and bump `SCHEMA`).
    #[test]
    fn golden_status() {
        let s = Status {
            state: "online".into(),
            schema: SCHEMA,
            gateway: "0x0000ab12".into(),
            firmware: "radio_gateway".into(),
            firmware_version: "v0.1.0".into(),
            session_id: 7,
            wire: "console 0x1234 radio 0xabcd".into(),
            serial_port: "/dev/ttyACM0".into(),
            serial_up: true,
        };
        assert_eq!(
            serde_json::to_string(&s).unwrap(),
            r#"{"state":"online","schema":8,"gateway":"0x0000ab12","firmware":"radio_gateway","firmware_version":"v0.1.0","session_id":7,"wire":"console 0x1234 radio 0xabcd","serial_port":"/dev/ttyACM0","serial_up":true}"#
        );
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
            sleeping: true,
            unnamed: false,
            last_seen: Some(3),
            rssi: Some(-67),
            uplinks: 12,
            queued: 1,
            renewing: false,
        };
        assert_eq!(
            serde_json::to_string(&n).unwrap(),
            r#"{"addr":"0x0000ab12","name":"kitchen","kind":"button","table":"0x1234abcd","sleeping":true,"unnamed":false,"last_seen":3,"rssi":-67,"uplinks":12,"queued":1,"renewing":false}"#
        );
    }

    #[test]
    fn golden_shell_rsp() {
        let r = ShellRsp {
            id: "abc".into(),
            chunk: 0,
            text: "ok".into(),
            done: true,
            result: 0,
            truncated: false,
            error: None,
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"id":"abc","chunk":0,"text":"ok","done":true,"result":0,"truncated":false}"#
        );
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
            state: "open".into(),
            remaining: Some(45),
            joined: None,
            refused: None,
        };
        assert_eq!(
            serde_json::to_string(&open).unwrap(),
            r#"{"state":"open","remaining":45}"#
        );
        let idle = Pairing {
            state: "idle".into(),
            remaining: None,
            joined: None,
            refused: None,
        };
        assert_eq!(serde_json::to_string(&idle).unwrap(), r#"{"state":"idle"}"#);
        let joined = Pairing {
            state: "idle".into(),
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
    fn golden_uplink_debug() {
        let u = UplinkDebug {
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
            dbm: -98,
            channel: 0,
            ts: 1_700_000_000,
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"dbm":-98,"channel":0,"ts":1700000000}"#
        );
    }

    #[test]
    fn golden_radio_rx() {
        let r = RadioRx {
            src: "0x0000ab12".into(),
            rssi: -67,
            lqi: 30,
            len: 3,
            ts: 1_700_000_000,
        };
        assert_eq!(
            serde_json::to_string(&r).unwrap(),
            r#"{"src":"0x0000ab12","rssi":-67,"lqi":30,"len":3,"ts":1700000000}"#
        );
    }

    #[test]
    fn golden_radio_tx() {
        // `ack_rssi` has no skip: a missing ACK serializes as `null`.
        let t = RadioTx {
            dest: "0x0000ab12".into(),
            item: 9,
            outcome: "delivered".into(),
            ack_rssi: Some(-42),
            ts: 1_700_000_000,
        };
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"dest":"0x0000ab12","item":9,"outcome":"delivered","ack_rssi":-42,"ts":1700000000}"#
        );
        let t = RadioTx { ack_rssi: None, ..t };
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"dest":"0x0000ab12","item":9,"outcome":"delivered","ack_rssi":null,"ts":1700000000}"#
        );
    }

    #[test]
    fn golden_pending_entry() {
        // The `r#ref` field serializes as the bare key `ref` (its raw-identifier prefix is
        // a Rust keyword escape, not part of the wire name).
        let e = PendingEntry {
            r#ref: 9,
            id: "u-1".into(),
            line: "led on".into(),
        };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"ref":9,"id":"u-1","line":"led on"}"#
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

        let rsp = RpcResponse {
            id: "u1".into(),
            ok: false,
            error: Some("not found".into()),
            data: serde_json::Value::Null,
        };
        assert_eq!(
            serde_json::to_string(&rsp).unwrap(),
            r#"{"id":"u1","ok":false,"error":"not found"}"#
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
        // node_add params (inbound) and a reveal_key response (outbound) carry the AES key.
        let req = br#"{"id":"u1","op":"node_add","params":{"addr":"0x0000ab12","key":"00112233445566778899aabbccddeeff","name":"k"}}"#;
        assert_eq!(
            redact_secrets(req).as_ref(),
            br#"{"id":"u1","op":"node_add","params":{"addr":"0x0000ab12","key":"<redacted>","name":"k"}}"#
                .as_slice()
        );
        let rsp = br#"{"id":"u2","ok":true,"data":{"addr":"0x0000ab12", "key" : "a0a1a2a3a4a5a6a7a8a9aaabacadaeaf" }}"#;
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
        let esc = br#"{"key":"deadbeef"}"#;
        assert_eq!(
            redact_secrets(esc).as_ref(),
            br#"{"key":"<redacted>"}"#.as_slice()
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

    #[test]
    fn outcome_strings() {
        assert_eq!(tx_outcome_str(tower_protocol::mgmt::TX_DELIVERED), "delivered");
        assert_eq!(tx_outcome_str(tower_protocol::mgmt::TX_EXPIRED), "expired");
        assert_eq!(mgmt_error_str(tower_protocol::mgmt::MGMT_OK), None);
        assert!(mgmt_error_str(tower_protocol::mgmt::MGMT_FULL).is_some());
    }
}
