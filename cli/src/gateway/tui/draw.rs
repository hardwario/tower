//! The panes of the gateway TUI.

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Cell, Paragraph, Row as TableRow, Table, TableState};
use tower_mqtt::engine::{MqttDir, MqttMsg};
use tower_mqtt::topics;
use tower_protocol::props::Access;

use super::values::{self, Health};
use super::{App, Pane, Places};
use crate::history::SEARCH_HINT;
use crate::ui::{self, Key, ShellLine, theme};

/// From this size on the six panes are on the screen together (Messages and Log as two tabs of
/// one); below it the nodes and one other pane.
const WIDE: (u16, u16) = (100, 26);
/// From this width on Messages and Log are next to each other.
const SPLIT_ACTIVITY: u16 = 190;

/// Which pane is where: the area, the panes that share it as tabs, and the one of them it shows.
pub(super) fn layout(app: &App, body: Rect) -> Vec<(Rect, Vec<Pane>, Pane)> {
    let one = |area, pane| (area, vec![pane], pane);
    if app.zoom {
        // Every pane as a tab: a zoomed pane is not a dead end.
        return vec![(body, Pane::ALL.to_vec(), app.focus)];
    }
    if body.width < WIDE.0 || body.height < WIDE.1 {
        // The nodes take what they need, up to a third or so, and the pane below the rest.
        let nodes = (app.nodes.len() as u16 + 3).clamp(6, (body.height * 2 / 5).max(6));
        let [top, bottom] = Layout::vertical([Constraint::Length(nodes), Constraint::Fill(1)]).areas(body);
        return vec![
            one(top, Pane::Nodes),
            (bottom, Pane::ALL[1..].to_vec(), app.lower),
        ];
    }
    let [top, bottom] = Layout::vertical([Constraint::Fill(7), Constraint::Fill(3)]).areas(body);
    let [left, right] = Layout::horizontal([Constraint::Fill(1), Constraint::Fill(1)]).areas(top);
    // The chart reads at any height; what is over goes to the nodes, of which there can be 16.
    let [nodes, radio] =
        Layout::vertical([Constraint::Fill(1), Constraint::Max(top.height * 2 / 5)]).areas(left);
    let [values, shell] = Layout::vertical([Constraint::Fill(11), Constraint::Fill(9)]).areas(right);
    let mut areas = vec![
        one(nodes, Pane::Nodes),
        one(values, Pane::Values),
        one(shell, Pane::Shell),
        one(radio, Pane::Radio),
    ];
    if body.width >= SPLIT_ACTIVITY {
        let [messages, log] = Layout::horizontal([Constraint::Fill(3), Constraint::Fill(2)]).areas(bottom);
        areas.push(one(messages, Pane::Messages));
        areas.push(one(log, Pane::Log));
    } else {
        areas.push((bottom, vec![Pane::Messages, Pane::Log], app.activity));
    }
    areas
}

