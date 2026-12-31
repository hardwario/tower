//! What a node reports, for a reader: the property's name in words, its value with the unit, and
//! which rows the Values pane has. The tables are the bridge's own (`tower_protocol::props`), so
//! a property added there shows here by itself.

use std::collections::VecDeque;
use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use tower_protocol::props::{self, Access, Kind, Prop, Type};

use super::{App, Node};
use crate::ui::{self, theme};

/// The `heartbeat` setting's default (`tower_protocol::props::COMMON`), in seconds.
const HEARTBEAT_DEFAULT: u64 = 900;

/// Whether a node reports as it should, by the same rule as TOWER Playground (`health` in
/// `gui/src/lib/format.ts`): heard within two of its heartbeats, within four, longer ago, never.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Health {
    Good,
    Late,
    Lost,
    Unknown,
}

impl Health {
    /// Its sign, so it can be told without the colour.
    pub(super) fn mark(self) -> &'static str {
        match self {
            Health::Good => "●",
            Health::Late => "◐",
            Health::Lost => "○",
            Health::Unknown => "·",
        }
    }

    pub(super) fn color(self) -> Color {
        let t = theme();
        match self {
            Health::Good => t.good,
            Health::Late => t.warn,
            Health::Lost => t.bad,
            Health::Unknown => t.muted,
        }
    }
}

fn health_of(silent: Option<Duration>, heartbeat: u64) -> Health {
    match silent.map(|s| s.as_secs()) {
        None => Health::Unknown,
        Some(s) if s <= 2 * heartbeat + 60 => Health::Good,
        Some(s) if s <= 4 * heartbeat + 60 => Health::Late,
        Some(_) => Health::Lost,
    }
}

/// One row of the Values pane.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Row {
    /// The property's topic name.
    pub name: String,
    /// Its entry in the kind's table; `None` for a node whose kind is not a standard app.
    pub prop: Option<&'static Prop>,
}

impl Row {
    fn is_setting(&self) -> bool {
        self.prop
            .is_some_and(|p| matches!(p.access, Access::Param | Access::LocalParam))
    }

    /// Whether it can be changed from here.
    pub(super) fn settable(&self) -> bool {
        self.prop.is_some_and(|p| p.access.settable_over_radio())
    }
}

impl App {
    pub(super) fn heartbeat(&self, addr: u32) -> u64 {
        self.reading(addr, "heartbeat")
            .and_then(|r| r.json.as_u64())
            .filter(|h| *h > 0)
            .unwrap_or(HEARTBEAT_DEFAULT)
    }

    pub(super) fn health(&self, node: &Node) -> Health {
        health_of(node.heard.map(|h| h.elapsed()), self.heartbeat(node.addr()))
    }

    /// The selected node's rows, and how many of them come before the settings. What was never
    /// reported is left out (a sensor that is not fitted, an event that has not happened), but
    /// for what can be set: a relay is there before the node said how it stands.
    pub(super) fn rows(&self) -> (Vec<Row>, usize) {
        let Some(node) = self.selected_node() else {
            return (Vec::new(), 0);
        };
        let addr = node.addr();
        let known = |name: &str| self.reading(addr, name).is_some();
        let mut rows: Vec<Row> = match props::kind(&node.view.kind) {
            Some(kind) => ordered(kind)
                .filter(|p| p.access == Access::Control || known(p.name))
                .map(|p| Row {
                    name: p.name.to_string(),
                    prop: Some(p),
                })
                .collect(),
            None => Vec::new(),
        };
        // What the table does not have (the kind is not known): as it came.
        if let Some(readings) = self.readings.get(&addr) {
            for name in readings.keys() {
                if !rows.iter().any(|r| r.name == *name) {
                    rows.push(Row {
                        name: name.clone(),
                        prop: None,
                    });
                }
            }
        }
        rows.sort_by_key(Row::is_setting); // stable: the order within each stays
        let settings = rows.iter().position(Row::is_setting).unwrap_or(rows.len());
        (rows, settings)
    }

    /// Which of `rows` is selected: the first one until another is; none when the selected one is
    /// not there any more (the node runs another app now).
    pub(super) fn value_row(&self, rows: &[Row]) -> Option<usize> {
        match &self.value {
            Some(name) => rows.iter().position(|r| r.name == *name),
            None => (!rows.is_empty()).then_some(0),
        }
    }
}

