//! The keyboard and the mouse of the gateway TUI.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use tower_mqtt::engine::{FrontendCmd, Input};
use tower_mqtt::payload::ShellReq;
use tower_mqtt::topics;
use tower_protocol::props::{Access, Prop, Type};

use super::{App, Asked, Modal, Node, PAIRING_WINDOW, Pane, dialogs, poll_ports, start_cable, values};
use crate::ui::{self, ShellLine, Tone, Typed};

pub(super) fn on_key(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    // Ctrl-C quits from anywhere, without asking.
    if mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
        app.quit = true;
        return;
    }
    if let Some(modal) = app.modal.take() {
        if answers(&modal, code) && !app.seen.read(&modal) {
            app.seen.stray();
            app.modal = Some(modal);
        } else {
            on_modal_key(app, modal, code);
            // A letter that did nothing: a word is being typed, and its Enter is no answer.
            if app.modal.as_ref().is_some_and(|m| answers(m, code))
                && !matches!(app.modal, Some(Modal::Waiting { .. }))
            {
                app.seen.stray();
            }
        }
        if app.modal.is_none() {
            app.seen.drawn(None);
        }
        return;
    }
    // While a line is typed the letters are its own; the function keys and Tab work anyway.
    let typing = app.focus == Pane::Shell;
    match code {
        KeyCode::Tab => return app.set_focus(app.focus.next()),
        KeyCode::BackTab => return app.set_focus(app.focus.previous()),
        KeyCode::F(1) => return help(app),
        KeyCode::F(2) => return pair(app),
        KeyCode::F(3) => return app.zoom = !app.zoom,
        KeyCode::F(4) => return ask_key(app),
        KeyCode::F(5) => return hold(app),
        KeyCode::F(6) => return ask_name(app),
        KeyCode::F(7) => return filter(app),
        KeyCode::F(8) => return clear(app),
        KeyCode::F(9) => return toggle_mouse(app),
        KeyCode::F(10) => return app.modal = Some(Modal::Quit),
        _ if typing => return on_shell_key(app, code, mods),
        _ => {}
    }
    if mods.intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) {
        return;
    }
    match code {
        KeyCode::Char('?') => help(app),
        KeyCode::Char('q' | 'Q') => app.modal = Some(Modal::Quit),
        KeyCode::Char(n @ '1'..='6') => app.set_focus(Pane::ALL[n as usize - '1' as usize]),
        KeyCode::Char('z' | 'Z') => app.zoom = !app.zoom,
        KeyCode::Char('m' | 'M') => toggle_mouse(app),
        KeyCode::Char('p' | 'P') => pair(app),
        KeyCode::Char('f' | 'F') => filter(app),
        KeyCode::Char('c' | 'C') => clear(app),
        // The selected node's, from any of these panes.
        KeyCode::Char('r' | 'R') => ask_name(app),
        KeyCode::Char('k' | 'K') => ask_key(app),
        KeyCode::Char('w' | 'W') => {
            if let Some(n) = app.selected_node() {
                app.modal = Some(Modal::Waiting {
                    node: n.addr(),
                    chosen: n.view.pending.first().map(|p| p.r#ref),
                });
            }
        }
        // Backspace is what macOS keyboards call "delete".
        KeyCode::Char('x' | 'X') | KeyCode::Delete | KeyCode::Backspace => {
            if let Some(node) = app.selected_node().map(Node::addr) {
                app.modal = Some(Modal::Remove(node));
            }
        }
        KeyCode::Esc if app.zoom => app.zoom = false,
        KeyCode::Esc => {
            let feed = match app.focus {
                Pane::Messages => &mut app.messages.live(),
                Pane::Log => &mut app.log.live(),
                _ => &mut true,
            };
            // The first Esc in a feed scrolled back follows it again, the next one leaves it.
            if *feed {
                app.set_focus(Pane::Nodes);
            } else {
                scroll(app, app.focus, KeyCode::End);
            }
        }
        KeyCode::Char(' ') if app.focus != Pane::Values => hold(app),
        KeyCode::Enter | KeyCode::Char(' ') => match app.focus {
            Pane::Nodes if app.selected_node().is_some() => app.set_focus(Pane::Shell),
            Pane::Values => change_value(app),
            _ => {}
        },
        _ => scroll(app, app.focus, code),
    }
}