pub(super) fn ui(f: &mut Frame, app: &mut App) {
    let t = theme();
    f.render_widget(Block::new().style(t.text().bg(t.bg)), f.area());
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1)]).areas(f.area());
    app.places = Places::default();
    draw_header(f, app, header);
    for (area, tabs, shown) in layout(app, body) {
        let names: Vec<(u8, &str)> = tabs.iter().map(|p| (p.number(), p.name())).collect();
        let (title, places) = ui::tabs(area, &names, shown.number(), app.focus == shown);
        let places = places
            .into_iter()
            .map(|(r, n)| (r, Pane::ALL[usize::from(n) - 1]));
        app.places.panes.extend(places);
        app.places.panes.push((area, shown));
        match shown {
            Pane::Nodes => draw_nodes(f, app, area, title),
            Pane::Values => draw_values(f, app, area, title),
            Pane::Shell => draw_shell(f, app, area, title),
            Pane::Messages => draw_messages(f, app, area, title),
            Pane::Log => draw_log(f, app, area, title),
            Pane::Radio => draw_radio(f, app, area, title),
        }
    }
    // The tabs lie on the frames of their panes, so a click looks at them first.
    app.places.panes.sort_by_key(|(r, _)| r.height);
    draw_key_bar(f, app, footer);
    if app.modal.is_some() {
        super::dialogs::draw(f, app, body, footer);
    } else if let Some(notice) = &app.notice {
        notice.draw(f, body);
    }
    app.seen.drawn(app.modal.as_ref());
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let t = theme();
    let chip = |text: String| Span::styled(format!(" {text} "), t.chip(t.warn));
    let mut left = Vec::new();
    if app.simulated {
        left.extend([chip("SIMULATED".into()), Span::raw("  ")]);
    }
    if app.pairing_open() {
        let seconds = app.pairing.as_ref().and_then(|p| p.remaining).unwrap_or(0);
        left.extend([chip(format!("PAIRING {seconds} s")), Span::raw("  ")]);
    }
    if app.nodes.iter().any(|n| app.health(n) == Health::Lost) {
        let lost = app.nodes.iter().filter(|n| app.health(n) == Health::Lost).count();
        let text = format!("{} silent for long", ui::count(lost, "node"));
        left.push(Span::styled(text, Style::new().fg(t.bad)));
    }
    let detail = area.width >= 90;
    let mut right = Vec::new();
    right.extend(match (app.serial_up, detail) {
        (true, true) if !app.simulated => ui::lamp(true, format!("Dongle {}", ui::short_port(&app.port))),
        (up, _) => ui::lamp(up, if up { "Dongle" } else { "Dongle not connected" }),
    });
    right.extend(match (app.mqtt_up, detail) {
        (true, true) => ui::lamp(true, format!("MQTT {} {}", app.broker, app.prefix)),
        (up, _) => ui::lamp(up, if up { "MQTT" } else { "MQTT connecting" }),
    });
    ui::header(f, area, "Gateway", left, right);
}

/// The keys that work where the focus is.
fn draw_key_bar(f: &mut Frame, app: &mut App, area: Rect) {
    let node = app.selected_node().is_some();
    let waiting = app.selected_node().is_some_and(|n| !n.view.pending.is_empty());
    let enter = |label: &str| Key::new("Enter", label, KeyCode::Enter);
    let letter = |cap: &'static str, label: &str| {
        Key::new(
            cap,
            label,
            KeyCode::Char(cap.chars().next().expect("a letter").to_ascii_lowercase()),
        )
    };
    let pair = letter("P", "Pair a node").lit(app.nodes.is_empty() || app.pairing_open());
    let hold = |on: bool| Key::new("Space", if on { "Held" } else { "Hold" }, KeyCode::Char(' ')).lit(on);
    let scroll = Key::new("PgUp", "Scroll", KeyCode::PageUp);
    let mut keys = Vec::new();
    match app.focus {
        Pane::Nodes => {
            if node {
                keys.push(enter("Shell"));
            }
            keys.push(pair);
            if node {
                if waiting {
                    keys.push(letter("W", "Waiting"));
                }
                keys.extend([letter("R", "Rename"), letter("X", "Remove"), letter("K", "Key")]);
            }
        }
        Pane::Values => {
            let (rows, _) = app.rows();
            if app.value_row(&rows).is_some_and(|i| rows[i].settable()) {
                keys.push(enter("Change"));
            }
            if node {
                keys.extend([letter("R", "Rename"), letter("X", "Remove")]);
            } else {
                keys.push(Key::new("Esc", "Nodes", KeyCode::Esc));
            }
        }
        Pane::Shell => {
            keys.extend([
                enter("Run"),
                Key::new("↑", "History", KeyCode::Up),
                Key::new("Ctrl-R", "Search", KeyCode::Char('r')).with(KeyModifiers::CONTROL),
                scroll,
                Key::new("Esc", "Back", KeyCode::Esc),
            ]);
        }
        Pane::Messages => {
            keys.extend([
                letter("F", "Only this node").lit(app.only_selected),
                hold(app.messages.held()),
                scroll,
                letter("C", "Clear"),
            ]);
        }
        Pane::Log => keys.extend([hold(app.log.held()), scroll, letter("C", "Clear")]),
        Pane::Radio => keys.extend([hold(app.chart.held), letter("C", "Clear")]),
    }
    keys.push(Key::new("Tab", "Next pane", KeyCode::Tab));
    if app.focus != Pane::Shell {
        keys.push(letter("Z", "Zoom").lit(app.zoom));
        keys.push(letter("M", "Select text").lit(!app.mouse));
    } else {
        keys.push(Key::new("F3", "Zoom", KeyCode::F(3)).lit(app.zoom));
    }
    let right = if app.focus == Pane::Shell {
        [
            Key::new("F1", "Help", KeyCode::F(1)),
            Key::new("F10", "Quit", KeyCode::F(10)),
        ]
    } else {
        [
            Key::new("?", "Help", KeyCode::Char('?')),
            Key::new("Q", "Quit", KeyCode::Char('q')),
        ]
    };
    ui::key_bar(f, area, &keys, &right, &mut app.places.buttons);
}

