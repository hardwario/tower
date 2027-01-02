//! The rules at work: `rules.json`, what can be a rule in this network, and the log of what they did. The
//! engine is `tower_rules`; the hub thread runs it, as it hears everything the nodes say and sends what is
//! set.

use std::collections::BTreeMap;
use std::path::Path;

use serde::Serialize;
use tower_mqtt::payload;
use tower_protocol::props::{Access, Prop, Type};
use tower_rules::{
    Action, Clock, Comparison, Condition, Days, Ended, NewValue, Op, PropRef, RuleId, Trigger,
};
/// What a rule is.
pub use tower_rules::{Rule, Value};

use crate::error::Error;
use crate::files;
use crate::lines::Line;
use crate::property;
use crate::state::NodeState;

/// A line of the log of what the rules did.
pub type RuleLine = Line<RuleSaid>;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RuleSaid {
    /// As it was then: it may be another one by now, or none.
    pub rule: Rule,
    #[serde(flatten)]
    pub what: RuleNews,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "what", rename_all = "snake_case")]
pub enum RuleNews {
    /// What it waits for came.
    Started(Ended),
    Set {
        #[serde(flatten)]
        prop: PropRef,
        value: Value,
    },
    /// Not sent, or refused, or the node did not take it.
    NotSet {
        #[serde(flatten)]
        prop: PropRef,
        error: Error,
    },
    /// The user is to be told: this, or with an empty text what happened.
    Notify {
        text: String,
        /// What the value that started the rule was then.
        #[serde(skip_serializing_if = "Option::is_none")]
        value: Option<Value>,
    },
}

/// The list of the file `rules.json`.
const LIST: &str = "rules";

/// The rules of the file.
pub(crate) fn load(path: &Path) -> Vec<Rule> {
    files::load_list(path, LIST)
}

pub(crate) fn save(path: &Path, rules: &[Rule]) -> Result<(), Error> {
    files::save_list(path, LIST, rules)
}

/// A new rule's id.
pub(crate) fn new_id() -> RuleId {
    let mut bytes = [0u8; 4];
    let _ = getrandom::fill(&mut bytes);
    format!("r-{:08x}", u32::from_be_bytes(bytes))
}

/// What time it is here.
pub(crate) fn clock() -> Clock {
    use chrono::{Datelike as _, Timelike as _};
    let now = chrono::Local::now();
    Clock {
        unix_ms: now.timestamp_millis().try_into().unwrap_or(0),
        weekday: now.weekday().num_days_from_monday() as u8,
        second: now.num_seconds_from_midnight(),
    }
}

/// Whether the nodes have what the rule is about, and take what it sets. One that is turned off may wait for
/// a node that is not there.
pub(crate) fn check(rule: &Rule, nodes: &BTreeMap<u32, NodeState>) -> Result<(), Error> {
    if !rule.enabled {
        return Ok(());
    }
    let node = |addr: u32| nodes.get(&addr).map(|n| &n.node);
    let find = |p: &PropRef| property::find(node(p.addr), p.addr, &p.prop);
    let fits = |prop: &Prop, value: &Value| {
        property::parse_value(prop, &json(value)).map_err(Error::BadValue)?;
        Ok(())
    };
    let some_day = |days: Days| match days.0 & Days::ALL.0 {
        0 => Err(Error::Invalid("on one day of the week at least".into())),
        _ => Ok(()),
    };
    let compares = |is: &Comparison| {
        let prop = find(&is.prop)?;
        match (is.op, prop.ty, &is.value) {
            (_, _, value) if prop.access == Access::Event => Err(Error::Invalid(format!(
                "'{}' happens, it has no value to compare with {value:?}",
                prop.name
            ))),
            (Op::Is | Op::IsNot, _, value) => fits(prop, value),
            (_, Type::Number { .. }, Value::Number(n)) if n.is_finite() => Ok(()),
            _ => Err(Error::Invalid(format!("'{}' is no number to compare", prop.name))),
        }
    };
    match &rule.when {
        Trigger::Event { prop, value, .. } => {
            let prop = find(prop)?;
            if prop.access != Access::Event {
                return Err(Error::Invalid(format!(
                    "'{}' is a value, not an event",
                    prop.name
                )));
            }
            value.as_ref().map_or(Ok(()), |value| fits(prop, value))?;
        }
        Trigger::Becomes { is, .. } => compares(is)?,
        Trigger::Changes { prop } => drop(find(prop)?),
        Trigger::Silent { addr } => drop(node(*addr).ok_or(Error::UnknownNode(*addr))?),
        Trigger::Time { days, .. } => some_day(*days)?,
    }
    for condition in &rule.only_if {
        match condition {
            Condition::Value(is) => compares(is)?,
            Condition::Time { days, .. } => some_day(*days)?,
        }
    }
    if rule.then.iter().all(|a| matches!(a, Action::Wait { .. })) {
        return Err(Error::Invalid("a rule does something at least".into()));
    }
    for action in &rule.then {
        let Action::Set { prop, to } = action else {
            continue;
        };
        let steps = matches!(to, NewValue::Toggle | NewValue::Add(_));
        if steps && rule.pause_ms == 0 && matches!(&rule.when, Trigger::Changes { prop: p } if p == prop) {
            return Err(Error::RuleStartsItself);
        }
        let prop = find(prop)?;
        property::settable(prop).map_err(|why| Error::NotSettable {
            property: prop.name,
            why,
        })?;
        match (to, prop.ty) {
            (NewValue::Value(value), _) => fits(prop, value)?,
            (NewValue::Toggle, Type::Bool) | (NewValue::Add(_), Type::Number { .. }) => {}
            _ => {
                return Err(Error::Invalid(format!(
                    "'{}' cannot be changed that way",
                    prop.name
                )));
            }
        }
    }
    Ok(())
}

/// `value` as the property can have it: a number that a rule raised past the end of the scale is its end.
pub(crate) fn within(node: Option<&payload::Node>, prop: &PropRef, value: &Value) -> serde_json::Value {
    let value = match (property::find(node, prop.addr, &prop.prop), value) {
        (Ok(prop), Value::Number(n)) => match prop.ty {
            Type::Number {
                min, max, decimals, ..
            } => {
                let scale = 10f64.powi(decimals.into());
                Value::Number(n.clamp(f64::from(min) / scale, f64::from(max) / scale))
            }
            _ => value.clone(),
        },
        _ => value.clone(),
    };
    json(&value)
}

fn json(value: &Value) -> serde_json::Value {
    serde_json::to_value(value).unwrap_or_default()
}

/// A value of the MQTT API; `None` for what none of them is.
pub(crate) fn value(json: &serde_json::Value) -> Option<Value> {
    serde_json::from_value(json.clone()).ok()
}
