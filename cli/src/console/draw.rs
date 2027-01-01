//! The screen of the console.

use std::time::Instant;

use ratatui::Frame;
use ratatui::crossterm::event::{KeyCode, KeyModifiers};
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear};
use tower_host::console::{BOOT_LIMIT, Candidate};
use tower_protocol::msg::{CandidateKind, Level};

use super::keys::{level_name, live};
use super::{App, EventLine, LogLine, Modal, Pane, Places};
use crate::history::SEARCH_HINT;
use crate::ui::{self, Dialog, Key, Tone, theme};

/// From this size on the three panes are on the screen together; below it the shell and one of
/// the other two.
const WIDE: (u16, u16) = (100, 18);

/// Every key, for the help.
pub(super) const KEYS: &[(&str, &[(&str, &str)])] = &[
    (
        "Everywhere",
        &[
            ("Shift-Tab", "the pane before this one"),
            ("F3", "zoom the pane, and back"),
            ("F4", "restart the board"),
            ("F5", "hold the logs, nothing is lost"),
            ("F7", "which severities the logs show"),
            ("F8", "clear the pane (Shift-F8: all)"),
            ("F9", "mouse off, to select text"),
            ("F1", "this help"),
            ("F10", "quit"),
            ("Ctrl-C", "end what is open, then quit"),
        ],
    ),
    (
        "Shell",
        &[
            ("Enter", "run the command"),
            ("Tab", "complete it; again: the next one"),
            ("↑ ↓", "the commands before"),
            ("Ctrl-R", "search them"),
            ("PgUp, PgDn", "scroll the output"),
            ("Ctrl-L", "clear it"),
            ("Esc", "to the logs"),
        ],
    ),
    (
        "Logs, Events",
        &[
            ("Tab, 1 to 3", "another pane"),
            ("↑ ↓ PgUp PgDn", "scroll; End follows again"),
            ("Space", "hold still, nothing is lost"),
            ("L", "which severities to show"),
            ("F, /", "only the lines with a text"),
            ("C  Z  R  M", "clear, zoom, restart, mouse"),
            ("Esc", "back to the shell"),
            ("?  Q", "this help, quit"),
        ],
    ),
];

/// Which pane is where: the area, the panes that share it as tabs, and the one of them it shows.
fn layout(app: &App, body: Rect) -> Vec<(Rect, Vec<Pane>, Pane)> {
    let one = |area, pane| (area, vec![pane], pane);
    if app.zoom {
        return vec![(body, Pane::ALL.to_vec(), app.focus)];
    }
    if body.width < WIDE.0 || body.height < WIDE.1 {
        let [top, bottom] = Layout::vertical([Constraint::Fill(1), Constraint::Fill(1)]).areas(body);
        return vec![
            (top, vec![Pane::Logs, Pane::Events], app.feed),
            one(bottom, Pane::Shell),
        ];
    }
    let [left, right] = Layout::horizontal([Constraint::Fill(11), Constraint::Fill(9)]).areas(body);
    let [events, shell] = Layout::vertical([Constraint::Fill(3), Constraint::Fill(7)]).areas(right);
    vec![
        one(left, Pane::Logs),
        one(events, Pane::Events),
        one(shell, Pane::Shell),
    ]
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
            Pane::Logs => draw_logs(f, app, area, title),
            Pane::Events => draw_events(f, app, area, title),
            Pane::Shell => draw_shell(f, app, area, title),
        }
    }
    // The tabs lie on the frames of their panes, so a click looks at them first.
    app.places.panes.sort_by_key(|(r, _)| r.height);
    draw_key_bar(f, app, footer);
    match app.modal {
        Some(modal) => draw_modal(f, modal, body, footer, app),
        None => {
            if let Some(notice) = &app.notice {
                // At the top: the prompt is at the bottom, and a notice is often about it.
                notice.draw(
                    f,
                    Rect {
                        height: body.height.min(4),
                        ..body
                    },
                );
            }
        }
    }
    app.seen.drawn(app.modal.as_ref());
}