fn draw_nodes(f: &mut Frame, app: &mut App, area: Rect, title: Vec<Span<'static>>) {
    let t = theme();
    let mut block = ui::pane(title, app.focus == Pane::Nodes);
    if !app.nodes.is_empty() {
        block = block.title(ui::aside(ui::count(app.nodes.len(), "node")));
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    if app.nodes.is_empty() {
        let lines = vec![
            Line::from(Span::styled("No nodes yet", t.strong())),
            Line::default(),
            ui::prose("Press [P] to pair the first one, over the air"),
            ui::prose("or with a USB cable."),
        ];
        return ui::empty(f, inner, lines);
    }

    // The columns in the order they are dropped as the pane gets narrower, the last first.
    let w = inner.width;
    let (kind, reading, address) = (w >= 48, w >= 56, w >= 69);
    let mut header = vec!["", "NAME"];
    let mut widths = vec![Constraint::Length(1), Constraint::Fill(1)];
    if kind {
        header.push("TYPE");
        widths.push(Constraint::Length(10));
    }
    if reading {
        header.push("READING");
        widths.push(Constraint::Length(8));
    }
    if address {
        header.push("ADDRESS");
        widths.push(Constraint::Length(10));
    }
    header.extend(["SIGNAL", "HEARD"]);
    widths.extend([Constraint::Length(9), Constraint::Length(7)]);

    let rows: Vec<TableRow> = app
        .nodes
        .iter()
        .map(|n| {
            let mut name = vec![Span::styled(n.title(), t.strong())];
            let waiting = n.view.pending.len().max(usize::from(n.view.queued));
            if waiting > 0 {
                name.push(Span::styled(format!(" ↓{waiting}"), Style::new().fg(t.warn)));
            }
            let health = app.health(n);
            let mut cells = vec![
                Cell::from(Span::styled(health.mark(), Style::new().fg(health.color()))),
                Cell::from(Line::from(name)),
            ];
            if kind {
                let kind = if n.view.kind.is_empty() {
                    "unknown"
                } else {
                    &n.view.kind
                };
                cells.push(Cell::from(Span::styled(kind.to_string(), t.soft())));
            }
            if reading {
                cells.push(Cell::from(values::headline(app, n.addr()).unwrap_or_default()));
            }
            if address {
                cells.push(Cell::from(Span::styled(topics::node_hex(n.addr()), t.muted())));
            }
            cells.push(Cell::from(Line::from(ui::signal_spans(
                n.view.rssi.map(i16::from),
            ))));
            let heard = n
                .heard
                .map_or_else(|| "not yet".into(), |h| ui::ago(h.elapsed().as_secs()));
            cells.push(Cell::from(Span::styled(heard, t.soft())));
            TableRow::new(cells)
        })
        .collect();
    let selected = app.nodes.iter().position(|n| Some(n.addr()) == app.selected);
    let mut state = TableState::new().with_selected(selected);
    let table = Table::new(rows, widths)
        .header(TableRow::new(header).style(t.muted()))
        .row_highlight_style(Style::new().bg(t.raised))
        .highlight_symbol(Span::styled("▌", Style::new().fg(t.accent)));
    f.render_stateful_widget(table, inner, &mut state);
    let visible = usize::from(inner.height.saturating_sub(1));
    for (i, n) in app.nodes.iter().enumerate().skip(state.offset()).take(visible) {
        let y = inner.y + 1 + (i - state.offset()) as u16;
        app.places
            .nodes
            .push((Rect::new(inner.x, y, inner.width, 1), n.addr()));
    }
}

fn draw_values(f: &mut Frame, app: &mut App, area: Rect, title: Vec<Span<'static>>) {
    let t = theme();
    let focused = app.focus == Pane::Values;
    let mut block = ui::pane(title, focused);
    let Some(node) = app.selected_node() else {
        let inner = block.inner(area);
        f.render_widget(block, area);
        return ui::empty(
            f,
            inner,
            no_node(app, "The values of the selected node show here."),
        );
    };
    let addr = node.addr();
    let kind = if node.view.kind.is_empty() {
        "node"
    } else {
        &node.view.kind
    };
    let mut aside = format!("{}, {kind}", node.title());
    if !node.view.name.is_empty() && area.width >= 70 {
        aside = format!("{aside}, {}", topics::node_hex(addr));
    }
    block = block.title(ui::aside(aside));
    let inner = block.inner(area);

    // How it is doing, on one row; what waits for it on another, when something does.
    let (rows, settings) = app.rows();
    let chosen = app.value_row(&rows);
    if focused && app.value.is_none() {
        app.value = rows.first().map(|r| r.name.clone());
    }
    let Some(node) = app.selected_node() else { return };
    let health = app.health(node);
    let state = match (health, node.heard.map(|h| h.elapsed().as_secs())) {
        (Health::Unknown, _) | (_, None) => "Not heard since the gateway started".to_string(),
        (Health::Good, Some(s)) if s <= 1 => "Reporting, heard now".into(),
        (Health::Good, Some(s)) => format!("Reporting, heard {} ago", ui::ago(s)),
        (Health::Late, Some(s)) => format!("Late, heard {} ago", ui::ago(s)),
        (Health::Lost, Some(s)) => format!("Silent for {}", ui::ago(s)),
    };
    let mut head = vec![Line::from(vec![
        Span::styled(format!("{} ", health.mark()), Style::new().fg(health.color())),
        Span::styled(state, t.text()),
    ])];
    let waiting = node.view.pending.len().max(usize::from(node.view.queued));
    if waiting > 0 {
        let what = ui::count(waiting, "command");
        let when = if node.view.sleeping {
            "for its next report"
        } else {
            "to be sent"
        };
        let verb = if waiting == 1 { "waits" } else { "wait" };
        head.push(Line::from(Span::styled(
            format!("↓ {what} {verb} {when}"),
            Style::new().fg(t.warn),
        )));
    }
    let head_rows = (head.len() as u16).min(inner.height);
    let list = Rect {
        y: inner.y + head_rows,
        height: inner.height - head_rows,
        ..inner
    };
    let signal = Line::from(ui::signal_spans(node.view.rssi.map(i16::from))).right_aligned();

    if rows.is_empty() {
        f.render_widget(block, area);
        f.render_widget(Paragraph::new(head), inner);
        f.render_widget(
            signal,
            Rect {
                height: inner.height.min(1),
                ..inner
            },
        );
        let every = ui::ago(app.heartbeat(addr));
        let lines = vec![
            Line::default(),
            ui::prose("No values yet."),
            ui::prose(&format!("It sends all of them at least every {every}.")),
        ];
        return ui::empty(f, list, lines);
    }

    // The rows, with a heading over the settings; the view follows the selected one.
    let mut lines: Vec<(Line<'static>, Option<usize>)> = Vec::new();
    let label_width = usize::from((inner.width * 2 / 5).clamp(16, 30));
    for (i, row) in rows.iter().enumerate() {
        if i == settings {
            let rule = "─".repeat(usize::from(inner.width).saturating_sub(10));
            lines.push((
                Line::from(vec![
                    Span::styled("Settings ", t.muted()),
                    Span::styled(rule, Style::new().fg(t.line)),
                ]),
                None,
            ));
        }
        let selected = focused && Some(i) == chosen;
        lines.push((
            value_line(app, addr, row, inner.width, label_width, selected),
            Some(i),
        ));
    }
    let height = usize::from(list.height);
    let at = lines
        .iter()
        .position(|(_, i)| i.is_some() && *i == chosen)
        .unwrap_or(0);
    // Without the focus the pane shows the top: the values, not the settings.
    let first = if focused {
        (at + 1).saturating_sub(height)
    } else {
        0
    };
    let below = lines.len().saturating_sub(first + height);
    if below > 0 {
        block = block.title_bottom(ui::aside(format!("↓ {below} more")));
    }
    f.render_widget(block, area);
    f.render_widget(Paragraph::new(head), inner);
    f.render_widget(
        signal,
        Rect {
            height: inner.height.min(1),
            ..inner
        },
    );
    for (y, (line, index)) in lines.into_iter().skip(first).take(height).enumerate() {
        let place = Rect::new(list.x, list.y + y as u16, list.width, 1);
        f.render_widget(line, place);
        if let Some(i) = index {
            app.places.values.push((place, rows[i].name.clone()));
        }
    }
}

/// The longest usual age (`119 min`).
const AGE_WIDTH: usize = 7;

fn value_line(
    app: &App,
    addr: u32,
    row: &values::Row,
    width: u16,
    label_width: usize,
    selected: bool,
) -> Line<'static> {
    let t = theme();
    let reading = app.reading(addr, &row.name);
    let label: String = values::label(&row.name).chars().take(label_width - 1).collect();
    let mark = if selected {
        Span::styled("▌", Style::new().fg(t.accent))
    } else {
        Span::raw(" ")
    };
    let mut spans = vec![mark, Span::styled(format!("{label:<label_width$}"), t.soft())];
    match reading {
        Some(r) => spans.extend(values::value_spans(row.prop, &r.json)),
        None => spans.push(Span::styled("not reported yet", t.muted())),
    }
    if let Some(count) = reading.and_then(|r| r.count) {
        spans.push(Span::styled(format!("  ×{count}"), t.muted()));
    }
    let wanted = row
        .prop
        .and_then(|p| app.wanted.get(&(addr, p.name)))
        .map(|(value, _)| format!("  → {value}"));
    if let Some(wanted) = wanted {
        spans.push(Span::styled(wanted, Style::new().fg(t.warn)));
    }
    if selected && row.settable() {
        spans.push(Span::styled("  Enter changes it", t.muted()));
    } else if row.prop.is_some_and(|p| p.access == Access::LocalParam) {
        spans.push(Span::styled("  over USB only", t.muted()));
    }
    // At the right edge, where there is room: the course of a measured value, and its age.
    if let Some(r) = reading {
        let age = ui::ago(r.at.elapsed().as_secs());
        let used: usize = spans.iter().map(Span::width).sum();
        let mut room = usize::from(width).saturating_sub(used + age.chars().count());
        let trend = values::trend(row.prop, &r.trend);
        let wide = trend.chars().count();
        // The ages differ in length: the courses end in one column all the same.
        let after = AGE_WIDTH.saturating_sub(age.chars().count()) + 2;
        if wide > 0 && room >= wide + after + 2 {
            spans.push(Span::raw(" ".repeat(room - wide - after)));
            spans.push(Span::styled(trend, Style::new().fg(t.info)));
            room = after;
        }
        if room >= 1 {
            spans.push(Span::raw(" ".repeat(room)));
            spans.push(Span::styled(age, t.muted()));
        }
    }
    let line = Line::from(spans);
    if selected {
        line.style(Style::new().bg(t.raised))
    } else {
        line
    }
}

/// What a pane about the selected node says while there is none.
fn no_node(app: &App, what: &str) -> Vec<Line<'static>> {
    match app.lost {
        Some(addr) => vec![
            ui::prose(&format!(
                "{} is no longer on the network.",
                topics::node_hex(addr)
            )),
            ui::prose("Press [Esc] to choose another node."),
        ],
        None => vec![ui::prose(what)],
    }
}

