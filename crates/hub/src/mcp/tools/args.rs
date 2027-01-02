//! The tools' arguments: each tool's typed argument struct (serde, unknown fields refused, as the
//! schema's `additionalProperties: false` says), the schema of each parameter, and one constant
//! per integer argument that both its schema and its reading use.

use std::collections::BTreeMap;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tower_mqtt::api::request::PAIRING_WINDOW_S;
use tower_mqtt::topics;

use super::error::ToolError;
use crate::rules::Rule;
use crate::state::NodeState;

/// One parameter of a tool's input schema.
pub(super) struct Param {
    pub name: &'static str,
    pub schema: Value,
    pub required: bool,
}

impl Param {
    pub fn required(name: &'static str, schema: Value) -> Self {
        Self {
            name,
            schema,
            required: true,
        }
    }

    pub fn optional(name: &'static str, schema: Value) -> Self {
        Self {
            name,
            schema,
            required: false,
        }
    }
}

/// The node a tool acts on.
pub(super) fn node_param() -> Param {
    Param::required(
        "node",
        json!({ "type": "string", "description": "The node: its address (0x0000ab12) or its exact name." }),
    )
}

/// The board a tool acts on.
pub(super) fn port_param() -> Param {
    Param::required(
        "port",
        json!({ "type": "string", "description": "The board's serial port, as list_devices names it." }),
    )
}

/// The rule a tool acts on.
pub(super) fn rule_param() -> Param {
    Param::required(
        "id",
        json!({ "type": "string", "description": "The rule's id, as list_rules has it (r-5f0c2a11)." }),
    )
}

/// What a rule looks like (`tower_rules::Rule`), for the model; the tests read its examples.
pub(super) const RULE: &str = r#"The rule: {"name", "when", "only_if", "then"}, and "id" to replace one, "enabled" (true without it) and "pause_ms" (what comes sooner after the last run is left out). A node is meant by its address, a property by its name (get_node has both).
"when" is one of:
- {"kind": "event", "addr", "prop", "value"}: a button, motion, a tilt; value null is any of them. "times" and "within_ms" for several in a row.
- {"kind": "becomes", "addr", "prop", "op", "value"}: op is "is", "is_not", "above" or "below". "slack": how far a number goes back before it can become so again; "for_ms": it stayed so for this long.
- {"kind": "changes", "addr", "prop"}
- {"kind": "silent", "addr"}: the node is not heard any more.
- {"kind": "time", "at": {"hour", "minute"}, "days"}: days is a sum, Monday 1, Tuesday 2, Wednesday 4, Thursday 8, Friday 16, Saturday 32, Sunday 64; every day 127.
"only_if": a list, all of which must hold: {"kind": "value", "addr", "prop", "op", "value"} or {"kind": "time", "from", "to", "days"}.
"then": a list, done in turn: {"kind": "set", "addr", "prop", "to"}, where to is {"value": ...}, "toggle" or {"add": a number}; {"kind": "wait", "ms"}; {"kind": "notify", "text"}, a notification on the user's computer.
Light for 5 minutes after motion in the evening:
{"name": "Evening light", "when": {"kind": "event", "addr": "0x0000ab13", "prop": "motion", "value": null}, "only_if": [{"kind": "time", "from": {"hour": 18, "minute": 0}, "to": {"hour": 23, "minute": 0}, "days": 127}], "then": [{"kind": "set", "addr": "0x0000ab14", "prop": "power-relay", "to": {"value": true}}, {"kind": "wait", "ms": 300000}, {"kind": "set", "addr": "0x0000ab14", "prop": "power-relay", "to": {"value": false}}]}
Say that the air is stale:
{"name": "Stale air", "when": {"kind": "becomes", "addr": "0x0000ab11", "prop": "co2", "op": "above", "value": 1200, "slack": 50, "for_ms": 300000}, "then": [{"kind": "notify", "text": "Open a window."}]}"#;

/// An optional integer argument: its name, bounds, default and description, for its schema and
/// for its reading alike, and what becomes of a value out of the bounds. Its default is a type:
/// one with a value of its own reads as a `u64`, one without ([`NoDefault`]) as an `Option`, so
/// a default taken away is a compile error at every call, never a silent 0.
pub(super) struct Int<D: Fallback> {
    pub name: &'static str,
    pub min: u64,
    /// `None`: no upper bound.
    pub max: Option<u64>,
    pub default: D,
    /// What it means, without the default, which the schema adds.
    pub description: &'static str,
    pub beyond: Beyond,
}

