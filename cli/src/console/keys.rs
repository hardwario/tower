//! The keyboard and the mouse of the console.

use ratatui::crossterm::event::{self, KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

use super::{App, Filter, Modal, Pane, pick_completion, restart, send_command, send_complete};
use crate::ui::{self, Feed, Tone, Typed};

pub(super) fn on_key(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    // Some terminals keep F10 for themselves.
    if code == KeyCode::F(10) {
        return app.quit = true;
    }
    if mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
        return interrupt(app);
    }
    if let Some(modal) = app.modal {
        return on_modal_key(app, modal, code);
    }
    if app.finding && on_find_key(app, code, mods) {
        return;
    }
    match code {
        KeyCode::F(1) => help(app),
        KeyCode::F(3) => app.zoom = !app.zoom,
        KeyCode::F(4) => app.modal = Some(Modal::Restart),
        KeyCode::F(5) => {
            hold(app, app.feed);
            // A small screen, or a zoomed shell, may not show the pane it is about.
            if app.focus == Pane::Shell {
                let still = if live(app, app.feed) {
                    "follow again"
                } else {
                    "hold still"
                };
                app.say(
                    Tone::Info,
                    format!("The {} {still}", app.feed.name().to_lowercase()),
                );
            }
        }
        KeyCode::F(7) => next_level(app),
        // Shift-F8: every pane at once.
        KeyCode::F(8) if mods.contains(KeyModifiers::SHIFT) => {
            Pane::ALL.into_iter().for_each(|p| clear(app, p));
        }
        KeyCode::F(8) => clear(app, app.focus),
        KeyCode::F(9) => toggle_mouse(app),
        _ if app.focus == Pane::Shell => on_shell_key(app, code, mods),
        _ => on_feed_key(app, code, mods),
    }
}

/// Ctrl-C ends what is at hand, as in any shell: the dialog, the search, the line being typed with
/// the list Tab opened; with nothing at hand the program, which the board does not mind.
fn interrupt(app: &mut App) {
    if app.modal.is_some() || app.finding {
        on_key(app, KeyCode::Esc, KeyModifiers::NONE);
        return;
    }
    let listed = app.completions.take().is_some();
    if app.focus != Pane::Shell || !(app.prompt.interrupt() || listed) {
        app.quit = true;
    }
}

/// A key while a dialog is open. An answer counts once the dialog could be read ([`ui::Seen`]).
fn on_modal_key(app: &mut App, modal: Modal, code: KeyCode) {
    let stays = match (modal, code) {
        (Modal::Help, _) => ui::help_key(&mut app.help_scroll, code),
        (Modal::Restart, KeyCode::Enter | KeyCode::Char('y' | 'Y')) if app.seen.read(&modal) => {
            restart(app);
            false
        }
        (Modal::Restart, KeyCode::Esc | KeyCode::Char('n' | 'N')) => false,
        (Modal::Restart, _) => {
            app.seen.stray();
            true
        }
    };
    if !stays {
        app.modal = None;
        app.seen.drawn(None);
    }
}

fn help(app: &mut App) {
    app.help_scroll = 0;
    app.modal = Some(Modal::Help);
}

/// Text pasted from the clipboard: into the text to look for while that is typed, else into the
/// shell's line, where Enter runs it. A line end in it runs nothing.
pub(super) fn on_paste(app: &mut App, text: &str) {
    if app.modal.is_some() {
        return;
    }
    let (text, more) = ui::pasted(text);
    if app.finding {
        let before = app.filter.clone();
        app.filter.text.push_str(&text);
        refilter(app, &before);
    } else {
        app.set_focus(Pane::Shell);
        app.completions = None;
        app.prompt.paste(&text);
    }
    if more {
        app.say(Tone::Info, "Only the first line was pasted");
    }
}

