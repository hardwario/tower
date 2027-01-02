//! What a rule is, as data: what the app edits and `rules.json` holds. serde, snake_case, tagged enums
//! (`{"kind": "becomes", ...}`). A node is meant by its address (names change, addresses do not), a property
//! by its name in the MQTT API (`temperature/climate`). Whether the node has the property, and takes the
//! value, is known where the property tables are: in the service.

use serde::de::Error as _;
use serde::{Deserialize, Deserializer, Serialize};

/// A rule's id: `r-` and 8 hex digits, made by the service.
pub type RuleId = String;

/// One rule: when `when` comes and every condition of `only_if` holds, `then` is done, step by step.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Rule {
    #[serde(default)]
    pub id: RuleId,
    /// Empty: the app says what the rule does in its place.
    #[serde(default)]
    pub name: String,
    pub enabled: bool,
    pub when: Trigger,
    /// All must hold; for "one of them" there are two rules.
    #[serde(default)]
    pub only_if: Vec<Condition>,
    pub then: Vec<Action>,
    /// What comes sooner than this after the last run is left out; 0: nothing is.
    #[serde(default)]
    pub pause_ms: u64,
}

/// A property of a node: `{"addr": "0x0000ab12", "prop": "temperature/climate"}`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct PropRef {
    #[serde(with = "hex_addr")]
    pub addr: u32,
    pub prop: String,
}

/// A value as the MQTT API has it; one of an enumeration is its name.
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
    /// Something happened at a node: `value`, or whatever (`null`). With `times` above 1, that many of them
    /// `within_ms`: two clicks in a second, motion five times in a minute.
    Event {
        #[serde(flatten)]
        prop: PropRef,
        value: Option<Value>,
        #[serde(default = "once")]
        times: u32,
        #[serde(default)]
        within_ms: u64,
    },
    /// A value became so, and for `for_ms` it stayed so. A number has to go `slack` back before it can become
    /// so again, or a temperature that wavers around 26 °C would say so each time.
    Becomes {
        #[serde(flatten)]
        is: Comparison,
        #[serde(default)]
        slack: f64,
        #[serde(default)]
        for_ms: u64,
    },
    /// A value changed, whatever it is now.
    Changes {
        #[serde(flatten)]
        prop: PropRef,
    },
    /// Nothing came from a node for so long that something is wrong with it (`payload::Health::Lost`).
    Silent {
        #[serde(with = "hex_addr")]
        addr: u32,
    },
    /// A time of day, on some days of the week.
    Time { at: TimeOfDay, days: Days },
}

fn once() -> u32 {
    1
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeOfDay {
    #[serde(deserialize_with = "up_to::<23, _>")]
    pub hour: u8,
    #[serde(deserialize_with = "up_to::<59, _>")]
    pub minute: u8,
}

fn up_to<'de, const MAX: u8, D: Deserializer<'de>>(d: D) -> Result<u8, D::Error> {
    let n = u8::deserialize(d)?;
    if n <= MAX {
        Ok(n)
    } else {
        Err(D::Error::custom(format!(
            "no time of day: {n} is more than {MAX}"
        )))
    }
}

/// Days of the week: bit 0 is Monday.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Days(pub u8);

impl Days {
    pub const ALL: Self = Self(0x7f);

    /// Whether the day `weekday` (0: Monday) is one of them.
    pub fn has(self, weekday: u8) -> bool {
        self.0 & (1 << (weekday % 7)) != 0
    }
}

/// A property's value against another.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Comparison {
    #[serde(flatten)]
    pub prop: PropRef,
    pub op: Op,
    pub value: Value,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Op {
    Is,
    IsNot,
    Above,
    Below,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Condition {
    Value(Comparison),
    /// Between two times of day; over midnight when `from` is the later one, and the day is the one it began
    /// on. From a time to the same time is the whole day.
    Time {
        from: TimeOfDay,
        to: TimeOfDay,
        days: Days,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Action {
    Set {
        #[serde(flatten)]
        prop: PropRef,
        to: NewValue,
    },
    /// What follows is done this much later. The same rule, started again meanwhile, begins from the start:
    /// "on, wait five minutes, off" keeps the light on for five minutes after the last motion.
    Wait { ms: u64 },
    /// Tell the user. An empty text: the app says what happened.
    Notify {
        #[serde(default)]
        text: String,
    },
}

/// What a property is set to: a value, or one made of what it is now.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewValue {
    Value(Value),
    /// What is on goes off, what is off goes on.
    Toggle,
    /// So much more, or less.
    Add(f64),
}

/// A node's address as the MQTT API writes it: `0x` and 8 hex digits.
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