fn help(app: &mut App) {
    app.help_scroll = 0;
    app.modal = Some(Modal::Help);
}

/// Pair a node: the ways to, or the pairing over a cable that runs (one at a time).
fn pair(app: &mut App) {
    app.modal = Some(match &app.cable {
        Some(c) => Modal::PairRun {
            port: c.port.clone(),
            steps: c.steps.clone(),
            failed: None,
        },
        None => Modal::PairMenu { selected: 0 },
    });
}

/// Text pasted from the clipboard: into the open dialog's field, else into the shell's line, where
/// Enter runs it. A line end in it runs nothing.
pub(super) fn on_paste(app: &mut App, text: &str) {
    let (text, more) = ui::pasted(text);
    match &app.modal {
        Some(Modal::Rename { .. } | Modal::Enter { .. }) => {
            for c in text.chars() {
                on_key(app, KeyCode::Char(c), KeyModifiers::NONE);
            }
            return;
        }
        Some(_) => return,
        None if app.selected_node().is_none() && app.focus != Pane::Shell => {
            return app.say(Tone::Info, "Choose a node first: a paste goes to its shell");
        }
        None => {
            app.set_focus(Pane::Shell);
            app.prompt.paste(&text);
        }
    }
    if more {
        app.say(Tone::Info, "Only the first line was pasted");
    }
}

/// Move in a pane: the selection of a list, the view of a feed.
fn scroll(app: &mut App, pane: Pane, code: KeyCode) {
    match pane {
        Pane::Nodes => {
            let at = app.nodes.iter().position(|n| Some(n.addr()) == app.selected);
            let to = step(at, app.nodes.len(), code).map(|i| app.nodes[i].addr());
            if let Some(addr) = to {
                app.select(addr);
            }
        }
        Pane::Values => {
            let (rows, _) = app.rows();
            let to = step(app.value_row(&rows), rows.len(), code);
            if let Some(i) = to {
                app.value = Some(rows[i].name.clone());
            }
        }
        Pane::Shell => {
            if let Some(d) = app.selected.and_then(|n| app.dialogs.get_mut(&n)) {
                d.key(code);
            }
        }
        Pane::Messages => app.messages.key(code),
        Pane::Log => app.log.key(code),
        Pane::Radio => {}
    }
}

/// The entry of a list of `count` that `code` moves to from `at`; from nowhere, the end it moves
/// away from.
fn step(at: Option<usize>, count: usize, code: KeyCode) -> Option<usize> {
    let last = count.checked_sub(1)?;
    let to = match (code, at) {
        (KeyCode::Home, _) | (KeyCode::Down | KeyCode::PageDown, None) => 0,
        (KeyCode::End, _) | (KeyCode::Up | KeyCode::PageUp, None) => last,
        (KeyCode::Up, Some(at)) => at.saturating_sub(1),
        (KeyCode::Down, Some(at)) => at + 1,
        (KeyCode::PageUp, Some(at)) => at.saturating_sub(8),
        (KeyCode::PageDown, Some(at)) => at + 8,
        _ => at?,
    };
    Some(to.min(last))
}

/// Hold the focused feed; from a pane that is none, the messages or the log, whichever is shown.
fn hold(app: &mut App) {
    let feed = match app.focus {
        Pane::Radio => return app.chart.held = !app.chart.held,
        Pane::Messages | Pane::Log => app.focus,
        _ => app.activity,
    };
    let feeds = if feed == Pane::Log {
        app.log.toggle_hold();
        ("log", "s", app.log.live())
    } else {
        app.messages.toggle_hold();
        ("messages", "", app.messages.live())
    };
    if app.focus != feed {
        let text = match feeds {
            (name, s, false) => format!("The {name} hold{s} still"),
            (name, s, true) => format!("The {name} follow{s} again"),
        };
        app.say(Tone::Info, text);
    }
}

