//! The dialogs of the gateway TUI (their keys are in `keys.rs`).

use std::time::Instant;

use ratatui::Frame;
use ratatui::crossterm::event::KeyCode;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Block;
use tower_mqtt::api::request::PAIRING_WINDOW_DEFAULT_S;
use tower_mqtt::payload::Pairing;
use tower_mqtt::topics;
use tower_protocol::props::Type;

use super::{App, Modal, values};
use crate::ui::{self, Dialog, Field, Key, Tone, theme};

/// A revealed key hides itself after this many seconds.
pub(super) const KEY_SHOWN_FOR: u64 = 30;

/// How wide the dialogs are.
const WIDTH: u16 = 72;

/// The ways to pair, in the menu's order: the name, then what it takes.
pub(super) const WAYS: [(&str, &str); 3] = [
    (
        "Over the air",
        "You hold the node's button for 5 s. Nothing to plug in.",
    ),
    (
        "USB cable, plugged in now",
        "Waits for the board you plug in. The key stays off the air.",
    ),
    (
        "USB cable, a board already connected",
        "You pick its port from a list. The key stays off the air.",
    ),
];

/// Every key, for the help.
pub(super) const KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "Everywhere",
        &[
            ("Tab, Shift-Tab", "next, previous pane"),
            ("1 to 6", "go to that pane"),
            ("Esc", "back to the nodes"),
            ("Z, F3", "zoom the pane, and back"),
            ("P, F2", "pair a node"),
            ("M, F9", "mouse off, to select text"),
            ("?, F1", "this help"),
            ("Q, F10", "quit (asks first)"),
            ("Ctrl-C", "end what is open, then quit"),
        ],
    ),
    (
        "Nodes",
        &[
            ("↑ ↓", "choose a node"),
            ("Enter", "its shell"),
            ("R, F6", "rename it"),
            ("X, Del", "remove it (asks first)"),
            ("W", "what waits for it; X takes back"),
            ("K, F4", "show its radio key"),
        ],
    ),
    (
        "Values",
        &[("↑ ↓", "choose a value"), ("Enter", "change it, or its chart")],
    ),
    (
        "Shell",
        &[
            ("Enter", "run the command"),
            ("↑ ↓", "the commands before"),
            ("Tab", "complete it, from them and help"),
            ("Ctrl-R", "search them"),
            ("PgUp, PgDn", "scroll the output"),
            ("Ctrl-L", "clear it"),
            ("Alt-↑, Alt-↓", "another node's shell"),
        ],
    ),
    (
        "Messages, Log, Radio",
        &[
            ("↑ ↓ PgUp PgDn", "scroll; End follows again"),
            ("Space, F5", "hold still, nothing is lost"),
            ("F, F7", "messages of this node only"),
            ("C, F8", "clear"),
        ],
    ),
];

fn plain(text: impl Into<String>) -> Line<'static> {
    Line::from(Span::styled(text.into(), theme().text()))
}

fn quiet(text: impl Into<String>) -> Line<'static> {
    Line::from(Span::styled(text.into(), theme().muted()))
}

fn bad(text: &str) -> Line<'static> {
    Line::from(Span::styled(text.to_string(), Style::new().fg(theme().bad)))
}

/// What a key does in a field whose text is still selected as a whole; nothing to say once it is
/// not.
fn field_hint(field: &Field) -> Line<'static> {
    quiet(if field.selected() {
        "Type a new one, or press ← to change this one."
    } else {
        ""
    })
}

/// Draw the open dialog over `body`; the key bar gives way to the dialog's own keys.
pub(super) fn draw(f: &mut Frame, app: &mut App, body: Rect, footer: Rect) {
    let t = theme();
    f.render_widget(ratatui::widgets::Clear, footer);
    f.render_widget(Block::new().style(Style::new().bg(t.surface)), footer);
    let Some(modal) = &app.modal else { return };
    if matches!(modal, Modal::Help) {
        return ui::help(f, body, KEYS, &mut app.help_scroll, &mut app.places.buttons);
    }
    let (dialog, list) = content(app, modal);
    let text = ui::dialog(f, body, dialog, &mut app.places.buttons);
    // The rows of a list in the dialog can be clicked: `list` says which line holds which entry.
    for (line, entry) in list {
        let y = text.y + line as u16;
        if y < text.bottom() {
            app.places.choices.push((Rect { y, height: 1, ..text }, entry));
        }
    }
}