/// What is wrong with what the cable brings, or `None` when everything is clean.
fn trouble(app: &App) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    let health = &app.session.health;
    if let Some(m) = &health.mismatch {
        let ours = tower_protocol::CONSOLE_TAG;
        parts.push(format!("schema {:#06x}, not {ours:#06x}", m.tag));
    }
    if health.bad_frames > 0 {
        let framing = health.framing && health.mismatch.is_none();
        let bad = ui::count(health.bad_frames as usize, "bad frame");
        parts.push(format!("{bad}{}", if framing { " (framing?)" } else { "" }));
    }
    if health.gaps > 0 {
        parts.push(ui::count(health.gaps as usize, "gap"));
    }
    if health.unreadable > 0 {
        parts.push(format!("{} unreadable", health.unreadable));
    }
    (!parts.is_empty()).then(|| format!("✖ {}  ", parts.join(", ")))
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let t = theme();
    let bad = Style::new().fg(t.bad);
    let mut left = Vec::new();
    // What it runs, once it said so.
    let health = &app.session.health;
    let firmware = match (&health.mismatch, &health.firmware) {
        (Some(m), _) => m.device.clone(),
        (None, firmware) => firmware.as_ref().map(|f| f.name.clone()),
    };
    if let Some(firmware) = firmware {
        left.push(Span::styled(format!("{firmware}  "), t.soft()));
    }
    // After a restart: counting while the board (possibly slowly) starts, loud once it takes
    // longer than the worst case (a fallback EEPROM compaction can legitimately hold the chip
    // ~5 s; see docs/firmware/storage.md).
    if let Some(waited) = health.starting.map(|at| at.elapsed()) {
        left.push(if waited < BOOT_LIMIT {
            let text = format!(
                "{} starting, {:.0} s  ",
                ui::spinner(app.tick),
                waited.as_secs_f32()
            );
            Span::styled(text, Style::new().fg(t.warn))
        } else {
            let text = format!(
                "✖ silent for {:.0} s: hung, or without a console?  ",
                waited.as_secs_f32()
            );
            Span::styled(text, bad.add_modifier(Modifier::BOLD))
        });
    }
    if let Some(text) = trouble(app) {
        left.push(Span::styled(text, bad.add_modifier(Modifier::BOLD)));
    }
    let port = ui::short_port(app.link.port());
    let right = if app.connected() {
        ui::lamp(true, port).to_vec()
    } else {
        // Why the (re)connect fails, instead of an endless bare "reconnecting".
        if let Some(why) = &app.last_open_error {
            left.push(Span::styled(why.clone(), bad));
        }
        ui::lamp(false, format!("{port} reconnecting")).to_vec()
    };
    ui::header(f, area, "Console", left, right);
}