/// What an integer argument is when none is given: a value of its own (a `u64`), or
/// [`NoDefault`].
pub(super) trait Fallback: Copy {
    /// What the argument reads as.
    type Value;
    /// The default its schema names.
    fn shown(self) -> Option<u64>;
    /// The value given (already within bounds), or the default.
    fn or(self, given: Option<u64>) -> Self::Value;
}

impl Fallback for u64 {
    type Value = u64;
    fn shown(self) -> Option<u64> {
        Some(self)
    }
    fn or(self, given: Option<u64>) -> u64 {
        given.unwrap_or(self)
    }
}

/// No default, or one the tool decides at the call (its description says which).
#[derive(Clone, Copy, Debug)]
pub(super) struct NoDefault;

impl Fallback for NoDefault {
    type Value = Option<u64>;
    fn shown(self) -> Option<u64> {
        None
    }
    fn or(self, given: Option<u64>) -> Option<u64> {
        given
    }
}

/// What becomes of an integer argument out of its bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Beyond {
    /// Clamped into them: a longer wait or a longer list than allowed is the longest allowed.
    Clamp,
    /// Refused: no value near it means the same.
    Refuse,
}

impl<D: Fallback> Int<D> {
    pub fn param(&self) -> Param {
        let mut schema = json!({ "type": "integer", "minimum": self.min });
        if let Some(max) = self.max {
            schema["maximum"] = json!(max);
        }
        schema["description"] = json!(match self.default.shown() {
            Some(default) => format!("{} (default {default}).", self.description),
            None => format!("{}.", self.description),
        });
        Param::optional(self.name, schema)
    }

    /// The value given, clamped into the bounds or refused out of them, or the default.
    pub fn get(&self, given: Option<u64>) -> Result<D::Value, ToolError> {
        let max = self.max.unwrap_or(u64::MAX);
        match given {
            Some(v) if self.beyond == Beyond::Refuse && !(self.min..=max).contains(&v) => Err(
                ToolError::Argument(format!("'{}' is {} to {max}, not {v}", self.name, self.min)),
            ),
            given => Ok(self.default.or(given.map(|v| v.clamp(self.min, max)))),
        }
    }
}

/// `get_mqtt_log`: only messages after this sequence number.
pub(super) const MQTT_LOG_AFTER: Int<NoDefault> = Int {
    name: "after",
    min: 0,
    max: None,
    default: NoDefault,
    description: "Page forward: the messages after this sequence number (the last_seq of the previous answer), oldest first",
    beyond: Beyond::Clamp,
};

/// `get_mqtt_log`: how many messages at most.
pub(super) const MQTT_LOG_LIMIT: Int<u64> = Int {
    name: "limit",
    min: 1,
    max: Some(500),
    default: 50,
    description: "At most this many: the newest, or with 'after' the next ones",
    beyond: Beyond::Clamp,
};

/// `get_history`: how far back.
pub(super) const HISTORY_HOURS: Int<u64> = Int {
    name: "hours",
    min: 1,
    max: Some(24 * 366),
    default: 24,
    description: "How many hours back",
    beyond: Beyond::Clamp,
};

/// `get_history`: how many points or events at most.
pub(super) const HISTORY_POINTS: Int<u64> = Int {
    name: "points",
    min: 1,
    max: Some(500),
    default: 48,
    description: "At most this many points of a value, or the last so many events",
    beyond: Beyond::Clamp,
};

/// `get_gateway_log`: how many lines at most.
pub(super) const GATEWAY_LOG_LIMIT: Int<u64> = Int {
    name: "limit",
    min: 1,
    max: Some(crate::state::GATEWAY_LOG_LINES as u64),
    default: 50,
    description: "At most this many lines",
    beyond: Beyond::Clamp,
};

/// `start_pairing`: how long the window stays open, within the bridge's bounds.
pub(super) const PAIRING_WINDOW: Int<u64> = Int {
    name: "window_s",
    min: *PAIRING_WINDOW_S.start() as u64,
    max: Some(*PAIRING_WINDOW_S.end() as u64),
    default: 120,
    description: "How long the window stays open, seconds",
    beyond: Beyond::Clamp,
};