fn draw_shell(f: &mut Frame, app: &mut App, area: Rect, title: Vec<Span<'static>>) {
    let t = theme();
    let focused = app.focus == Pane::Shell;
    let mut block = ui::pane(title, focused);
    let Some(node) = app.selected_node() else {
        let inner = block.inner(area);
        f.render_widget(block, area);
        // What is typed already stays in sight: it can still go to another node.
        let [past, prompt] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(inner);
        let what = "A command line on the selected node, over the radio.";
        ui::empty(f, past, no_node(app, what));
        if focused || !app.prompt.line.is_empty() {
            f.render_widget(app.prompt.draw(focused, "", prompt.width), prompt);
        }
        return;
    };
    let addr = node.addr();
    block = block.title(ui::aside(node.title()));
    // The commands on their way, then the prompt, from the bottom up.
    let waiting: Vec<Line<'static>> = node
        .view
        .pending
        .iter()
        .map(|p| {
            Line::from(vec![
                Span::styled("↓ ", Style::new().fg(t.warn)),
                Span::styled(p.line.clone(), Style::new().fg(t.warn)),
                Span::styled("  waiting", t.muted()),
            ])
        })
        .collect();
    let hint = match (&app.prompt.search, node.view.sleeping) {
        (Some(_), _) => SEARCH_HINT,
        (None, true) => "The node sleeps: a command runs when it reports next.",
        (None, false) => "",
    };
    if let Some(badge) = app.dialogs.get(&addr).and_then(ui::Feed::badge) {
        block = block.title_bottom(badge);
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    let hint_rows = u16::from(!hint.is_empty() && focused && inner.height > 3);
    let waiting_rows = (waiting.len() as u16).min(inner.height.saturating_sub(1 + hint_rows) / 2);
    let [past, queue, prompt, below] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(waiting_rows),
        Constraint::Length(1),
        Constraint::Length(hint_rows),
    ])
    .areas(inner);
    if let Some(dialog) = app.dialogs.get_mut(&addr) {
        dialog.draw(f, past, |_| true, |l: &ShellLine| (l.draw(), 2));
    }
    let skip = waiting.len() - usize::from(waiting_rows);
    f.render_widget(
        Paragraph::new(waiting.into_iter().skip(skip).collect::<Vec<_>>()),
        queue,
    );
    let example = if focused {
        "help lists the commands"
    } else {
        "a command for this node"
    };
    f.render_widget(app.prompt.draw(focused, example, prompt.width), prompt);
    f.render_widget(Line::from(Span::styled(hint, t.muted())), below);
}