/// The keys that work where the focus is.
fn draw_key_bar(f: &mut Frame, app: &mut App, area: Rect) {
    if app.finding {
        let keys = [
            Key::new("Enter", "Keep", KeyCode::Enter),
            Key::new("Esc", "Show all", KeyCode::Esc),
        ];
        return ui::key_bar(f, area, &keys, &[], &mut app.places.buttons);
    }
    if app.prompt.search.is_some() && app.focus == Pane::Shell {
        return ui::key_bar(f, area, &ui::search_keys(), &[], &mut app.places.buttons);
    }
    let zoom = Key::new("F3", "Zoom", KeyCode::F(3)).lit(app.zoom);
    if app.focus == Pane::Shell {
        let keys = [
            Key::new("Enter", "Run", KeyCode::Enter),
            Key::new("Tab", "Complete", KeyCode::Tab).lit(app.completions.is_some()),
            Key::new(
                "Esc",
                match (&app.completions, app.shell.live()) {
                    (Some(_), _) => "Close",
                    (None, true) => app.feed.name(),
                    (None, false) => "Follow",
                },
                KeyCode::Esc,
            ),
            Key::new("↑", "History", KeyCode::Up),
            Key::new("Ctrl-R", "Search", KeyCode::Char('r')).with(KeyModifiers::CONTROL),
            Key::new("PgUp", "Scroll", KeyCode::PageUp),
            zoom,
            Key::new("F4", "Restart", KeyCode::F(4)),
        ];
        let right = [
            Key::new("F1", "Help", KeyCode::F(1)),
            Key::new("F10", "Quit", KeyCode::F(10)),
        ];
        return ui::key_bar(f, area, &keys, &right, &mut app.places.buttons);
    }
    let letter = |cap: &'static str, label: &str| {
        Key::new(
            cap,
            label,
            KeyCode::Char(cap.chars().next().expect("a letter").to_ascii_lowercase()),
        )
    };
    let held = match app.focus {
        Pane::Logs => app.logs.held(),
        _ => app.events.held(),
    };
    // Esc undoes one thing at a time (`on_feed_key`): the bar says which is next.
    let back = if !app.filter.text.is_empty() {
        "Show all"
    } else if !live(app, app.focus) {
        "Follow"
    } else if app.zoom {
        "All panes"
    } else {
        "Shell"
    };
    let mut keys = vec![
        Key::new("Esc", back, KeyCode::Esc),
        Key::new("Space", if held { "Held" } else { "Hold" }, KeyCode::Char(' ')).lit(held),
        letter("F", "Find").lit(!app.filter.text.is_empty()),
    ];
    if app.focus == Pane::Logs {
        keys.push(letter("L", "Level").lit(app.filter.least != Level::Trace));
    }
    keys.extend([
        letter("C", "Clear"),
        letter("Z", "Zoom").lit(app.zoom),
        letter("R", "Restart"),
        letter("M", "Select text").lit(!app.mouse),
    ]);
    let right = [
        Key::new("?", "Help", KeyCode::Char('?')),
        Key::new("Q", "Quit", KeyCode::Char('q')),
    ];
    ui::key_bar(f, area, &keys, &right, &mut app.places.buttons);
}

fn draw_modal(f: &mut Frame, modal: Modal, body: Rect, footer: Rect, app: &mut App) {
    match modal {
        Modal::Help => ui::help(f, body, KEYS, &mut app.help_scroll, &mut app.places.buttons),
        Modal::Restart => {
            let dialog = Dialog {
                title: "Restart the board".into(),
                tone: Tone::Info,
                width: 56,
                lines: vec![
                    Line::raw("The firmware starts from the beginning."),
                    Line::raw("Its settings and its pairing stay."),
                ],
                keys: vec![
                    Key::new("Enter", "Restart", KeyCode::Enter).lit(true),
                    Key::new("Esc", "Cancel", KeyCode::Esc),
                ],
            };
            ui::dialog(f, body, dialog, &mut app.places.buttons);
        }
    }
    // The keys of the bar are the dialog's now.
    f.render_widget(Block::new().style(Style::new().bg(theme().surface)), footer);
    f.render_widget(Clear, footer);
    f.render_widget(Block::new().style(Style::new().bg(theme().surface)), footer);
}

/// What the filter hides from a feed, for its title, and the text being typed for it.
fn filter_note(app: &App, pane: Pane) -> Option<Line<'static>> {
    let t = theme();
    let mut parts = Vec::new();
    let level = level_name(&app.filter);
    if pane == Pane::Logs && !level.is_empty() {
        parts.push(level.to_string());
    }
    if !app.filter.text.is_empty() && !(app.finding && app.focus == pane) {
        parts.push(format!("with \"{}\"", app.filter.text));
    }
    (!parts.is_empty()).then(|| {
        let text = format!(" only {} ", parts.join(", "));
        let text = text
            .replace("only errors only", "only errors")
            .replace("only without debug", "without debug");
        Line::from(Span::styled(text, Style::new().fg(t.warn))).right_aligned()
    })
}

