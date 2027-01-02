//! What a node reports and takes, in words: the names, the values, their units and ranges, and the
//! order they are read in. For the gateway's screen (`gateway::tui`) and `tower nodes values` /
//! `set` (`client::values`); the tables are the nodes' own (`tower_mqtt::tables`), so a property
//! added there, or an app that is none of ours, reads here by itself.

use tower_mqtt::payload;
use tower_protocol::props::{self, Access, Prop, Type};
use tower_protocol::table::Table;

/// The table's properties in reading order: what the node is for first (its own states and controls),
/// then the common states, then the events, then the settings.
pub(crate) fn ordered(table: &'static Table) -> impl Iterator<Item = &'static Prop> {
    let rank = |p: &Prop| match p.access {
        Access::Control => 0,
        Access::State => 1,
        Access::Event => 2,
        Access::Setting { .. } | Access::LocalSetting { .. } => 3,
    };
    let common = |p: &Prop| props::COMMON.iter().any(|c| c.id == p.id);
    let mut all: Vec<_> = table.props.iter().map(|p| (common(p), p)).collect();
    // The room's temperature leads: it is what the node table shows, too.
    all.sort_by_key(|&(whose, p)| (rank(p), p.name != "temperature/climate", whose));
    all.into_iter().map(|(_, p)| p)
}

/// `temperature/climate` in words: `Temperature, climate`; `sample-period`: `Sample period`.
pub(crate) fn label(name: &str) -> String {
    let words = |s: &str| {
        s.split('-')
            .map(|w| match w {
                "co2" => "CO2",
                "tvoc" => "TVOC",
                "led" => "LED",
                w => w,
            })
            .collect::<Vec<_>>()
            .join(" ")
    };
    let text = name.split('/').map(words).collect::<Vec<_>>().join(", ");
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The value as text, without its unit, as it is typed to set it: `21.5`, `on`, `auto`, `#00ff00`.
pub(crate) fn plain(json: &serde_json::Value) -> String {
    match json {
        serde_json::Value::Bool(b) => (if *b { "on" } else { "off" }).into(),
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The unit of a property's numbers, `""` without one.
pub(crate) fn unit(prop: Option<&Prop>) -> &'static str {
    match prop.map(|p| p.ty) {
        Some(Type::Number { unit, .. }) => unit,
        _ => "",
    }
}

/// The value as a line of text shows it, with its unit: `21.5 °C`, `on`, `#00ff00`.
pub(crate) fn text(prop: Option<&Prop>, json: &serde_json::Value) -> String {
    match unit(prop) {
        "" => plain(json),
        unit => format!("{} {unit}", plain(json)),
    }
}

/// A value as a person types it, as the wire has it; `None` for what the property does not take. A
/// colour is `#RRGGBB` or `RRGGBB`, always with its six digits; a number may have a decimal comma.
pub(crate) fn parse(prop: &Prop, text: &str) -> Option<i32> {
    let text = text.trim();
    let text = match prop.ty {
        Type::Number { .. } => text.replacen(',', ".", 1),
        _ => text.to_string(),
    };
    payload::parse_set(&prop.ty, text.as_bytes()).ok()
}

/// What a property takes, written out: `5 to 86400 s, whole`.
pub(crate) fn takes(prop: &Prop) -> String {
    match prop.ty {
        Type::Number {
            min,
            max,
            decimals,
            unit,
        } => {
            let text = |v: i32| {
                let mut s = prop.ty.display(v).to_string();
                if s.contains('.') {
                    s = s.trim_end_matches('0').trim_end_matches('.').to_string();
                }
                s
            };
            let fraction = match decimals {
                0 => ", whole".to_string(),
                1 => ", one decimal".to_string(),
                n => format!(", up to {n} decimals"),
            };
            let unit = if unit.is_empty() {
                String::new()
            } else {
                format!(" {unit}")
            };
            format!("{} to {}{unit}{fraction}", text(min), text(max))
        }
        Type::Bool => "on or off".into(),
        Type::Enum(names) => names.join(", "),
        Type::Color => "#RRGGBB".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_read_as_words() {
        for (name, words) in [
            ("temperature/climate", "Temperature, climate"),
            ("sample-period", "Sample period"),
            ("co2", "CO2"),
            ("co2-delta", "CO2 delta"),
            ("tvoc", "TVOC"),
            ("temperature/co2", "Temperature, CO2"),
            ("led", "LED"),
        ] {
            assert_eq!(label(name), words);
        }
    }

    #[test]
    fn values_are_taken_as_people_type_them() {
        let prop = |kind, name| Table::standard_named(kind).unwrap().prop_named(name).unwrap();
        let color = prop("actuator", "strip-color");
        for text in ["#ff8000", "#FF8000", "FF8000", " ff8000 "] {
            assert_eq!(parse(color, text), Some(0xff8000), "{text}");
        }
        // Not finished, too long, a sign that `from_str_radix` would take, a name.
        for text in [
            "0xff8000", "#f80", "#ff80000", "+f8000", "16744448", "red", "#", "",
        ] {
            assert_eq!(parse(color, text), None, "{text}");
        }
        // Something else that an app of one's own calls so.
        let names = Prop {
            ty: Type::Enum(&["red", "green"]),
            ..*color
        };
        assert_eq!(parse(&names, "green"), Some(1));
        let delta = prop("climate", "temperature-delta");
        assert_eq!(parse(delta, "0,5"), parse(delta, "0.5"));
        assert!(parse(delta, "0.5").is_some());
        assert_eq!(parse(delta, "0,5,1"), None);
        assert_eq!(parse(prop("climate", "led"), "on"), Some(1));
        assert_eq!(parse(prop("climate", "led"), "o,n"), None);
        // What is shown is taken back.
        for (prop, value) in [(color, "#00ff00".into()), (delta, 0.5.into())] {
            assert!(parse(prop, &plain(&value)).is_some(), "{}", prop.name);
        }
    }

    /// Every property of every kind has a label and a range that reads, none is lost by the
    /// order, and what the node measures comes before its settings.
    #[test]
    fn every_property_is_listed_once() {
        for table in Table::standard() {
            let listed: Vec<&str> = ordered(table).map(|p| p.name).collect();
            assert_eq!(listed.len(), table.props.len(), "{}", table.name);
            for p in table.props {
                assert_eq!(listed.iter().filter(|n| **n == p.name).count(), 1, "{}", p.name);
                assert!(!takes(p).is_empty());
            }
            let first_setting = ordered(table).position(|p| p.access.is_setting()).unwrap();
            assert!(ordered(table).skip(first_setting).all(|p| p.access.is_setting()));
        }
    }
}