/// One message: when, which way, retained or not, the topic without the prefix, the payload.
fn message_line(prefix: &str, at: &str, m: &MqttMsg) -> Line<'static> {
    let t = theme();
    let (arrow, color) = match m.dir {
        MqttDir::Out => ("▲ ", t.info),
        MqttDir::In => ("▼ ", t.violet),
    };
    let topic = m.topic.strip_prefix(prefix).unwrap_or(&m.topic);
    let mut spans = vec![
        Span::styled(format!("{at} "), t.muted()),
        Span::styled(arrow, Style::new().fg(color).add_modifier(Modifier::BOLD)),
    ];
    // Whose it is stands back, what it says stands out.
    match topic.split('/').nth(1).filter(|_| topic.starts_with("nodes/")) {
        Some(addr) => {
            let head = "nodes/".len() + addr.len();
            let head = topic[head..].find('/').map_or(head, |i| head + i + 1);
            spans.push(Span::styled(topic[..head].to_string(), t.soft()));
            spans.push(Span::styled(topic[head..].to_string(), t.strong()));
        }
        None => spans.push(Span::styled(topic.to_string(), t.strong())),
    }
    if m.retain {
        spans.push(Span::styled(" (kept)", t.muted()));
    }
    spans.push(Span::raw("  "));
    spans.extend(json_spans(&m.payload));
    Line::from(spans)
}