/// The feed's frame: its title, what is filtered, whether it follows, the search being typed.
fn feed_block(
    app: &App,
    pane: Pane,
    title: Vec<Span<'static>>,
    badge: Option<Line<'static>>,
) -> Block<'static> {
    let t = theme();
    let mut block = ui::pane(title, app.focus == pane);
    if let Some(note) = filter_note(app, pane) {
        block = block.title(note);
    }
    if let Some(badge) = badge {
        block = block.title_bottom(badge);
    }
    if app.finding && app.focus == pane {
        let strip = t.strong().bg(t.raised);
        block = block.title_bottom(Line::from(vec![
            Span::styled(" Find ", t.chip(t.warn)),
            Span::styled(format!(" {}", app.filter.text), strip),
            Span::styled(" ", t.cursor()),
            Span::styled(" ", strip),
        ]));
    }
    block
}

/// `12:00:01 1.004 INFO  net: joined`: when it came, the board's own clock, the severity (the
/// only thing in its colour, so the text reads the same at every one), who says it, what. With it
/// the column the text begins at.
fn log_line(at: &str, line: &LogLine) -> (Line<'static>, u16) {
    let t = theme();
    // The time of day to the second: a record has the board's own clock for the rest.
    let at = Span::styled(format!("{} ", at.split('.').next().unwrap_or(at)), t.muted());
    match line {
        LogLine::Record {
            uptime_us,
            level,
            module,
            message,
        } => {
            let color = match level {
                Level::Error => t.bad,
                Level::Warn => t.warn,
                Level::Info => t.good,
                Level::Debug => t.cyan,
                Level::Trace => t.muted,
            };
            let quiet = matches!(level, Level::Debug | Level::Trace);
            let line = Line::from(vec![
                at,
                Span::styled(format!("{:>8.3} ", *uptime_us as f64 / 1e6), t.muted()),
                Span::styled(
                    format!("{} ", crate::render::level_label(*level)),
                    Style::new().fg(color).add_modifier(Modifier::BOLD),
                ),
                Span::styled(format!("{module}: "), t.muted()),
                Span::styled(message.clone(), if quiet { t.soft() } else { t.text() }),
            ]);
            (line, 24)
        }
        LogLine::Print(text) => (Line::from(vec![at, Span::styled(text.clone(), t.text())]), 9),
        LogLine::Note(tone, text) => {
            let style = Style::new().fg(tone.color()).add_modifier(Modifier::BOLD);
            (
                Line::from(vec![at, Span::styled(format!("{} {text}", tone.mark()), style)]),
                11,
            )
        }
    }
}

fn event_line(at: &str, event: &EventLine) -> Line<'static> {
    let t = theme();
    let mut spans = vec![
        Span::styled(format!("{at} "), t.muted()),
        Span::styled(event.name.clone(), t.strong()),
    ];
    for (key, value) in &event.fields {
        spans.push(Span::styled(format!("  {key}="), t.muted()));
        spans.push(Span::styled(value.clone(), Style::new().fg(t.good)));
    }
    Line::from(spans)
}

fn draw_logs(f: &mut Frame, app: &mut App, area: Rect, title: Vec<Span<'static>>) {
    let block = feed_block(app, Pane::Logs, title, app.logs.badge());
    let inner = block.inner(area);
    f.render_widget(block, area);
    if app.logs.is_empty() {
        return ui::empty(f, inner, vec![ui::prose("What the firmware logs shows here.")]);
    }
    let filter = &app.filter;
    if !app
        .logs
        .draw(f, inner, |(_, l)| filter.shows_log(l), |(at, l)| log_line(at, l))
    {
        nothing_left(f, inner);
    }
}

fn draw_events(f: &mut Frame, app: &mut App, area: Rect, title: Vec<Span<'static>>) {
    let block = feed_block(app, Pane::Events, title, app.events.badge());
    let inner = block.inner(area);
    f.render_widget(block, area);
    if app.events.is_empty() {
        return ui::empty(f, inner, vec![ui::prose("What the firmware reports shows here.")]);
    }
    let filter = &app.filter;
    if !app.events.draw(
        f,
        inner,
        |(_, e)| filter.shows_event(e),
        |(at, e)| (event_line(at, e), 13),
    ) {
        nothing_left(f, inner);
    }
}

