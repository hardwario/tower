//! What a node reports, for a reader: the property's name in words, its value with the unit, and
//! which rows the Values pane has. The tables are the nodes' own (`tower_mqtt::tables`), so a
//! property added there, or an app that is none of ours, shows here by itself.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;
use tower_mqtt::payload::Health;
use tower_protocol::props::{Access, Prop, Type};

use super::App;
pub(super) use crate::props::{label, ordered, parse, plain, takes, text, unit};
use crate::ui::theme;

/// The `heartbeat` setting's default (`tower_protocol::props::COMMON`), in seconds.
const HEARTBEAT_DEFAULT: u64 = 900;

/// The sign of a node's health, so it can be told without the colour.
pub(super) fn health_mark(health: Health) -> &'static str {
    match health {
        Health::Good => "●",
        Health::Late => "◐",
        Health::Lost => "○",
        Health::Unknown => "·",
    }
}

pub(super) fn health_color(health: Health) -> Color {
    let t = theme();
    match health {
        Health::Good => t.good,
        Health::Late => t.warn,
        Health::Lost => t.bad,
        Health::Unknown => t.muted,
    }
}

/// One row of the Values pane.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Row {
    /// The property's topic name.
    pub name: String,
    /// Its entry in the node's table; `None` for a node whose table is not known.
    pub prop: Option<&'static Prop>,
}

impl Row {
    fn is_setting(&self) -> bool {
        self.prop.is_some_and(|p| p.access.is_setting())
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

    /// The selected node's rows, and how many of them come before the settings. What was never
    /// reported is left out (a sensor that is not fitted, an event that has not happened), but
    /// for what can be set: a relay is there before the node said how it stands.
    pub(super) fn rows(&self) -> (Vec<Row>, usize) {
        let Some(node) = self.selected_node() else {
            return (Vec::new(), 0);
        };
        let addr = node.addr();
        let known = |name: &str| self.reading(addr, name).is_some();
        let mut rows: Vec<Row> = match node.view.table {
            Some(table) => ordered(table)
                .filter(|p| p.access == Access::Control || known(p.name))
                .map(|p| Row {
                    name: p.name.to_string(),
                    prop: Some(p),
                })
                .collect(),
            None => Vec::new(),
        };
        // What the table does not have (or the table is not known): as it came.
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
        serde_json::Value::String(color) if color_of(prop, color).is_some() => vec![
            swatch(color_of(prop, color).unwrap_or(0)),
            Span::raw(" "),
            Span::styled(color.clone(), t.strong()),
        ],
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

/// The colour `text` is, of a property that is one.
pub(super) fn color_of(prop: Option<&Prop>, text: &str) -> Option<u32> {
    let prop = prop.filter(|p| p.ty == Type::Color)?;
    parse(prop, text).map(|rgb| rgb as u32)
}

/// A colour, shown.
pub(super) fn swatch(rgb: u32) -> Span<'static> {
    let color = Color::Rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8);
    Span::styled("██", Style::new().fg(color))
}

/// Whether the node measures it: a number it reports, and neither a switch nor a setting.
pub(super) fn is_measured(prop: &Prop) -> bool {
    prop.access == Access::State && matches!(prop.ty, Type::Number { .. })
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
    use tower_protocol::table::Table;

    use super::*;

    #[test]
    fn values_read_with_their_units() {
        let text = |prop: Option<&Prop>, json: serde_json::Value| {
            value_spans(prop, &json)
                .iter()
                .map(|s| s.content.to_string())
                .collect::<String>()
        };
        let climate = Table::standard_named("climate").unwrap();
        assert_eq!(text(climate.prop_named("co2"), 812.into()), "812 ppm");
        assert_eq!(text(climate.prop_named("led"), true.into()), "● on");
        let control = Table::standard_named("actuator").unwrap();
        assert_eq!(
            text(control.prop_named("strip-color"), "#00ff00".into()),
            "██ #00ff00"
        );
        assert_eq!(text(None, "click".into()), "click");
        assert_eq!(
            takes(climate.prop_named("humidity-delta").unwrap()),
            "0.1 to 50 %, one decimal"
        );
        assert_eq!(
            takes(climate.prop_named("heartbeat").unwrap()),
            "60 to 86400 s, whole"
        );
    }
}