/// Syntax-highlight a JSON payload into spans: a tiny byte lexer over the RAW bytes (never
/// re-serialized), so the display shows exactly what crossed the wire, key order included.
/// Total: anything non-JSON still renders, just dim. Byte-index slicing is UTF-8-safe: every
/// boundary sits before an ASCII byte (quote/punct/digit), which never occurs inside a
/// multi-byte sequence.
pub(super) fn json_spans(payload: &[u8]) -> Vec<Span<'static>> {
    let t = theme();
    let ink = |s: &str, color: Color| Span::styled(s.to_string(), Style::new().fg(color));
    if payload.is_empty() {
        // An empty MQTT publish clears a retained topic (a node removed).
        return vec![ink("(cleared)", t.muted)];
    }
    let Ok(raw) = std::str::from_utf8(payload) else {
        return vec![ink(&format!("({} B binary)", payload.len()), t.muted)];
    };
    let b = raw.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let start = i;
        match b[i] {
            b'"' => {
                i += 1;
                while i < b.len() {
                    match b[i] {
                        b'\\' => i += 2,
                        b'"' => {
                            i += 1;
                            break;
                        }
                        _ => i += 1,
                    }
                }
                let i = i.min(b.len());
                // A string followed by ':' is an object key; color it apart.
                let mut j = i;
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let key = j < b.len() && b[j] == b':';
                out.push(ink(&raw[start..i], if key { t.cyan } else { t.good }));
            }
            b'0'..=b'9' | b'-' => {
                while i < b.len() && matches!(b[i], b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E') {
                    i += 1;
                }
                out.push(ink(&raw[start..i], t.violet));
            }
            b'a'..=b'z' | b'A'..=b'Z' => {
                while i < b.len() && b[i].is_ascii_alphabetic() {
                    i += 1;
                }
                let word = &raw[start..i];
                let literal = matches!(word, "true" | "false" | "null");
                out.push(ink(word, if literal { t.warn } else { t.muted }));
            }
            // Structural run: braces/brackets/colons/commas + whitespace, one dim span.
            b'{' | b'}' | b'[' | b']' | b':' | b',' | b' ' | b'\t' | b'\r' | b'\n' => {
                while i < b.len()
                    && matches!(
                        b[i],
                        b'{' | b'}' | b'[' | b']' | b':' | b',' | b' ' | b'\t' | b'\r' | b'\n'
                    )
                {
                    i += 1;
                }
                out.push(ink(&raw[start..i], t.muted));
            }
            _ => {
                // Anything else (multi-byte text outside strings; not valid JSON, but render
                // it): advance to the next ASCII-interesting byte.
                while i < b.len() && !b[i].is_ascii() {
                    i += 1;
                }
                i = i.max(start + 1); // guarantee progress on stray ASCII
                out.push(ink(&raw[start..i], t.text));
            }
        }
    }
    out
}

