//! What a client can ask the gateway for: one variant per operation, its parameters typed.

use std::num::NonZeroU16;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::{Error, ErrorCode};
use crate::payload::Class;

/// Seconds a pairing window may take to end after its time is up: the request waits `window` and this.
/// The gateway's window runs from the request's arrival and it answers a JOIN_REQ only while a whole
/// handshake still fits, so a join completes inside the window; what can follow is the registry
/// commit absorbing a synchronous EEPROM compaction (~5.2 s worst case), or, for an expiry, the
/// loop turn that notices it (two management requests, one with such a compaction, ~6.5 s), the
/// console response, and the engine's 1 s tick granularity. 15 s covers that with margin; a
/// `Paired` that still arrives later is reported as a late join, never dropped.
pub const PAIRING_SLACK_S: u64 = 15;
/// The shortest and the longest pairing window, in seconds, and the one of a request that names none.
pub const PAIRING_WINDOW_S: std::ops::RangeInclusive<u16> = 1..=600;
pub const PAIRING_WINDOW_DEFAULT_S: u16 = 60;
/// The longest sampling period of the ambient RSSI, in milliseconds.
pub const RSSI_PERIOD_MAX_MS: u32 = 60_000;

/// How long a client waits for an answer: longer than the bridge waits for the dongle (8 s), so what
/// it reports is how the request ended, not that it had not yet.
pub const ANSWER_WITHIN: Duration = Duration::from_secs(10);

/// An operation with its parameters: the `op` and the `params` of a request on `gateway/cmd`. An `addr`
/// that names a registered node takes its address or its name.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(
    tag = "op",
    content = "params",
    rename_all = "snake_case",
    deny_unknown_fields
)]
pub enum Request {
    /// The gateway's network: its address, band and channel.
    Describe,
    /// Restart the dongle by its reset line.
    Reboot,
    /// How often the dongle samples the ambient RSSI until it restarts (`0`: not at all).
    RssiConfig {
        period_ms: u32,
    },
    /// The registry.
    NodeList,
    /// Register a node with a key that is on it already.
    NodeAdd(NodeCredentials),
    NodeRename {
        addr: String,
        name: String,
    },
    NodeRemove {
        addr: String,
    },
    /// The key of a node, in clear, with what has to travel with it.
    NodeKeyReveal {
        addr: String,
    },
    /// A new key for a node, agreed on over the air.
    NodeKeyRenew {
        addr: String,
    },
    /// Open the window in which nodes may pair over the air; answered when it ends.
    PairingOpen {
        /// Seconds ([`PAIRING_WINDOW_S`]; 60 if absent).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        window: Option<u16>,
    },
    PairingCancel,
    /// What the dongle holds for the nodes.
    QueueList {
        /// One node's; absent: all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        addr: Option<String>,
    },
    /// Take commands for a node out of the queue.
    QueueDrop {
        addr: String,
        /// One of them; absent: all, those that wait in the bridge too.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        r#ref: Option<NonZeroU16>,
    },
}

/// Every operation, in the order of docs/cli/mqtt-api.md.
pub const OPS: [&str; 13] = [
    "describe",
    "reboot",
    "rssi_config",
    "node_list",
    "node_add",
    "node_rename",
    "node_remove",
    "node_key_reveal",
    "node_key_renew",
    "pairing_open",
    "pairing_cancel",
    "queue_list",
    "queue_drop",
];

impl Request {
    /// The request that `op` and `params` of a message name. `params` that are absent, `null` or `{}`
    /// are the same: none.
    pub fn parse(op: &str, params: &Value) -> Result<Self, Error> {
        if !OPS.contains(&op) {
            return Err(Error::new(ErrorCode::UnknownOp, format!("unknown op \"{op}\"")));
        }
        let none = params.is_null() || params.as_object().is_some_and(|p| p.is_empty());
        let with = |params: &Value| serde_json::from_value(json!({ "op": op, "params": params }));
        let parsed = if none {
            serde_json::from_value(json!({ "op": op })).or_else(|_| with(&json!({})))
        } else {
            with(params)
        };
        parsed.map_err(|e| Error::new(ErrorCode::BadArgument, format!("{op}: {e}")))
    }

