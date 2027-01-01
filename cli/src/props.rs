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
        Access::Param | Access::LocalParam => 3,
    };
    let common = |p: &Prop| props::COMMON.iter().any(|c| c.id == p.id);
    let mut all: Vec<_> = table.props.iter().map(|p| (common(p), p)).collect();
    // The room's temperature leads: it is what the node table shows, too.
    all.sort_by_key(|&(whose, p)| (rank(p), p.name != "temperature/climate", whose));
    all.into_iter().map(|(_, p)| p)
}

/// `temperature/climate` in words: `Temperature, climate`; `report-period`: `Report period`.
pub(crate) fn label(name: &str) -> String {
    let words = |s: &str| {
        s.split('-')
            .map(|w| match w {
                "co2" => "CO2",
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

/// The value as text, without its unit: `21.5`, `on`, `auto`.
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

/// The value the way it is typed to set it: `21.5`, `on`, `0x00ff00` for a colour.
pub(crate) fn typed(prop: Option<&Prop>, json: &serde_json::Value) -> String {
    match json.as_u64() {
        Some(rgb) if prop.is_some_and(is_color) => format!("0x{rgb:06x}"),
        _ => plain(json),
    }
}

/// The value as a line of text shows it, with its unit: `21.5 °C`, `on`, `0x00ff00`.
pub(crate) fn text(prop: Option<&Prop>, json: &serde_json::Value) -> String {
    match unit(prop) {
        "" => typed(prop, json),
        unit => format!("{} {unit}", typed(prop, json)),
    }
}

/// Whether the property is a colour: a number, but written `0xRRGGBB`. By its name and its range: an app of
/// one's own may call something else so.
pub(crate) fn is_color(prop: &Prop) -> bool {
    prop.name == "color"
        && matches!(
            prop.ty,
            Type::Number {
                min: 0,
                max: 0xFF_FFFF,
                decimals: 0,
                ..
            }
        )
}

/// A value as a person types it, as the wire has it; `None` for what the property does not take. A
/// colour is `0xRRGGBB`, `#RRGGBB` or `RRGGBB`, always with its six digits: `0xff80` is one that was
/// not finished, and another colour. A number may have a decimal comma.
pub(crate) fn parse(prop: &Prop, text: &str) -> Option<i32> {
    let text = text.trim();
    if is_color(prop) {
        let bare = ["0x", "0X", "#"].iter().find_map(|p| text.strip_prefix(p));
        let digits = bare.unwrap_or(text);
        let whole = digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_hexdigit());
        return i32::from_str_radix(digits, 16).ok().filter(|_| whole);
    }
    let text = match prop.ty {
        Type::Number { .. } => text.replacen(',', ".", 1),
        _ => text.to_string(),
    };
    payload::parse_set(&prop.ty, text.as_bytes()).ok()
}

/// What a property takes: `0xRRGGBB` for a colour, else its [`range`].
pub(crate) fn takes(prop: &Prop) -> String {
    if is_color(prop) {
        "0xRRGGBB or #RRGGBB".into()
    } else {
        range(&prop.ty)
    }
}

/// A value of the type written out: `5 to 86400 s, whole`.
pub(crate) fn range(ty: &Type) -> String {
    match *ty {
        Type::Number {
            min,
            max,
            decimals,
            unit,
        } => {
            let text = |v: i32| {
                let mut s = ty.display(v).to_string();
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
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_read_as_words() {
        for (name, words) in [
            ("temperature/climate", "Temperature, climate"),
            ("report-period", "Report period"),
            ("co2", "CO2"),
            ("co2-delta", "CO2 delta"),
            ("temperature/co2", "Temperature, CO2"),
            ("led", "LED"),
        ] {
            assert_eq!(label(name), words);
        }
    }

    #[test]
    fn values_are_taken_as_people_type_them() {
        let prop = |kind, name| Table::standard_named(kind).unwrap().prop_named(name).unwrap();
        let color = prop("control", "color");
        for text in ["0xff8000", "0XFF8000", "#ff8000", "FF8000", " ff8000 "] {
            assert_eq!(parse(color, text), Some(0xff8000), "{text}");
        }
        // Not finished, too long, a sign that `from_str_radix` would take, a name.
        for text in [
            "0xff80",
            "#f80",
            "0xff80000",
            "+f8000",
            "16744448",
            "red",
            "#",
            "",
        ] {
            assert_eq!(parse(color, text), None, "{text}");
        }
        // Something else that an app of one's own calls so.
        let names = Prop {
            ty: Type::Enum(&["red", "green"]),
            ..*color
        };
        assert_eq!(parse(&names, "green"), Some(1));
        let delta = prop("climate", "report-delta");
        assert_eq!(parse(delta, "0,5"), parse(delta, "0.5"));
        assert!(parse(delta, "0.5").is_some());
        assert_eq!(parse(delta, "0,5,1"), None);
        assert_eq!(parse(prop("climate", "led"), "on"), Some(1));
        assert_eq!(parse(prop("climate", "led"), "o,n"), None);
        // What is shown is taken back.
        for (prop, value) in [(color, 0x00ff00.into()), (delta, 0.5.into())] {
            assert!(parse(prop, &typed(Some(prop), &value)).is_some(), "{}", prop.name);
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
                assert!(!range(&p.ty).is_empty());
            }
            let first_setting = ordered(table)
                .position(|p| matches!(p.access, Access::Param | Access::LocalParam))
                .unwrap();
            assert!(
                ordered(table)
                    .skip(first_setting)
                    .all(|p| matches!(p.access, Access::Param | Access::LocalParam))
            );
        }
    }
}
