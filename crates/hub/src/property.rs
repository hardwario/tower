//! A property set (`nodes/{addr}/set/{prop}`, docs/cli/mqtt-api.md): what can be set, a value
//! read as the property's type has it, and the report that confirms the set. The set itself is a
//! call of the handle ([`ServiceHandle::set_property`](crate::ServiceHandle::set_property)),
//! which checks it here, publishes it and watches the MQTT feed for the node's report.

use std::time::Duration;

use serde::Serialize;
use serde_json::Value;
use tower_mqtt::payload;
use tower_protocol::props::{Access, Prop, Type};

use crate::error::Error;

/// How long a set of a listening node waits for its report unless told otherwise: it takes the
/// set at once.
pub const LISTENING_WAIT: Duration = Duration::from_secs(5);

/// What became of a set ([`ServiceHandle::set_property`](crate::ServiceHandle::set_property)).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SetOutcome {
    /// The value sent, as the property's type has it (`true`, `21.5`, `"auto"`).
    pub value: Value,
    /// The node reported the value after the set. `false` when the wait ran out first: a
    /// sleeping node takes a set only after its next uplink, and its report then confirms it.
    pub confirmed: bool,
}

/// Why a property cannot be set over the radio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotSettable {
    /// A setting changed over the node's USB console only (changing it over the radio could cut
    /// the link).
    ConsoleOnly,
    /// Measured by the node, or an event: it is reported, never set.
    Measured,
}

impl std::fmt::Display for NotSettable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::ConsoleOnly => {
                "set over the node's USB console only (changing it over the radio could cut the link)"
            }
            Self::Measured => "measured by the node, it cannot be set",
        })
    }
}

/// Whether a property can be set over the radio ([`Access::settable_over_radio`], the bridge's
/// rule too), and why not.
pub fn settable(prop: &Prop) -> Result<(), NotSettable> {
    match prop.access {
        access if access.settable_over_radio() => Ok(()),
        Access::LocalSetting { .. } => Err(NotSettable::ConsoleOnly),
        _ => Err(NotSettable::Measured),
    }
}

/// A set that passed every check, ready to publish.
#[derive(Debug)]
pub(crate) struct CheckedSet {
    pub prop: &'static Prop,
    /// The value on the wire, as the property table has it (`215` for `21.5` with one decimal).
    pub wire: i32,
    /// How long to wait for the report unless the caller says: the node's class.
    pub wait: Duration,
}

/// The property `property` of `node` (its registry row, `None` when the gateway has no node `addr`).
pub(crate) fn find(node: Option<&payload::Node>, addr: u32, property: &str) -> Result<&'static Prop, Error> {
    let node = node.ok_or(Error::UnknownNode(addr))?;
    let table = node.known_table().ok_or(Error::KindUnknown(addr))?;
    table.prop_named(property).ok_or_else(|| Error::NoSuchProperty {
        kind: table.name,
        property: property.to_string(),
    })
}

/// Check a set of `property` of `node` (its registry row, `None` when the gateway has no node
/// `addr`) to `raw`, as the bridge would check it: a node whose table is known, a property in that
/// table that can be set, a value it takes, and the bridge's serial link to the dongle up (it
/// refuses a set otherwise, which would then never be confirmed).
pub(crate) fn check(
    node: Option<&payload::Node>,
    status: Option<&payload::Status>,
    addr: u32,
    property: &str,
    raw: &Value,
) -> Result<CheckedSet, Error> {
    let prop = find(node, addr, property)?;
    settable(prop).map_err(|why| Error::NotSettable {
        property: prop.name,
        why,
    })?;
    let wire = parse_value(prop, raw).map_err(Error::BadValue)?;
    if status.is_some_and(|s| s.state != payload::GatewayState::Online) {
        return Err(Error::SerialDown);
    }
    let wait = match node.map(|n| n.class) {
        Some(payload::Class::Listening) => LISTENING_WAIT,
        _ => Duration::ZERO,
    };
    Ok(CheckedSet { prop, wire, wait })
}

impl CheckedSet {
    /// The value as JSON, as the bridge publishes the property's state: what goes on `set/` and
    /// what the outcome says.
    pub(crate) fn value(&self) -> Value {
        payload::prop_value(&self.prop.ty, self.wire)
    }

    pub(crate) fn outcome(&self, confirmed: bool) -> SetOutcome {
        SetOutcome {
            value: self.value(),
            confirmed,
        }
    }