/// What the dialog says, and which of its lines are the entries of a list.
fn content(app: &App, modal: &Modal) -> (Dialog, Vec<(usize, usize)>) {
    let t = theme();
    let esc = |label: &str| Key::new("Esc", label, KeyCode::Esc);
    let enter = |label: &str| Key::new("Enter", label, KeyCode::Enter).lit(true);
    let select = || Key::new("↑ ↓", "Choose", KeyCode::Down);
    let mut list = Vec::new();
    let dialog = |title: String, tone: Tone, lines: Vec<Line<'static>>, keys: Vec<Key>| Dialog {
        title,
        tone,
        width: WIDTH,
        lines,
        keys,
    };
    let made = match modal {
        Modal::Help => unreachable!("drawn by `ui::help`"),
        Modal::Quit => dialog(
            "Stop the gateway?".into(),
            Tone::Warn,
            vec![
                plain("Quitting stops the bridge: until it runs again, what the nodes"),
                plain("report does not reach MQTT. The pairings stay on the dongle."),
            ],
            vec![enter("Stop it"), esc("Keep it running")],
        ),
        Modal::Remove(node) => dialog(
            format!("Remove {}?", app.name_of(*node)),
            Tone::Bad,
            vec![
                plain(format!(
                    "The gateway forgets {}: its key, its name and",
                    topics::node_hex(*node)
                )),
                plain("the commands waiting for it. It has to be paired again to come back."),
            ],
            vec![Key::new("Y", "Remove it", KeyCode::Char('y')), enter("Keep it")],
        ),
        Modal::Rename {
            node,
            field,
            fresh,
            error,
        } => {
            let mut lines = if *fresh {
                vec![
                    Line::from(vec![
                        Span::styled("✓ ", Style::new().fg(t.good).add_modifier(Modifier::BOLD)),
                        Span::styled(
                            format!("{} is on the network.", topics::node_hex(*node)),
                            t.text(),
                        ),
                    ]),
                    plain("Give it a name you will know it by:"),
                ]
            } else {
                vec![plain(format!("A new name for {}:", topics::node_hex(*node)))]
            };
            lines.extend([
                Line::default(),
                field.draw(20),
                Line::default(),
                match error {
                    Some(why) => bad(why),
                    None => quiet(format!("{} of 16 bytes", field.text().len())),
                },
                field_hint(field),
            ]);
            dialog(
                if *fresh {
                    "Paired".into()
                } else {
                    format!("Rename {}", app.name_of(*node))
                },
                if *fresh { Tone::Good } else { Tone::Info },
                lines,
                vec![
                    enter("Save"),
                    esc(if *fresh { "Leave it as it is" } else { "Cancel" }),
                ],
            )
        }
        Modal::ConfirmReveal(node) => dialog(
            format!("Show the key of {}?", app.name_of(*node)),
            Tone::Warn,
            vec![
                plain("Whoever reads the key can listen to this node and send as it."),
                plain(format!("It is hidden again after {KEY_SHOWN_FOR} s.")),
            ],
            vec![enter("Show it"), esc("Cancel")],
        ),
        Modal::Key { node, key, shown } => {
            let left = KEY_SHOWN_FOR.saturating_sub(shown.elapsed().as_secs());
            dialog(
                format!("The key of {}", app.name_of(*node)),
                Tone::Warn,
                vec![
                    Line::from(Span::styled(key.clone(), t.strong())),
                    Line::default(),
                    ui::bar(left as f64 / KEY_SHOWN_FOR as f64, WIDTH - 6),
                    quiet(format!("hidden in {left} s")),
                ],
                vec![esc("Hide it")],
            )
        }
        Modal::PairMenu { selected } => {
            let mut lines = Vec::new();
            for (i, (name, takes)) in WAYS.iter().enumerate() {
                if i > 0 {
                    lines.push(Line::default());
                }
                list.push((lines.len(), i));
                lines.push(ui::choice(
                    format!("{}  {name}", i + 1),
                    i == *selected,
                    WIDTH - 6,
                ));
                lines.push(quiet(format!("     {takes}")));
            }
            dialog(
                "Pair a node".into(),
                Tone::Info,
                lines,
                vec![enter("Go"), select(), esc("Cancel")],
            )
        }
        Modal::PairOta { .. } => dialog(
            "Pairing over the air".into(),
            Tone::Info,
            ota_lines(app),
            vec![esc("Cancel")],
        ),
        Modal::PairCatch { deadline, .. } => {
            let left = deadline.saturating_duration_since(Instant::now()).as_secs();
            dialog(
                "Pairing over a USB cable".into(),
                Tone::Info,
                vec![
                    plain("Connect the node's USB cable to this computer now."),
                    plain("It is paired as soon as it shows up."),
                    Line::default(),
                    ui::bar(left as f64 / f64::from(PAIRING_WINDOW_DEFAULT_S), WIDTH - 6),
                    quiet(format!("{} waiting, {left} s left", ui::spinner(app.tick))),
                ],
                vec![esc("Cancel")],
            )
        }
        Modal::PairPorts { ports, selected } => {
            let mut lines = Vec::new();
            if ports.is_empty() {
                lines.extend([
                    plain("No other board is connected to this computer."),
                    quiet(format!("{} connect one, it shows here", ui::spinner(app.tick))),
                ]);
            }
            for (i, p) in ports.iter().enumerate() {
                list.push((lines.len(), i));
                let board = p.board_name().unwrap_or("not a TOWER board");
                let text = format!(
                    "{:<17} {board:<18} {}",
                    ui::short_port(&p.name),
                    p.unit().unwrap_or("")
                );
                lines.push(ui::choice(text, Some(i) == *selected, WIDTH - 6));
            }
            let mut keys = vec![esc("Cancel")];
            if !ports.is_empty() {
                keys.insert(0, select());
            }
            if selected.is_some() {
                keys.insert(0, enter("Pair it"));
            }
            dialog("Which board?".into(), Tone::Info, lines, keys)
        }
        Modal::PairRun { port, steps, failed } => {
            let mut lines = vec![quiet(port.clone()), Line::default()];
            // Every step but the last is done; the last runs, or is the one that failed.
            for (i, step) in steps.iter().enumerate() {
                let last = i + 1 == steps.len();
                let (mark, color) = match (last, failed.is_some()) {
                    (false, _) => ("✓", t.good),
                    (true, false) => (ui::spinner(app.tick), t.info),
                    (true, true) => ("✖", t.bad),
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("{mark} "), Style::new().fg(color)),
                    Span::styled(step.trim_end_matches('…').to_string(), t.text()),
                ]));
            }
            if let Some(why) = failed {
                lines.push(Line::default());
                lines.push(Line::from(Span::styled(why.clone(), Style::new().fg(t.bad))));
            }
            match failed {
                Some(_) => dialog(
                    "Pairing failed".into(),
                    Tone::Bad,
                    lines,
                    vec![enter("Try again"), esc("Close")],
                ),
                None => dialog(
                    "Pairing over a USB cable".into(),
                    Tone::Info,
                    lines,
                    vec![esc("Hide")],
                ),
            }
        }
        Modal::Waiting { node, chosen } => {
            let waits = app.waits_of(*node);
            let mut lines = Vec::new();
            if waits.is_empty() {
                lines.push(plain("Nothing waits for this node."));
            }
            for (i, (what, text)) in waits.iter().enumerate() {
                list.push((lines.len(), i));
                lines.push(ui::choice(text.clone(), Some(what) == chosen.as_ref(), WIDTH - 6));
            }
            let mut keys = vec![esc("Close")];
            if !waits.is_empty() {
                keys.insert(0, select());
            }
            if waits.iter().any(|(what, _)| Some(what) == chosen.as_ref()) {
                keys.insert(0, Key::new("X", "Take it back", KeyCode::Char('x')));
            }
            dialog(
                format!("Waiting for {}", app.name_of(*node)),
                Tone::Info,
                lines,
                keys,
            )
        }
        Modal::Course { node, prop } => {
            let Type::Number { decimals, unit, .. } = prop.ty else {
                unreachable!("only a number is measured")
            };
            let mut lines = vec![plain(format!("On {}:", app.name_of(*node)))];
            let decimals = usize::from(decimals);
            let chart = app.reading(*node, prop.name).map(|r| {
                lines.push(quiet(r.course.summary(decimals, unit)));
                r.course.chart(Instant::now(), decimals, usize::from(WIDTH - 6))
            });
            lines.push(Line::default());
            match chart {
                Some(chart) if !chart.is_empty() => lines.extend(chart),
                _ => lines.push(plain("The chart begins with the next report.")),
            }
            dialog(
                values::label(prop.name),
                Tone::Info,
                lines,
                vec![esc("Close"), Key::new("↑ ↓", "The other values", KeyCode::Down)],
            )
        }
        Modal::Choose { node, prop, selected } => {
            let names: &[&str] = match prop.ty {
                Type::Enum(names) => names,
                _ => &["off", "on"],
            };
            let mut lines = vec![plain(format!("On {}:", app.name_of(*node))), Line::default()];
            // A long list shows the part around the selected entry.
            let window = 10.min(names.len());
            let first = selected.saturating_sub(window / 2).min(names.len() - window);
            for (i, name) in names.iter().enumerate().skip(first).take(window) {
                list.push((lines.len(), i));
                lines.push(ui::choice(*name, i == *selected, WIDTH - 6));
            }
            if window < names.len() {
                lines.push(Line::default());
                lines.push(quiet(format!("{} of {}", selected + 1, names.len())));
            }
            dialog(
                values::label(prop.name),
                Tone::Info,
                lines,
                vec![enter("Set"), select(), esc("Cancel")],
            )
        }
        Modal::Enter {
            node,
            prop,
            field,
            error,
        } => {
            let mut strip = field.draw(20);
            // A colour is seen, not read.
            if let Some(rgb) = values::color_of(Some(prop), field.text()) {
                strip.push_span("  ");
                strip.push_span(values::swatch(rgb));
            }
            let lines = vec![
                plain(format!("On {}:", app.name_of(*node))),
                Line::default(),
                strip,
                Line::default(),
                match error {
                    Some(why) => bad(why),
                    None => quiet(format!("It takes {}.", values::takes(prop))),
                },
                field_hint(field),
            ];
            dialog(
                values::label(prop.name),
                Tone::Info,
                lines,
                vec![enter("Set"), esc("Cancel")],
            )
        }
    };
    (made, list)
}