/// The filter lets nothing of a feed through.
fn nothing_left(f: &mut Frame, area: Rect) {
    ui::empty(f, area, vec![ui::prose("Nothing with this text.")]);
}

fn draw_shell(f: &mut Frame, app: &mut App, area: Rect, title: Vec<Span<'static>>) {
    let t = theme();
    let focused = app.focus == Pane::Shell;
    let mut block = ui::pane(title, focused);
    // The command being run, when it takes long enough to be asked about.
    if let Some(waited) = app.session.running_for(Instant::now())
        && waited.as_millis() >= 500
    {
        let text = format!(" {} running, {} s ", ui::spinner(app.tick), waited.as_secs());
        block = block.title(Line::from(Span::styled(text, Style::new().fg(t.warn))).right_aligned());
    }
    if let Some(badge) = app.shell.badge() {
        block = block.title_bottom(badge);
    }
    let inner = block.inner(area);
    f.render_widget(block, area);
    let searching = app.prompt.search.is_some() && inner.height > 1;
    let [past, prompt, below] = Layout::vertical([
        Constraint::Fill(1),
        Constraint::Length(1),
        Constraint::Length(u16::from(searching)),
    ])
    .areas(inner);
    if app.shell.is_empty() {
        let lines = vec![ui::prose("Press [Tab] for the list of commands.")];
        ui::empty(f, past, lines);
    }
    app.shell.draw(f, past, |_| true, |l| (l.draw(), 2));
    if app.shell.live() {
        ui::more(f, area, app.shell.above(), 0);
    }
    let example = if focused {
        "a command (help lists them)"
    } else {
        "press 3 to type a command for the board"
    };
    f.render_widget(app.prompt.draw(focused, example, prompt.width), prompt);
    if searching {
        f.render_widget(Line::from(Span::styled(SEARCH_HINT, t.muted())), below);
    }
    draw_completions(f, app, past);
}

/// The list Tab opened, over the last rows of the output, right above the prompt: in columns, each
/// entry in the colour it has in a command line.
fn draw_completions(f: &mut Frame, app: &mut App, past: Rect) {
    let t = theme();
    let Some(list) = &app.completions else { return };
    let longest = list
        .items
        .iter()
        .map(|item| item.text.chars().count())
        .max()
        .unwrap_or(0) as u16;
    let cell = (longest + 2).min(past.width.max(1));
    let columns = (past.width / cell).max(1);
    let rows = (list.items.len() as u16).div_ceil(columns);
    let height = (rows + u16::from(list.more)).min(past.height);
    let area = Rect {
        y: past.bottom() - height,
        height,
        ..past
    };
    f.render_widget(Clear, area);
    f.render_widget(Block::new().style(Style::new().bg(t.raised)), area);
    for (i, Candidate { text, kind, .. }) in list.items.iter().enumerate() {
        // Down the columns, as `ls` lists: the order they were given in.
        let (column, row) = (i as u16 / rows, i as u16 % rows);
        if row >= area.height {
            continue;
        }
        let color = match kind {
            CandidateKind::Menu => t.cyan,
            CandidateKind::Command => t.warn,
            CandidateKind::Arg => t.violet,
            CandidateKind::Value => t.good,
        };
        let style = if list.picked == Some(i) {
            t.chip(color)
        } else {
            Style::new().fg(color)
        };
        let place = Rect::new(area.x + column * cell, area.y + row, cell, 1);
        f.render_widget(Line::from(Span::styled(format!(" {text} "), style)), place);
        app.places.completions.push((place, i));
    }
    if list.more && area.height > rows {
        let place = Rect::new(area.x, area.y + rows, area.width, 1);
        let text = " and more: type another letter";
        f.render_widget(Line::from(Span::styled(text, t.soft())), place);
    }
}