fn clear(app: &mut App) {
    match app.focus {
        Pane::Messages => app.messages.clear(),
        Pane::Log => app.log.clear(),
        Pane::Radio => app.chart.clear(),
        Pane::Shell => {
            if let Some(d) = app.selected.and_then(|n| app.dialogs.get_mut(&n)) {
                d.clear();
            }
        }
        Pane::Nodes | Pane::Values => {}
    }
}

/// Show only the selected node's messages, or all of them. A view: every message is kept.
fn filter(app: &mut App) {
    app.only_selected = !app.only_selected && app.selected.is_some();
    app.messages.go_live(); // the view's items changed
    if app.focus != Pane::Shell {
        return app.set_focus(Pane::Messages);
    }
    // The focus stays with the line being typed: elsewhere its next letters would be commands.
    app.activity = Pane::Messages;
    let whose = match app.selected.filter(|_| app.only_selected) {
        Some(addr) => format!("of {} only", app.name_of(addr)),
        None => "of every node".into(),
    };
    app.say(Tone::Info, format!("Messages {whose}"));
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
        app.say(Tone::Info, "The mouse selects text now; M (or F9) gives it back");
    }
}

fn ask_name(app: &mut App) {
    if let Some(n) = app.selected_node() {
        app.modal = Some(Modal::Rename {
            node: n.addr(),
            buf: n.view.name.clone(),
            fresh: false,
        });
    }
}

fn ask_key(app: &mut App) {
    if let Some(n) = app.selected_node() {
        app.modal = Some(Modal::ConfirmReveal(n.addr()));
    }
}

/// Enter on a value: a switch turns, a name is chosen from a list, a number typed.
fn change_value(app: &mut App) {
    let Some(node) = app.selected_node().map(Node::addr) else {
        return;
    };
    let (rows, _) = app.rows();
    let Some(row) = app.value_row(&rows).map(|i| &rows[i]) else {
        return;
    };
    let Some(prop) = row.prop else {
        return app.say(
            Tone::Warn,
            "This node's kind is not known, so its values cannot be set",
        );
    };
    match prop.access {
        Access::State | Access::Event => {
            return app.say(
                Tone::Info,
                format!(
                    "{}: the node reports it, it cannot be set",
                    values::label(prop.name)
                ),
            );
        }
        Access::LocalParam => {
            return app.say(
                Tone::Warn,
                format!(
                    "{}: only over the node's USB cable (a radio change could cut it off)",
                    values::label(prop.name)
                ),
            );
        }
        Access::Control | Access::Param => {}
    }
    // What was set last counts, reported or not: a second Enter turns the switch back.
    let now = match app.wanted.get(&(node, prop.name)) {
        Some((value, _)) => Some(value.clone()),
        None => app.reading(node, prop.name).map(|r| values::plain(&r.json)),
    };
    match prop.ty {
        Type::Bool => match now {
            Some(now) => set_value(app, node, prop, if now == "on" { "off" } else { "on" }),
            None => {
                app.modal = Some(Modal::Choose {
                    node,
                    prop,
                    selected: 1,
                });
            }
        },
        Type::Enum(names) => {
            let selected = now.and_then(|v| names.iter().position(|n| **n == v)).unwrap_or(0);
            app.modal = Some(Modal::Choose { node, prop, selected });
        }
        Type::Number { .. } => {
            app.modal = Some(Modal::Enter {
                node,
                prop,
                buf: now.unwrap_or_default(),
                error: None,
            });
        }
    }
}

/// Send the new value; the row shows it next to the old one until the node reports it.
fn set_value(app: &mut App, node: u32, prop: &'static Prop, value: &str) {
    let _ = app.input.send(Input::Frontend(FrontendCmd::Set {
        node,
        prop: prop.name.to_string(),
        value: value.as_bytes().to_vec(),
    }));
    app.wanted
        .insert((node, prop.name), (value.to_string(), Instant::now()));
    let sleeping = app.node(node).is_some_and(|n| n.view.sleeping);
    let when = if sleeping { ", when it reports next" } else { "" };
    let text = format!(
        "{}: {} is set to {value}{when}",
        app.name_of(node),
        values::label(prop.name)
    );
    app.say(Tone::Good, text);
}