    /// Whether a report of the property (the payload of its topic) gives the value set.
    pub(crate) fn confirmed_by(&self, report: &str) -> bool {
        serde_json::from_str::<payload::State>(report).is_ok_and(|state| {
            payload::parse_set(&self.prop.ty, state.value.to_string().as_bytes()) == Ok(self.wire)
        })
    }
}

/// A set's value as the protocol's parser takes it ([`Type::parse`]), with what a person types
/// made to fit first: a boolean also from `0` and `1`, a number also with its unit (`"22 °C"`)
/// and rounded to the property's decimals, an enum's name in any case, a text in quotes without
/// them (`"\"turbo\""`, as a client may send it). The wire value, or why not (for people, a text
/// shown as it was typed).
pub(crate) fn parse_value(p: &Prop, raw: &Value) -> Result<i32, String> {
    let given = match raw {
        Value::Bool(b) => (if *b { "on" } else { "off" }).to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => {
            let s = s.trim();
            s.strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .unwrap_or(s)
                .trim()
                .to_string()
        }
        _ => String::new(),
    };
    let raw = match raw {
        Value::String(s) => format!("'{s}'"),
        other => other.to_string(),
    };
    let text = match p.ty {
        // Rounded to the decimals the property has (`21.53` is `21.5`), so the range is checked
        // on the value sent; anything else goes to the parser as given.
        Type::Number { decimals, unit, .. } => {
            let number = given.strip_suffix(unit).unwrap_or(&given).trim();
            match number.parse::<f64>() {
                Ok(x) if x.is_finite() => format!("{:.*}", usize::from(decimals), x),
                _ => number.to_string(),
            }
        }
        Type::Enum(names) => names
            .iter()
            .find(|n| n.eq_ignore_ascii_case(&given))
            .map_or(given.clone(), |n| n.to_string()),
        Type::Bool | Type::Color => given.to_ascii_lowercase(),
    };
    p.ty.parse(&text).ok_or_else(|| match p.ty {
        Type::Bool => format!("'{}' is true or false, not {raw}", p.name),
        Type::Number {
            min,
            max,
            decimals,
            unit,
        } => {
            // A number the range refuses, or no number at all.
            let unbounded = Type::Number {
                min: i32::MIN,
                max: i32::MAX,
                decimals,
                unit,
            };
            if unbounded.parse(&text).is_none() {
                return format!("'{}' is a number, not {raw}", p.name);
            }
            let unit = if unit.is_empty() {
                String::new()
            } else {
                format!(" {unit}")
            };
            let (lo, hi) = (p.ty.display(min), p.ty.display(max));
            format!("'{}' is {lo} to {hi}{unit}, not {raw}", p.name)
        }
        Type::Enum(names) => format!("'{}' is one of {}, not {raw}", p.name, names.join(", ")),
        Type::Color => format!("'{}' is a colour such as #ff8000, not {raw}", p.name),
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tower_mqtt::payload::Class::{Listening, Sleeping};
    use tower_protocol::props;
    use tower_protocol::table::Table;

    use super::*;

    fn prop(kind: &str, name: &str) -> &'static Prop {
        Table::standard_named(kind).unwrap().prop_named(name).unwrap()
    }

    #[test]
    fn what_can_be_set() {
        let table = [
            (prop("actuator", "power-relay"), Ok(())),
            (prop("thermostat", "setpoint"), Ok(())),
            (prop("button", "heartbeat"), Ok(())),
            (prop("button", "temperature/system"), Err(NotSettable::Measured)),
            (prop("button", "button"), Err(NotSettable::Measured)),
        ];
        for (p, rule) in table {
            assert_eq!(settable(p), rule, "{}", p.name);
        }
        // Every console-only setting is refused as such, whichever kind it belongs to.
        let local: Vec<&Prop> = props::KINDS
            .iter()
            .flat_map(|k| k.all())
            .filter(|p| matches!(p.access, Access::LocalSetting { .. }))
            .collect();
        assert!(!local.is_empty());
        for p in local {
            assert_eq!(settable(p), Err(NotSettable::ConsoleOnly), "{}", p.name);
        }
    }

    #[test]
    fn values_are_read_as_the_protocol_reads_them() {
        let relay = prop("actuator", "power-relay");
        let setpoint = prop("thermostat", "setpoint");
        let heartbeat = prop("button", "heartbeat");
        let accel = prop("button", "tilt-sensitivity");
        let color = prop("actuator", "strip-color");
        let table = [
            (relay, json!(true), Some(json!(true))),
            (relay, json!("on"), Some(json!(true))),
            (relay, json!(" OFF "), Some(json!(false))),
            (relay, json!(0), Some(json!(false))),
            (relay, json!(2), None),
            (relay, json!("maybe"), None),
            (setpoint, json!(21.53), Some(json!(21.5))),
            (setpoint, json!("22 °C"), Some(json!(22.0))),
            (setpoint, json!(30.04), Some(json!(30.0))),
            (setpoint, json!(40), None),
            (setpoint, json!("nan"), None),
            (setpoint, json!("warm"), None),
            (heartbeat, json!(600.4), Some(json!(600))),
            (heartbeat, json!(10), None),
            (accel, json!("HIGH"), Some(json!("high"))),
            (accel, json!("loud"), None),
            (accel, json!(1), None),
            (color, json!("#00FF00"), Some(json!("#00ff00"))),
            (color, json!("ff8000"), Some(json!("#ff8000"))),
            (color, json!("orange"), None),
            (color, json!(255), None),
        ];
        for (p, raw, parsed) in table {
            let value = parse_value(p, &raw)
                .ok()
                .map(|wire| payload::prop_value(&p.ty, wire));
            assert_eq!(value, parsed, "{} {raw}", p.name);
        }
        assert_eq!(
            parse_value(setpoint, &json!(40)).unwrap_err(),
            "'setpoint' is 5.0 to 30.0 °C, not 40"
        );
        assert_eq!(
            parse_value(setpoint, &json!("warm")).unwrap_err(),
            "'setpoint' is a number, not 'warm'"
        );
        // A value a client sent in quotes of its own.
        assert_eq!(
            parse_value(setpoint, &json!("\"21\"")),
            parse_value(setpoint, &json!(21))
        );
    }

    fn node(kind: &str, class: payload::Class) -> payload::Node {
        payload::Node {
            addr: "0x00000007".into(),
            name: "n".into(),
            kind: kind.into(),
            table: Table::standard_named(kind).map(|t| tower_mqtt::tables::hex(t.fingerprint)),
            class,
            last_seen: None,
            health: payload::Health::Unknown,
            rssi: None,
            uplinks: 0,
            queued: 0,
            renewing: false,
        }
    }

    #[test]
    fn a_set_is_checked_as_the_bridge_checks_it() {
        let control = node("actuator", Listening);
        let set = check(Some(&control), None, 7, "power-relay", &json!("on")).unwrap();
        assert_eq!((set.value(), set.wait), (json!(true), LISTENING_WAIT));
        let button = node("button", Sleeping);
        assert_eq!(
            check(Some(&button), None, 7, "heartbeat", &json!(600))
                .unwrap()
                .wait,
            Duration::ZERO
        );
        let refused = |node: Option<&payload::Node>, property: &str, raw: Value| {
            check(node, None, 7, property, &raw).unwrap_err().code()
        };
        assert_eq!(refused(None, "power-relay", json!(true)), "unknown_node");
        assert_eq!(
            refused(Some(&node("", Listening)), "power-relay", json!(true)),
            "kind_unknown"
        );
        assert_eq!(refused(Some(&control), "colour", json!(1)), "no_such_property");
        assert_eq!(
            refused(Some(&control), "temperature/system", json!(1)),
            "not_settable"
        );
        assert_eq!(
            refused(Some(&control), "power-relay", json!("maybe")),
            "bad_value"
        );
        let down = payload::Status {
            state: payload::GatewayState::Degraded,
            ..payload::Status::default()
        };
        assert_eq!(
            check(Some(&control), Some(&down), 7, "power-relay", &json!(true)).unwrap_err(),
            Error::SerialDown
        );
    }

    #[test]
    fn a_report_of_the_value_confirms_the_set() {
        let thermostat = node("thermostat", Listening);
        let set = check(Some(&thermostat), None, 7, "setpoint", &json!(21.5)).unwrap();
        assert!(set.confirmed_by(r#"{"value":21.5,"ts":1}"#));
        assert!(!set.confirmed_by(r#"{"value":21.0,"ts":1}"#), "another value");
        assert!(!set.confirmed_by("21.5"), "not a report");
        assert_eq!(
            set.outcome(false),
            SetOutcome {
                value: json!(21.5),
                confirmed: false
            }
        );
    }
}