/// The kind's properties in reading order: what it is for first (its own states and controls),
/// then the common states, then the events, then the settings.
fn ordered(kind: &'static Kind) -> impl Iterator<Item = &'static Prop> {
    let rank = |p: &Prop| match p.access {
        Access::Control => 0,
        Access::State => 1,
        Access::Event => 2,
        Access::Param | Access::LocalParam => 3,
    };
    let own = kind.props.iter().map(|p| (0, p));
    let common = props::COMMON.iter().map(|p| (1, p));
    let mut all: Vec<_> = own.chain(common).collect();
    // The room's temperature leads: it is what the node table shows, too.
    all.sort_by_key(|&(whose, p)| (rank(p), p.name != "temperature/climate", whose));
    all.into_iter().map(|(_, p)| p)
}

/// `temperature/climate` in words: `Temperature, climate`; `report-period`: `Report period`.
pub(super) fn label(name: &str) -> String {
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
pub(super) fn plain(json: &serde_json::Value) -> String {
    match json {
        serde_json::Value::Bool(b) => (if *b { "on" } else { "off" }).into(),
        serde_json::Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// The unit of a property's numbers, `""` without one.
pub(super) fn unit(prop: Option<&Prop>) -> &'static str {
    match prop.map(|p| p.ty) {
        Some(Type::Number { unit, .. }) => unit,
        _ => "",
    }
}

/// A value as the Values pane draws it: a lamp for a switch, a swatch for a colour, the unit
/// after a number.
pub(super) fn value_spans(prop: Option<&Prop>, json: &serde_json::Value) -> Vec<Span<'static>> {
    let t = theme();
    match json {
        serde_json::Value::Bool(true) => vec![
            Span::styled("● ", Style::new().fg(t.good)),
            Span::styled("on", t.strong()),
        ],
        serde_json::Value::Bool(false) => vec![Span::styled("○ ", t.muted()), Span::styled("off", t.text())],
        serde_json::Value::Number(n) if prop.is_some_and(|p| p.name == "color") => {
            let rgb = n.as_u64().unwrap_or(0) as u32;
            let color = Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
            vec![
                Span::styled("██ ", Style::new().fg(color)),
                Span::styled(format!("0x{rgb:06x}"), t.strong()),
            ]
        }
        other => {
            let mut spans = vec![Span::styled(plain(other), t.strong())];
            let unit = unit(prop);
            if !unit.is_empty() {
                spans.push(Span::styled(format!(" {unit}"), t.muted()));
            }
            spans
        }
    }
}

/// The course of a measured value over its last reports, `""` for what is not measured (a switch, a
/// setting, a colour) or was reported too few times to show one. One per cent of the value fills the
/// scale at least: less is noise.
pub(super) fn trend(prop: Option<&Prop>, values: &VecDeque<f64>) -> String {
    let measured = prop.is_some_and(|p| p.access == Access::State && matches!(p.ty, Type::Number { .. }));
    let Some(last) = values.back().filter(|_| measured && values.len() >= 3) else {
        return String::new();
    };
    ui::trend(values.iter().copied(), last.abs() / 100.0)
}

/// The value for the node table: the room's temperature, or the board's own.
pub(super) fn headline(app: &App, addr: u32) -> Option<Span<'static>> {
    let reading = ["temperature/climate", "temperature/system"]
        .iter()
        .find_map(|name| app.reading(addr, name))?;
    let degrees = reading.json.as_f64()?;
    Some(Span::styled(
        format!("{degrees:.1} °C"),
        theme().text().add_modifier(Modifier::BOLD),
    ))
}

/// What a property takes, for the dialog that asks for a number: `5 to 86400 s, whole`.
pub(super) fn range(ty: &Type) -> String {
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

    /// Every property of every kind has a label and a range that reads, none is lost by the
    /// order, and what the node measures comes before its settings.
    #[test]
    fn every_property_is_listed_once() {
        for kind in props::KINDS {
            let listed: Vec<&str> = ordered(kind).map(|p| p.name).collect();
            assert_eq!(listed.len(), kind.all().count(), "{}", kind.name);
            for p in kind.all() {
                assert_eq!(listed.iter().filter(|n| **n == p.name).count(), 1, "{}", p.name);
                assert!(!range(&p.ty).is_empty());
            }
            let first_setting = ordered(kind)
                .position(|p| matches!(p.access, Access::Param | Access::LocalParam))
                .unwrap();
            assert!(
                ordered(kind)
                    .skip(first_setting)
                    .all(|p| matches!(p.access, Access::Param | Access::LocalParam))
            );
        }
    }

    #[test]
    fn values_read_with_their_units() {
        let text = |prop: Option<&Prop>, json: serde_json::Value| {
            value_spans(prop, &json)
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        let climate = props::kind("climate").unwrap();
        assert_eq!(text(climate.prop_named("co2"), 812.into()), "812 ppm");
        assert_eq!(text(climate.prop_named("led"), true.into()), "● on");
        let control = props::kind("control").unwrap();
        assert_eq!(text(control.prop_named("color"), 0xff00.into()), "██ 0x00ff00");
        assert_eq!(text(None, "click".into()), "click");
        assert_eq!(
            range(&climate.prop_named("humidity-delta").unwrap().ty),
            "0.1 to 50 %, one decimal"
        );
        assert_eq!(
            range(&climate.prop_named("heartbeat").unwrap().ty),
            "60 to 86400 s, whole"
        );
    }

    #[test]
    fn health_follows_the_heartbeat() {
        let h = |s: Option<u64>, hb| health_of(s.map(Duration::from_secs), hb);
        assert_eq!(h(None, 900), Health::Unknown);
        assert_eq!(h(Some(1860), 900), Health::Good);
        assert_eq!(h(Some(1861), 900), Health::Late);
        assert_eq!(h(Some(3660), 900), Health::Late);
        assert_eq!(h(Some(3661), 900), Health::Lost);
        assert_eq!(h(Some(200), 60), Health::Late, "a node with a shorter heartbeat");
    }
}