fn on_shell_key(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    match app.prompt.key(code, mods) {
        Typed::Taken => {}
        Typed::Run => submit_line(app),
        Typed::Other => match code {
            KeyCode::Esc => app.set_focus(Pane::Nodes),
            KeyCode::PageUp | KeyCode::PageDown => scroll(app, Pane::Shell, code),
            KeyCode::Char('l') if mods.contains(KeyModifiers::CONTROL) => clear(app),
            KeyCode::Up | KeyCode::Down => scroll(app, Pane::Nodes, code), // with Alt or Ctrl
            _ => {}
        },
    }
}

fn submit_line(app: &mut App) {
    let line = app.prompt.line.trim().to_string();
    if line.is_empty() {
        return;
    }
    let Some(target) = app.selected_node().map(Node::addr) else {
        let what = if app.nodes.is_empty() {
            "No node to run it on; pair one first"
        } else {
            "No node is selected; Esc, then choose one"
        };
        return app.say(Tone::Warn, what);
    };
    app.prompt.sent(&line);
    app.next_req += 1;
    let req = ShellReq {
        id: format!("tui-sh-{}", app.next_req),
        line: line.clone(),
        ttl: 0,
    };
    app.dialog_push(target, ShellLine::Sent(line));
    if let Some(d) = app.dialogs.get_mut(&target) {
        d.go_live();
    }
    let _ = app
        .input
        .send(Input::Frontend(FrontendCmd::Shell { node: target, req }));
}

/// Whether `code` would answer `modal`, which counts only once it could be read ([`ui::Seen`]). A
/// dialog with a field takes letters as text, and what any key closes asks nothing.
fn answers(modal: &Modal, code: KeyCode) -> bool {
    match modal {
        Modal::Help | Modal::Key { .. } => false,
        Modal::Rename { .. } | Modal::Enter { .. } => code == KeyCode::Enter,
        _ => matches!(
            code,
            KeyCode::Enter | KeyCode::Char(_) | KeyCode::Delete | KeyCode::Backspace | KeyCode::F(_)
        ),
    }
}