/// `set_property`: how long to wait for the node's report; its default is the node's class.
pub(super) const SET_WAIT: Int<NoDefault> = Int {
    name: "wait_s",
    min: 0,
    max: Some(60),
    default: NoDefault,
    description: "How long to wait for the node's confirming report, seconds (default 5 for a \
                  listening node, 0 for a sleeping one)",
    beyond: Beyond::Clamp,
};

/// `node_shell`: how long to wait for the node's answer.
pub(super) const SHELL_WAIT: Int<u64> = Int {
    name: "wait_s",
    min: 1,
    max: Some(300),
    default: 30,
    description: "How long to wait for the answer, seconds",
    beyond: Beyond::Clamp,
};

/// `mqtt_publish`: the MQTT QoS, which the bridge's requests need at 1.
pub(super) const QOS: Int<u64> = Int {
    name: "qos",
    min: 0,
    max: Some(1),
    default: 1,
    description: "The MQTT QoS",
    beyond: Beyond::Refuse,
};

/// A tool's arguments as its struct has them; no arguments at all read as none given.
pub(super) fn parse<T: DeserializeOwned>(args: &Value) -> Result<T, ToolError> {
    let args = if args.is_null() { json!({}) } else { args.clone() };
    serde_json::from_value(args).map_err(|e| ToolError::Argument(e.to_string()))
}

