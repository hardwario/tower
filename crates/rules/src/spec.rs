//! The rule data: what the app edits and `rules.json` holds. serde, snake_case, internally
//! tagged enums (`{"kind": "crosses", ...}`). Nodes are referenced by address only (names change,
//! addresses do not); a grouped property is one string (`temperature/climate`). Validation
//! against the property tables lives in the service, which has them.

use serde::{Deserialize, Serialize};

/// A rule's id: `r-` and 8 hex digits, minted by the service; stable across renames.
pub type RuleId = String;

/// One rule: when its trigger fires and every condition holds, its actions run in order.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RuleSpec {
    pub id: RuleId,
    pub name: String,
    pub enabled: bool,
    pub when: Trigger,
    /// All must hold (AND); an OR is two rules.
    #[serde(default)]
    pub only_if: Vec<Condition>,
    pub then: Vec<Action>,
    /// 0 = none; per rule, on the engine's clock.
    #[serde(default)]
    pub cooldown_ms: u64,
    /// What a trigger does while `then` is still waiting.
    #[serde(default)]
    pub retrigger: Retrigger,
}

/// A property of a node: `{"addr": "0x0000ab12", "prop": "temperature/climate"}`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PropRef {
    #[serde(with = "hex_addr")]
    pub addr: u32,
    pub prop: String,
}

/// A property value in its MQTT form; an enum is its name.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Number(f64),
    Text(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Trigger {
    /// Fires when the value crosses `value` towards `edge`; re-arms past `hysteresis` back.
    Crosses {
        prop: PropRef,
        edge: Edge,
        value: f64,
        hysteresis: f64,
    },
    /// Fires when the value becomes `value`.
    Equals { prop: PropRef, value: Value },
    /// Fires on any change.
    Changes { prop: PropRef },
    /// Fires on an event (of `value`, or any).
    Event { prop: PropRef, value: Option<Value> },
    /// Fires on `n` events within `window_ms`.
    EventsWithin {
        prop: PropRef,
        value: Option<Value>,
        n: u32,
        window_ms: u64,
        count: Count,
    },
    /// Fires once `cond` has held for `duration_ms`.
    LastsLongerThan { cond: StateCond, duration_ms: u64 },
    /// Fires at a time of day on the allowed weekdays (bit 0 = Monday).
    Schedule { at: TimeOfDay, weekdays: u8 },
    /// Fires every `interval_ms`.
    Every { interval_ms: u64 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Edge {
    Above,
    Below,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Count {
    AtLeast,
    Exactly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeOfDay {
    pub hour: u8,
    pub minute: u8,
}

/// A comparison of a property's current value.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct StateCond {
    pub prop: PropRef,
    pub op: Cmp,
    pub value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Condition {
    PropertyIs(StateCond),
    /// `from` later than `to` wraps midnight.
    TimeWindow {
        from: TimeOfDay,
        to: TimeOfDay,
        weekdays: u8,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Set {
        prop: PropRef,
        value: SetValue,
    },
    Wait {
        ms: u64,
    },
    /// Templates, rendered by the service.
    Notify {
        title: String,
        body: String,
    },
    Webhook(WebhookSpec),
    Log {
        message: String,
    },
}

/// What a `Set` writes: a value, or one derived from the current one (`Toggle` a Bool, `Next`
/// in a list, from its first when the current value is not in it, `Step` a Number).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SetValue {
    Value(Value),
    Toggle,
    Next(Vec<Value>),
    Step(f64),
}

/// An HTTP request a rule sends (its body a template, rendered by the service).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WebhookSpec {
    pub url: String,
    pub method: Method,
    #[serde(default)]
    pub headers: Vec<(String, String)>,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub content_type: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Get,
    Post,
    Put,
}

/// A trigger while `then` still waits (after a `Wait`): `Restart` runs it again from the start
/// (the hall light: new motion restarts the five minutes), `Ignore` drops the trigger.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Retrigger {
    #[default]
    Restart,
    Ignore,
}

/// A node address as the MQTT API writes it: `0x` and 8 hex digits.
mod hex_addr {
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(addr: &u32, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&format!("0x{addr:08x}"))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
        let text = String::deserialize(d)?;
        text.strip_prefix("0x")
            .and_then(|hex| u32::from_str_radix(hex, 16).ok())
            .ok_or_else(|| D::Error::custom(format!("not a node address (0x0000ab12): {text}")))
    }
}
