//! What a node reports, for a reader: the property's name in words, its value with the unit, and
//! which rows the Values pane has. The tables are the bridge's own (`tower_protocol::props`), so
//! a property added there shows here by itself.

use std::collections::VecDeque;
use std::time::Duration;

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use tower_protocol::props::{self, Access, Prop, Type};

use super::{App, Node};
pub(super) use crate::props::{label, ordered, plain, range, unit};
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

#[cfg(test)]
mod tests {
    use super::*;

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