/// The over-the-air window: what to do with the node, and how much time is left for it.
fn ota_lines(app: &App) -> Vec<Line<'static>> {
    let t = theme();
    let Some(left) = app
        .pairing
        .as_ref()
        .filter(|p| p.is_open())
        .map(|p| p.remaining.unwrap_or(0))
    else {
        return vec![quiet(format!(
            "{} opening the pairing window",
            ui::spinner(app.tick)
        ))];
    };
    let step = |n: u8, text: &str| {
        Line::from(vec![
            Span::styled(
                format!("{n}  "),
                Style::new().fg(t.info).add_modifier(Modifier::BOLD),
            ),
            Span::styled(text.to_string(), t.text()),
        ])
    };
    let refused = app.pairing.as_ref().and_then(Pairing::refused_node);
    let mut lines = vec![
        step(1, "Hold the node's button for 5 s, until its LED flashes fast."),
        step(2, "Let go. It joins within a few seconds."),
        Line::default(),
        ui::bar(left as f64 / f64::from(PAIRING_WINDOW_DEFAULT_S), WIDTH - 6),
        quiet(format!(
            "{} listening for a node, {left} s left",
            ui::spinner(app.tick)
        )),
    ];
    if let Some(addr) = refused {
        let warn = |text: String| Line::from(Span::styled(text, Style::new().fg(t.warn)));
        lines.push(Line::default());
        lines.push(warn(format!(
            "{} asks to pair, but it is in the list already.",
            app.name_of(addr)
        )));
        lines.push(warn(
            "Close this, remove it from the list, then pair it again.".into(),
        ));
    }
    lines
}