    /// `op` and `params` as a message carries them.
    pub fn parts(&self) -> (String, Value) {
        let mut whole = serde_json::to_value(self).unwrap_or_default();
        let op = whole["op"].as_str().unwrap_or_default().to_string();
        (op, whole["params"].take())
    }

    /// How long to wait for its answer, given how long an ordinary one may take.
    pub fn timeout(&self, ordinary: Duration) -> Duration {
        match self {
            // The bridge gives up on it after the window and the slack.
            Self::PairingOpen { window } => {
                let window = window.unwrap_or(PAIRING_WINDOW_DEFAULT_S);
                Duration::from_secs(u64::from(window) + PAIRING_SLACK_S + 5).max(ordinary)
            }
            _ => ordinary,
        }
    }
}

/// What a gateway has to know of a node to talk to it: the parameters of `node_add`, and a line of
/// what `tower nodes export` writes.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct NodeCredentials {
    /// The node's radio address, `0x%08x` (not a name).
    pub addr: String,
    pub key: NodeKey,
    /// Absent: the one it has here, if it is registered already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Absent: `sleeping`, until the node says what it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub class: Option<Class>,
    /// How far the key's counters have come, where it was before: `0` and `0` for a key nobody has
    /// used yet. Both are asked for in so many words, as a moved key without them would repeat its
    /// nonces.
    pub tx_floor: u32,
    pub rx_floor: u32,
}

/// An AES-128 node key. It is written (`serde`) as 32 hex digits, and never in a debug print.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct NodeKey(pub [u8; 16]);

impl NodeKey {
    /// A new one. The computer's random generator is the only source of keys there is: the boards'
    /// own are not cryptographic.
    pub fn mint() -> Result<Self, String> {
        let mut key = [0u8; 16];
        getrandom::fill(&mut key).map_err(|e| format!("no random source for the node key: {e}"))?;
        Ok(Self(key))
    }

    /// The 32 hex digits, for the one who asked to see it.
    pub fn reveal(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        if s.len() != 32 || !s.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        let mut key = [0u8; 16];
        for (i, k) in key.iter_mut().enumerate() {
            *k = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
        }
        Some(Self(key))
    }
}

impl std::fmt::Debug for NodeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NodeKey(<redacted>)")
    }
}

impl Serialize for NodeKey {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.reveal())
    }
}