/// A tool without arguments: any given is refused.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NoArgs {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NodeArgs {
    pub node: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PortArgs {
    pub port: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MqttLogArgs {
    pub after: Option<u64>,
    pub topic: Option<String>,
    pub exclude: Option<String>,
    pub limit: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct GatewayLogArgs {
    pub limit: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct UpdateSettingsArgs {
    pub changes: serde_json::Map<String, Value>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PairingArgs {
    pub window_s: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CableArgs {
    pub port: String,
    pub name: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SetArgs {
    pub node: String,
    pub property: String,
    pub value: Value,
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HistoryArgs {
    pub node: String,
    pub property: String,
    pub hours: Option<u64>,
    pub points: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RuleArgs {
    pub id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveRuleArgs {
    rule: serde_json::Map<String, Value>,
}

impl SaveRuleArgs {
    /// A rule is turned on unless it says that it is not.
    pub fn rule(mut self) -> Result<Rule, ToolError> {
        self.rule.entry("enabled").or_insert(Value::Bool(true));
        parse(&Value::Object(self.rule))
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RenameArgs {
    pub node: String,
    pub name: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FlashArgs {
    pub port: String,
    pub image: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ShellArgs {
    pub node: String,
    pub line: String,
    pub wait_s: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PublishArgs {
    pub topic: String,
    pub payload: String,
    pub qos: Option<u64>,
    pub retain: Option<bool>,
}

/// The node `key` names: its address (`0x0000ab12`, or the 8 hex digits without `0x`, which a name may
/// also be), its name in either Unicode form (a name typed on macOS may come decomposed, `n` and a
/// caron for `ň`), or, when no name matches exactly, the one node whose name matches when case is
/// ignored.
pub(super) fn find_node<'a>(
    nodes: &'a BTreeMap<u32, NodeState>,
    key: &str,
) -> Result<&'a NodeState, ToolError> {
    let key = key.trim();
    let shown = |n: &NodeState| format!("{} ({})", n.node.name, n.node.addr);
    let addr = topics::parse_node_hex(key).or_else(|| topics::parse_node_hex(&format!("0x{key}")));
    if let Some(node) = addr.and_then(|addr| nodes.get(&addr)) {
        return Ok(node);
    }
    let wanted = nfc(key);
    if let Some(node) = nodes.values().find(|n| nfc(&n.node.name) == wanted) {
        return Ok(node);
    }
    let folded = wanted.to_lowercase();
    let close: Vec<&NodeState> = nodes
        .values()
        .filter(|n| nfc(&n.node.name).to_lowercase() == folded)
        .collect();
    match close[..] {
        [only] => Ok(only),
        [] => Err(ToolError::NoSuchNode {
            key: key.to_string(),
            known: nodes.values().map(shown).collect(),
        }),
        _ => Err(ToolError::AmbiguousNode {
            key: key.to_string(),
            matches: close.into_iter().map(shown).collect(),
        }),
    }
}

fn nfc(name: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    name.nfc().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payload;

    #[test]
    fn an_integer_argument_is_clamped_or_refused_and_defaulted() {
        assert_eq!(MQTT_LOG_LIMIT.get(None), Ok(50));
        assert_eq!(MQTT_LOG_LIMIT.get(Some(0)), Ok(1));
        assert_eq!(MQTT_LOG_LIMIT.get(Some(9999)), Ok(500));
        assert_eq!(MQTT_LOG_AFTER.get(None), Ok(None));
        assert_eq!(MQTT_LOG_AFTER.get(Some(u64::MAX)), Ok(Some(u64::MAX)));
        assert_eq!(PAIRING_WINDOW.get(Some(9999)), Ok(600));
        assert_eq!(SET_WAIT.get(None), Ok(None), "the node's class decides");
        assert_eq!(SET_WAIT.get(Some(9999)), Ok(Some(60)));
        assert_eq!(QOS.get(None), Ok(1));
        assert_eq!(QOS.get(Some(0)), Ok(0));
        assert_eq!(
            QOS.get(Some(2)),
            Err(ToolError::Argument("'qos' is 0 to 1, not 2".into()))
        );
        let schema = MQTT_LOG_LIMIT.param().schema;
        assert_eq!(
            schema,
            json!({ "type": "integer", "minimum": 1, "maximum": 500,
                "description": "At most this many: the newest, or with 'after' the next ones (default 50)." })
        );
        assert!(MQTT_LOG_AFTER.param().schema.get("maximum").is_none());
    }

    #[test]
    fn arguments_are_typed() {
        let parsed: MqttLogArgs = parse(&json!({ "limit": 5, "topic": "event/" })).unwrap();
        assert_eq!((parsed.limit, parsed.after), (Some(5), None));
        // No arguments at all are none given.
        assert!(parse::<NoArgs>(&Value::Null).is_ok());
        for refused in [
            json!({ "limit": -1 }),
            json!({ "limit": "5" }),
            json!({ "limits": 5 }),
        ] {
            assert!(parse::<MqttLogArgs>(&refused).is_err(), "{refused}");
        }
        assert!(parse::<NodeArgs>(&json!({})).is_err(), "node is required");
    }

    #[test]
    fn a_node_by_its_address_or_its_name() {
        let node = |addr: u32, name: &str| NodeState {
            node: payload::Node {
                addr: topics::node_hex(addr),
                name: name.into(),
                kind: "button".into(),
                table: None,
                class: payload::Class::Sleeping,
                last_seen: None,
                health: payload::Health::Unknown,
                rssi: None,
                uplinks: 0,
                queued: 0,
                renewing: false,
            },
            addr_num: addr,
            queue: Vec::new(),
            states: BTreeMap::new(),
            heard_ts: None,
        };
        let nodes = BTreeMap::from([(1, node(1, "hall")), (2, node(2, "kitchen"))]);
        assert_eq!(find_node(&nodes, "0x00000002").unwrap().addr_num, 2);
        assert_eq!(find_node(&nodes, " hall ").unwrap().addr_num, 1);
        // Without `0x`, in another case, in the decomposed form.
        assert_eq!(find_node(&nodes, "00000002").unwrap().addr_num, 2);
        assert_eq!(find_node(&nodes, "Hall").unwrap().addr_num, 1);
        // A name that reads like an address.
        let named = BTreeMap::from([(1, node(1, "deadbeef"))]);
        assert_eq!(find_node(&named, "deadbeef").unwrap().addr_num, 1);
        let nodes = BTreeMap::from([
            (1, node(1, "hall")),
            (2, node(2, "kuchyň")),
            (3, node(3, "Kuchyň")),
        ]);
        assert_eq!(find_node(&nodes, "kuchyn\u{30C}").unwrap().addr_num, 2);
        assert_eq!(find_node(&nodes, "Kuchyň").unwrap().addr_num, 3);
        assert_eq!(
            find_node(&nodes, "KUCHYŇ").unwrap_err().to_string(),
            "'KUCHYŇ' matches 2 nodes when case is ignored (kuchyň (0x00000002), Kuchyň \
             (0x00000003)): name one exactly or by its address"
        );
        let nodes = BTreeMap::from([(1, node(1, "hall")), (2, node(2, "kitchen"))]);
        let missing = find_node(&nodes, "attic").unwrap_err().to_string();
        assert_eq!(
            missing,
            "no node 'attic'; the nodes: hall (0x00000001), kitchen (0x00000002)"
        );
        assert_eq!(
            find_node(&BTreeMap::new(), "attic").unwrap_err().to_string(),
            "no node 'attic': the gateway has no nodes"
        );
    }
}