/// A key in an open dialog, which the caller has taken out of `app.modal`: what is not put back
/// is closed. Esc closes every one of them.
fn on_modal_key(app: &mut App, modal: Modal, code: KeyCode) {
    let yes = matches!(code, KeyCode::Enter | KeyCode::Char('y' | 'Y'));
    let no = matches!(code, KeyCode::Esc | KeyCode::Char('n' | 'N'));
    match modal {
        Modal::Help => {
            if ui::help_key(&mut app.help_scroll, code) {
                app.modal = Some(modal);
            }
        }
        Modal::Quit => match code {
            KeyCode::Char('q' | 'Q') | KeyCode::F(10) => app.quit = true,
            _ if yes => app.quit = true,
            _ if no => {}
            _ => app.modal = Some(modal),
        },
        Modal::Remove(node) => {
            if yes {
                let name = app.name_of(node);
                let asked = Asked {
                    what: format!("Removing {name}"),
                    done: Some(format!("Removed {name}")),
                };
                app.rpc(
                    "node_remove",
                    serde_json::json!({ "addr": topics::node_hex(node) }),
                    asked,
                );
            } else if !no {
                app.modal = Some(modal);
            }
        }
        Modal::Rename { node, mut buf, fresh } => match code {
            KeyCode::Esc => {}
            KeyCode::Enter => {
                if !buf.is_empty() && buf != app.name_of(node) {
                    let asked = Asked {
                        what: format!("Renaming {}", app.name_of(node)),
                        done: Some(format!("Renamed to {buf}")),
                    };
                    app.rpc(
                        "node_rename",
                        serde_json::json!({ "addr": topics::node_hex(node), "name": buf }),
                        asked,
                    );
                }
            }
            _ => {
                match code {
                    KeyCode::Backspace => {
                        buf.pop();
                    }
                    // At most 16 *bytes* (the device's limit), printable only; the engine
                    // refuses the rest anyway; refusing here keeps the dialog honest.
                    KeyCode::Char(c) if buf.len() + c.len_utf8() <= 16 && !c.is_control() => buf.push(c),
                    _ => {}
                }
                app.modal = Some(Modal::Rename { node, buf, fresh });
            }
        },
        Modal::ConfirmReveal(node) => {
            if yes {
                let asked = Asked {
                    what: format!("Showing the key of {}", app.name_of(node)),
                    done: None, // the key's own dialog opens with the answer
                };
                app.rpc(
                    "reveal_key",
                    serde_json::json!({ "addr": topics::node_hex(node) }),
                    asked,
                );
            } else if !no {
                app.modal = Some(modal);
            }
        }
        Modal::Key { .. } => {} // any key hides it
        Modal::PairMenu { selected } => match code {
            KeyCode::Enter => start_pairing(app, selected),
            KeyCode::Char(n @ '1'..='3') => start_pairing(app, n as usize - '1' as usize),
            KeyCode::Esc => {}
            _ => {
                let selected = step(Some(selected), dialogs::WAYS.len(), code).unwrap_or(0);
                app.modal = Some(Modal::PairMenu { selected });
            }
        },
        // Esc cancels NOW: the engine closes the device's window and publishes the idle state.
        Modal::PairOta { .. } if code == KeyCode::Esc => {
            let asked = Asked {
                what: "Closing the pairing window".into(),
                done: Some("Pairing cancelled".into()),
            };
            app.rpc("pairing_cancel", serde_json::Value::Null, asked);
        }
        Modal::PairCatch { .. } if code == KeyCode::Esc => {}
        Modal::PairOta { .. } | Modal::PairCatch { .. } => app.modal = Some(modal),
        Modal::PairPorts { ports, selected } => match code {
            KeyCode::Esc => {}
            KeyCode::Enter if selected.is_some() => {
                if let Some(port) = selected.and_then(|i| ports.get(i)) {
                    start_cable(app, port.name.clone());
                }
            }
            _ => {
                let selected = step(selected, ports.len(), code);
                app.modal = Some(Modal::PairPorts { ports, selected });
            }
        },
        Modal::PairRun { port, steps, failed } => match (code, failed.is_some()) {
            // While it runs, Esc hides the dialog; the worker finishes and a notice tells.
            (KeyCode::Esc, _) => {}
            (KeyCode::Enter, true) => start_cable(app, port),
            _ => app.modal = Some(Modal::PairRun { port, steps, failed }),
        },
        Modal::Waiting { node, chosen } => {
            let pending: Vec<(u16, String)> = app
                .node(node)
                .map(|n| n.view.pending.iter().map(|p| (p.r#ref, p.line.clone())).collect())
                .unwrap_or_default();
            let at = pending.iter().position(|p| Some(p.0) == chosen);
            let mut to = step(at, pending.len(), code);
            match code {
                KeyCode::Esc => return,
                KeyCode::Delete | KeyCode::Backspace | KeyCode::Char('x' | 'X') => {
                    if let Some(at) = at {
                        let (r, line) = &pending[at];
                        // On to the next one, or the last one left.
                        to = if at + 1 < pending.len() {
                            Some(at + 1)
                        } else {
                            at.checked_sub(1)
                        };
                        let asked = Asked {
                            what: format!("Taking back `{line}`"),
                            done: Some(format!("Took back `{line}`")),
                        };
                        app.rpc(
                            "queue_drop",
                            serde_json::json!({ "addr": topics::node_hex(node), "ref": r }),
                            asked,
                        );
                    }
                }
                _ => {}
            }
            app.modal = Some(Modal::Waiting {
                node,
                chosen: to.map(|i| pending[i].0),
            });
        }
        Modal::Choose { node, prop, selected } => {
            let names: &[&str] = match prop.ty {
                Type::Enum(names) => names,
                _ => &["off", "on"],
            };
            match code {
                KeyCode::Esc => {}
                KeyCode::Enter => set_value(app, node, prop, names[selected]),
                _ => {
                    let selected = step(Some(selected), names.len(), code).unwrap_or(0);
                    app.modal = Some(Modal::Choose { node, prop, selected });
                }
            }
        }
        Modal::Enter {
            node, prop, mut buf, ..
        } => {
            let mut error = None;
            match code {
                KeyCode::Esc => return,
                KeyCode::Enter => match prop.ty.parse(buf.trim()) {
                    Some(_) => return set_value(app, node, prop, buf.trim()),
                    None => error = Some(format!("{} does not take that", values::label(prop.name))),
                },
                KeyCode::Backspace => {
                    buf.pop();
                }
                KeyCode::Char(c) if !c.is_control() && buf.len() < 16 => buf.push(c),
                _ => {}
            }
            app.modal = Some(Modal::Enter {
                node,
                prop,
                buf,
                error,
            });
        }
    }
}

fn start_pairing(app: &mut App, way: usize) {
    match way {
        0 => {
            let asked = Asked {
                what: "Opening the pairing window".into(),
                done: None, // the dialog shows it
            };
            app.rpc(
                "node_add_ota",
                serde_json::json!({ "window": PAIRING_WINDOW }),
                asked,
            );
            app.modal = Some(Modal::PairOta {
                opened_at: Instant::now(),
                seen_open: false,
            });
        }
        1 => {
            app.last_port_poll = Instant::now();
            app.modal = Some(Modal::PairCatch {
                baseline: poll_ports(&app.port),
                deadline: Instant::now() + Duration::from_secs(PAIRING_WINDOW),
            });
        }
        _ => {
            let ports = poll_ports(&app.port);
            app.modal = Some(Modal::PairPorts {
                selected: (!ports.is_empty()).then_some(0),
                ports,
            });
        }
    }
}

/// A click presses the button under it, chooses a list's entry, goes to a pane; the wheel
/// scrolls the pane under the pointer.
pub(super) fn on_mouse(app: &mut App, m: MouseEvent) {
    if !app.mouse {
        return;
    }
    let (x, y) = (m.column, m.row);
    let hit = |r: &ratatui::layout::Rect| ui::contains(*r, x, y);
    let pane = app.places.panes.iter().find(|(r, _)| hit(r)).map(|&(_, p)| p);
    match m.kind {
        MouseEventKind::ScrollUp | MouseEventKind::ScrollDown => {
            let code = if m.kind == MouseEventKind::ScrollUp {
                KeyCode::Up
            } else {
                KeyCode::Down
            };
            if app.modal.is_some() {
                return on_key(app, code, KeyModifiers::NONE);
            }
            let Some(pane) = pane else { return };
            // A list moves by one entry a notch, a feed by three lines.
            let times = if matches!(pane, Pane::Nodes | Pane::Values) {
                1
            } else {
                3
            };
            for _ in 0..times {
                scroll(app, pane, code);
            }
        }
        MouseEventKind::Down(MouseButton::Left) => {
            if let Some((code, mods)) = ui::pressed(&app.places.buttons, x, y) {
                return on_key(app, code, mods | m.modifiers);
            }
            if app.modal.is_some() {
                let entry = app.places.choices.iter().find(|(r, _)| hit(r)).map(|&(_, i)| i);
                if let Some(i) = entry {
                    choose(app, i);
                }
                return;
            }
            let Some(pane) = pane else { return };
            app.set_focus(pane);
            let node = app.places.nodes.iter().find(|(r, _)| hit(r)).map(|&(_, a)| a);
            let value = app.places.values.iter().find(|(r, _)| hit(r));
            if let Some(addr) = node {
                app.select(addr);
            } else if let Some((_, name)) = value {
                app.value = Some(name.clone());
            }
        }
        _ => {}
    }
}

/// Entry `i` of an open dialog's list was clicked: it is chosen; in the pairing menu it starts.
fn choose(app: &mut App, i: usize) {
    match &mut app.modal {
        Some(Modal::PairMenu { selected }) => {
            *selected = i;
            on_key(app, KeyCode::Enter, KeyModifiers::NONE);
        }
        Some(Modal::PairPorts { selected, .. }) => *selected = Some(i),
        Some(Modal::Choose { selected, .. }) => *selected = i,
        &mut Some(Modal::Waiting { node, .. }) => {
            let chosen = app
                .node(node)
                .and_then(|n| n.view.pending.get(i))
                .map(|p| p.r#ref);
            app.modal = Some(Modal::Waiting { node, chosen });
        }
        _ => {}
    }
}