/// A key in the Logs or the Events.
fn on_feed_key(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    if mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
        return;
    }
    match code {
        KeyCode::Tab => app.set_focus(app.focus.next()),
        KeyCode::BackTab => app.set_focus(app.focus.previous()),
        KeyCode::Char(n @ '1'..='3') => app.set_focus(Pane::ALL[n as usize - '1' as usize]),
        KeyCode::Char('?') => help(app),
        KeyCode::Char('q' | 'Q') => app.quit = true,
        KeyCode::Char('z' | 'Z') => app.zoom = !app.zoom,
        KeyCode::Char('r' | 'R') => app.modal = Some(Modal::Restart),
        KeyCode::Char('m' | 'M') => toggle_mouse(app),
        KeyCode::Char('l' | 'L') => next_level(app),
        KeyCode::Char('f' | 'F' | '/') => app.finding = true,
        KeyCode::Char(' ') => hold(app, app.focus),
        KeyCode::Char('c' | 'C') => clear(app, app.focus),
        KeyCode::Enter => app.set_focus(Pane::Shell),
        // Esc undoes one thing at a time: the search, the scrolling, the zoom; then it goes back
        // to the shell.
        KeyCode::Esc if !app.filter.text.is_empty() => {
            let before = app.filter.clone();
            app.filter.text.clear();
            refilter(app, &before);
        }
        KeyCode::Esc if !live(app, app.focus) => scroll(app, app.focus, KeyCode::End),
        KeyCode::Esc if app.zoom => app.zoom = false,
        KeyCode::Esc => app.set_focus(Pane::Shell),
        _ => scroll(app, app.focus, code),
    }
}

/// A key while the text to look for is typed: the view narrows with every letter. Returns whether
/// it was one of the search's own.
fn on_find_key(app: &mut App, code: KeyCode, mods: KeyModifiers) -> bool {
    let before = app.filter.clone();
    match code {
        KeyCode::Char(c) if !mods.contains(KeyModifiers::CONTROL) => app.filter.text.push(c),
        KeyCode::Backspace => {
            app.filter.text.pop();
        }
        KeyCode::Enter => app.finding = false,
        KeyCode::Esc => {
            app.finding = false;
            app.filter.text.clear();
        }
        // Tab, a function key: the search is done, the key does what it does.
        KeyCode::Tab | KeyCode::BackTab | KeyCode::F(_) => {
            app.finding = false;
            return false;
        }
        _ => return false,
    }
    refilter(app, &before);
    true
}

/// What the feeds show changed: a feed that is held stays where it is.
fn refilter(app: &mut App, before: &Filter) {
    let after = &app.filter;
    app.logs
        .refilter(|(_, l)| before.shows_log(l), |(_, l)| after.shows_log(l));
    app.events
        .refilter(|(_, e)| before.shows_event(e), |(_, e)| after.shows_event(e));
}

fn next_level(app: &mut App) {
    let before = app.filter.clone();
    app.filter.next_level();
    refilter(app, &before);
    if app.focus != Pane::Shell {
        return app.set_focus(Pane::Logs);
    }
    // The focus stays with the line being typed: in the logs its next letters would be commands.
    app.feed = Pane::Logs;
    let shown = match level_name(&app.filter) {
        "" => "everything",
        name => name,
    };
    app.say(Tone::Info, format!("The logs show {shown}"));
}

pub(super) fn level_name(filter: &Filter) -> &'static str {
    match filter.least {
        tower_protocol::msg::Level::Error => "errors only",
        tower_protocol::msg::Level::Warn => "warnings and errors",
        tower_protocol::msg::Level::Info => "without debug",
        _ => "",
    }
}

pub(super) fn live(app: &App, pane: Pane) -> bool {
    match pane {
        Pane::Logs => app.logs.live(),
        Pane::Events => app.events.live(),
        Pane::Shell => app.shell.live(),
    }
}

fn hold(app: &mut App, pane: Pane) {
    match pane {
        Pane::Logs => app.logs.toggle_hold(),
        Pane::Events => app.events.toggle_hold(),
        Pane::Shell => {}
    }
}