impl<'de> Deserialize<'de> for NodeKey {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // The text is not repeated in the error, which is logged: it may be a key with a typo.
        let text = String::deserialize(d)?;
        Self::from_hex(&text).ok_or_else(|| serde::de::Error::custom("a key is 32 hex digits"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refused(op: &str, params: Value) -> Error {
        Request::parse(op, &params).unwrap_err()
    }

    #[test]
    fn no_parameters_are_absent_null_or_an_empty_object() {
        for params in [Value::Null, json!({})] {
            assert_eq!(Request::parse("node_list", &params), Ok(Request::NodeList));
            assert_eq!(
                Request::parse("pairing_open", &params),
                Ok(Request::PairingOpen { window: None })
            );
            assert_eq!(
                Request::parse("queue_list", &params),
                Ok(Request::QueueList { addr: None })
            );
        }
        assert_eq!(
            Request::parse("queue_drop", &json!({ "addr": "kitchen", "ref": null })),
            Ok(Request::QueueDrop {
                addr: "kitchen".into(),
                r#ref: None
            })
        );
    }

    /// What is wrong is refused, never read as something else: a string for a number, a number out of
    /// range, a parameter that does not exist (a typo of one that does), a missing one.
    #[test]
    fn wrong_parameters_are_refused() {
        assert_eq!(refused("explode", Value::Null).code, ErrorCode::UnknownOp);
        for (op, params) in [
            ("pairing_open", json!({ "window": "60" })),
            ("pairing_open", json!({ "window": -1 })),
            ("pairing_open", json!({ "windows": 60 })),
            ("rssi_config", Value::Null),
            ("node_rename", json!({ "addr": "0x0000ab12" })),
            ("node_list", json!({ "addr": "0x0000ab12" })),
            ("queue_drop", json!({ "addr": "0x0000ab12", "ref": 65536 })),
            ("queue_drop", json!({ "addr": "0x0000ab12", "ref": 0 })),
            ("node_list", json!([1])),
        ] {
            let error = refused(op, params.clone());
            assert_eq!(error.code, ErrorCode::BadArgument, "{op} {params}");
            assert!(error.message.starts_with(op), "{error}");
        }
    }

    /// A moved key without its counters would repeat nonces, so `node_add` does not take a guess; and no
    /// error repeats the key.
    #[test]
    fn a_node_is_added_with_both_floors_and_a_whole_key() {
        let key = "0123456789abcdef0001020304050607";
        let whole = json!({ "addr": "0x0000ab12", "key": key, "tx_floor": 3073, "rx_floor": 42 });
        let Ok(Request::NodeAdd(node)) = Request::parse("node_add", &whole) else {
            panic!("a whole node_add");
        };
        assert_eq!((node.tx_floor, node.rx_floor), (3073, 42));
        assert_eq!(node.key.reveal(), key);
        assert!(!format!("{node:?}").contains("0123"), "{node:?}");
        for missing in ["tx_floor", "rx_floor", "key", "addr"] {
            let mut params = whole.clone();
            params.as_object_mut().unwrap().remove(missing);
            let error = refused("node_add", params);
            assert!(error.message.contains(missing), "{error}");
        }
        let mut short = whole;
        short["key"] = json!("0123456789abcdef");
        let error = refused("node_add", short);
        assert!(error.message.contains("32 hex digits"), "{error}");
        assert!(!error.message.contains("0123"), "{error}");
    }

    /// Every operation survives the trip over the broker, and the list of their names is whole.
    #[test]
    fn a_request_is_read_as_it_was_written() {
        let addr = || "kitchen".to_string();
        let all = [
            Request::Describe,
            Request::Reboot,
            Request::RssiConfig { period_ms: 0 },
            Request::NodeList,
            Request::NodeAdd(NodeCredentials {
                addr: addr(),
                key: NodeKey([7; 16]),
                name: None,
                class: Some(Class::Listening),
                tx_floor: 0,
                rx_floor: 0,
            }),
            Request::NodeRename {
                addr: addr(),
                name: "hall".into(),
            },
            Request::NodeRemove { addr: addr() },
            Request::NodeKeyReveal { addr: addr() },
            Request::NodeKeyRenew { addr: addr() },
            Request::PairingOpen { window: Some(90) },
            Request::PairingCancel,
            Request::QueueList { addr: None },
            Request::QueueDrop {
                addr: addr(),
                r#ref: NonZeroU16::new(9),
            },
        ];
        let names: Vec<String> = all.iter().map(|r| r.parts().0).collect();
        assert_eq!(names, OPS);
        for request in all {
            let (op, params) = request.parts();
            assert_eq!(Request::parse(&op, &params), Ok(request));
        }
    }

    #[test]
    fn a_pairing_window_is_waited_out() {
        let ordinary = ANSWER_WITHIN;
        let pairing = |window| Request::PairingOpen { window }.timeout(ordinary);
        assert_eq!(pairing(Some(60)), Duration::from_secs(80));
        assert_eq!(pairing(None), Duration::from_secs(80));
        assert_eq!(Request::NodeList.timeout(ordinary), ordinary);
    }
}