fn draw_messages(f: &mut Frame, app: &mut App, area: Rect, title: Vec<Span<'static>>) {
    let mut block = ui::pane(title, app.focus == Pane::Messages);
    block = block.title(ui::aside(match (app.only_selected, app.selected_node()) {
        (true, Some(n)) => format!("only {}", n.title()),
        _ => "MQTT".into(),
    }));
    if let Some(badge) = app.messages.badge() {
        block = block.title_bottom(badge);
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    if app.messages.is_empty() {
        let lines = vec![ui::prose("Every message to and from the MQTT broker shows here.")];
        return ui::empty(f, inner, lines);
    }
    let (prefix, selected) = (app.prefix.clone(), app.only_selected.then_some(app.selected));
    let drawn = app.messages.draw(
        f,
        inner,
        |(_, m)| selected.is_none_or(|node| topics::node_of(&prefix, &m.topic) == node),
        |(at, m)| (message_line(&prefix, at, m), 11), // under the topic
    );
    if !drawn {
        ui::empty(f, inner, vec![ui::prose("No message of this node yet.")]);
    }
}

/// A line of the log. The dongle's own (`[uptime] LEVEL module: text`) carry its severity; the
/// bridge's are plain sentences.
fn log_line(at: &str, line: &str) -> Line<'static> {
    let t = theme();
    let (uptime, rest) = match line.split_once("] ") {
        Some((up, rest)) if up.starts_with('[') => (format!("{up}] "), rest),
        _ => (String::new(), line),
    };
    let color = match rest.split(' ').next() {
        Some("ERROR") => t.bad,
        Some("WARN") => t.warn,
        Some("DEBUG" | "TRACE") => t.muted,
        _ => t.text,
    };
    Line::from(vec![
        Span::styled(format!("{at} "), t.muted()),
        Span::styled(uptime, t.muted()),
        Span::styled(rest.to_string(), Style::new().fg(color)),
    ])
}

fn draw_log(f: &mut Frame, app: &mut App, area: Rect, title: Vec<Span<'static>>) {
    let mut block = ui::pane(title, app.focus == Pane::Log);
    if let Some(badge) = app.log.badge() {
        block = block.title_bottom(badge);
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.log.draw(f, inner, |_| true, |(at, l)| (log_line(at, l), 9));
}

fn draw_radio(f: &mut Frame, app: &mut App, area: Rect, title: Vec<Span<'static>>) {
    let mut block = ui::pane(title, app.focus == Pane::Radio);
    if let Some((dbm, channel)) = app.chart.last {
        block = block.title(ui::aside(format!("channel {channel}, noise {dbm} dBm")));
    }
    if app.chart.held {
        let t = theme();
        let badge = Span::styled(" held ", t.chip(t.warn));
        block = block.title_bottom(Line::from(badge).right_aligned());
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    app.chart.draw(f, inner);
}