fn clear(app: &mut App, pane: Pane) {
    match pane {
        Pane::Logs => app.logs.clear(),
        Pane::Events => app.events.clear(),
        Pane::Shell => {
            app.shell.clear();
            app.resp_partial = false; // its open line is gone
        }
    }
}

fn scroll(app: &mut App, pane: Pane, code: KeyCode) {
    fn feed<T>(feed: &mut Feed<T>, code: KeyCode) {
        feed.key(code);
    }
    match pane {
        Pane::Logs => feed(&mut app.logs, code),
        Pane::Events => feed(&mut app.events, code),
        Pane::Shell => feed(&mut app.shell, code),
    }
}

/// Mouse capture on: clicks and the wheel work here. Off: the terminal selects text.
fn toggle_mouse(app: &mut App) {
    app.mouse = !app.mouse;
    let out = &mut std::io::stdout();
    if app.mouse {
        let _ = ratatui::crossterm::execute!(out, event::EnableMouseCapture);
        app.say(Tone::Info, "The mouse works here again");
    } else {
        let _ = ratatui::crossterm::execute!(out, event::DisableMouseCapture);
        app.say(Tone::Info, "The mouse selects text now; F9 gives it back");
    }
}

/// A key in the shell, where the letters are the line's.
fn on_shell_key(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    // The open list of completions: Tab and Shift-Tab walk through it, Esc closes it, anything
    // else goes on with the line as it stands.
    if let Some(list) = &app.completions {
        let n = list.items.len();
        let next = match code {
            KeyCode::Tab => list.picked.map_or(0, |i| (i + 1) % n),
            KeyCode::BackTab => list.picked.map_or(n - 1, |i| (i + n - 1) % n),
            KeyCode::Esc => return app.completions = None,
            _ => {
                app.completions = None;
                return on_shell_key(app, code, mods);
            }
        };
        return pick_completion(app, next);
    }
    if app.prompt.search.is_none() {
        match code {
            KeyCode::Tab => return send_complete(app),
            KeyCode::BackTab => return app.set_focus(app.feed),
            _ => {}
        }
    }
    match app.prompt.key(code, mods) {
        Typed::Taken => {}
        Typed::Run => send_command(app),
        Typed::Other => match code {
            KeyCode::PageUp | KeyCode::PageDown => scroll(app, Pane::Shell, code),
            KeyCode::Char('l') if mods.contains(KeyModifiers::CONTROL) => clear(app, Pane::Shell),
            KeyCode::Esc if !app.shell.live() => app.shell.go_live(),
            KeyCode::Esc => app.set_focus(app.feed),
            _ => {}
        },
    }
}

/// A click presses the button under it, picks a completion, goes to a pane; the wheel scrolls the
/// pane under the pointer.
pub(super) fn on_mouse(app: &mut App, m: MouseEvent) {
    if !app.mouse {
        return;
    }
    let (x, y) = (m.column, m.row);
    let pane = app
        .places
        .panes
        .iter()
        .find(|(r, _)| ui::contains(*r, x, y))
        .map(|&(_, p)| p);
    match m.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            let up = m.kind == MouseEventKind::ScrollUp;
            let code = if up { KeyCode::Up } else { KeyCode::Down };
            for _ in 0..3 {
                match (app.modal, pane) {
                    (Some(Modal::Help), _) => {
                        ui::help_key(&mut app.help_scroll, code);
                    }
                    (None, Some(pane)) => scroll(app, pane, code),
                    _ => {}
                }
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some((code, mods)) = ui::pressed(&app.places.buttons, x, y) {
                return on_key(app, code, mods | m.modifiers);
            }
            if app.modal.is_some() {
                return;
            }
            let entry = app
                .places
                .completions
                .iter()
                .find(|(r, _)| ui::contains(*r, x, y));
            if let Some(&(_, i)) = entry {
                pick_completion(app, i);
                app.completions = None;
            } else if let Some(pane) = pane {
                app.set_focus(pane);
            }
        }
        _ => {}
    }
}
