//! The keyboard and the mouse of the gateway TUI.

use std::time::{Duration, Instant};

use ratatui::crossterm::event::{self, KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use tower_mqtt::engine::{FrontendCmd, Input};
use tower_mqtt::payload::ShellReq;
use tower_mqtt::topics;
use tower_protocol::props::{self, Access, Prop, Type};

use super::{
    App, Asked, Modal, Node, PAIRING_WINDOW, Pane, Waits, Wanted, dialogs, poll_ports, start_cable, values,
};
use crate::ui::{self, Field, ShellLine, Tone, Typed};

pub(super) fn on_key(app: &mut App, code: KeyCode, mods: KeyModifiers) {
    if mods.contains(KeyModifiers::CONTROL) && code == KeyCode::Char('c') {
        return interrupt(app);
    }
    if let Some(modal) = app.modal.take() {
        if answers(&modal, code) && !app.seen.read(&modal) {
            app.seen.stray();
            app.modal = Some(modal);
        } else {
            on_modal_key(app, modal, code, mods);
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
    // While a line is typed the letters are its own; the function keys work anyway, and Tab while
    // the line is empty: in one that is begun it completes, as in every shell. (It went on to the
    // next pane once, where the rest of the command were single letters that do something.)
    let typing = app.focus == Pane::Shell;
    match code {
        KeyCode::Tab if typing && app.prompt.search.is_some() => return on_shell_key(app, code, mods),
        KeyCode::Tab if typing && !app.prompt.line.is_empty() => return complete(app),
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
                let node = n.addr();
                let chosen = app.waits_of(node).first().map(|w| w.0);
                app.modal = Some(Modal::Waiting { node, chosen });
            }
        }
        // Only where the node itself is selected: over a value "delete" would mean the value. And
        // not Backspace, which means "correct what I typed".
        KeyCode::Char('x' | 'X') | KeyCode::Delete if app.focus == Pane::Nodes => {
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

/// Ctrl-C ends what is at hand, as in any shell: the search, the line being typed, the dialog; with
/// nothing at hand the program, which is asked about, as it stops the gateway for everybody. Once
/// more agrees.
fn interrupt(app: &mut App) {
    match app.modal {
        Some(Modal::Quit) => app.quit = true,
        Some(_) => on_key(app, KeyCode::Esc, KeyModifiers::NONE),
        None if app.focus == Pane::Shell && app.prompt.interrupt() => {}
        None => app.modal = Some(Modal::Quit),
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
    let before = app.message_filter();
    app.only_selected = !app.only_selected && app.selected.is_some();
    app.refilter(before);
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
            field: Field::new(n.view.name.clone()),
            fresh: false,
            error: None,
        });
    }
}

fn ask_key(app: &mut App) {
    if let Some(n) = app.selected_node() {
        app.modal = Some(Modal::ConfirmReveal(n.addr()));
    }
}

/// Enter on a value: a switch turns, a name is chosen from a list, a number typed, and what is
/// measured shows how it moved.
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
    if values::is_measured(prop) {
        return app.modal = Some(Modal::Course { node, prop });
    }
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
        Some(wanted) => Some(wanted.value.clone()),
        None => app
            .reading(node, prop.name)
            .map(|r| values::typed(Some(prop), &r.json)),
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
                field: Field::new(now.unwrap_or_default()),
                error: None,
            });
        }
    }
}

/// Send the new value; the row shows it next to the old one until the node reports it, and only
/// that is told as done.
fn set_value(app: &mut App, node: u32, prop: &'static Prop, value: &str) {
    let _ = app.input.send(Input::Frontend(FrontendCmd::Set {
        node,
        prop: prop.name.to_string(),
        value: value.as_bytes().to_vec(),
    }));
    let wanted = Wanted {
        value: value.to_string(),
        since: Instant::now(),
        crossed: false,
    };
    let (name, what, value) = (app.name_of(node), values::label(prop.name), wanted.shown(prop));
    app.wanted.insert((node, prop.name), wanted);
    let text = if app.node(node).is_some_and(|n| n.view.sleeping) {
        format!("{name}: {what} will be {value} at its next report")
    } else {
        format!("{name}: setting {what} to {value}")
    };
    app.say(Tone::Info, text);
}

/// Tab in a line that is begun: the newest command run before that begins the same, else what the
/// node's `help` listed, as far as that is one way.
fn complete(app: &mut App) {
    if app.prompt.complete() {
        return;
    }
    let line = app.prompt.line.clone();
    let dialog = app.selected.and_then(|n| app.dialogs.get(&n));
    let mut listed: Vec<&str> = dialog
        .into_iter()
        .flat_map(ui::Feed::iter)
        .filter_map(|l| match l {
            ShellLine::Text(text) => crate::highlight::listed(text),
            _ => None,
        })
        .filter(|c| c.len() > line.len() && c.starts_with(&line))
        .collect();
    listed.sort_unstable();
    listed.dedup();
    let common: String = match listed[..] {
        [] => String::new(),
        // In their order the first and the last differ the most.
        [first, .., last] => {
            let same = first.chars().zip(last.chars()).take_while(|(a, b)| a == b);
            same.map(|(a, _)| a).collect()
        }
        [one] => one.to_string(),
    };
    let text = match listed[..] {
        [] => "Nothing listed here begins like this; help lists the commands".to_string(),
        [_] => String::new(),
        // They differ from here on: what each goes on with.
        _ => {
            let word = common.rfind(' ').map_or(0, |i| i + 1);
            let rest: Vec<&str> = listed.iter().map(|c| &c[word..]).collect();
            rest.join(", ")
        }
    };
    if common.len() > line.len() {
        app.prompt.take(common);
    }
    if !text.is_empty() {
        app.say(Tone::Info, text);
    }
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
    if ui::is_goodbye(&line) {
        app.prompt.interrupt();
        return app.say(Tone::Info, "Esc leaves the shell, F10 stops the gateway");
    }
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
        Modal::Help | Modal::Key { .. } | Modal::Course { .. } => false,
        Modal::Rename { .. } | Modal::Enter { .. } => code == KeyCode::Enter,
        _ => matches!(
            code,
            KeyCode::Enter | KeyCode::Char(_) | KeyCode::Delete | KeyCode::F(_)
        ),
    }
}

/// Why `node` cannot be called `name`, where that is known here; the bridge checks the rest.
fn name_taken(app: &App, node: u32, name: &str) -> Option<String> {
    if name.is_empty() {
        return Some("Type a name, or press Esc.".into());
    }
    let same = |n: &&Node| n.addr() != node && n.view.name.to_lowercase() == name.to_lowercase();
    let other = app.nodes.iter().find(same)?;
    Some(format!(
        "{} is called \"{}\" already.",
        topics::node_hex(other.addr()),
        other.view.name
    ))
}

fn rename(app: &mut App, node: u32, name: &str) {
    let old = app.name_of(node);
    if name == old {
        return;
    }
    let asked = Asked {
        what: format!("Renaming {old}"),
        // The old one, too: it is the only way back from a name typed by mistake.
        done: Some(format!("Renamed {old} to {name}")),
    };
    app.rpc(
        "node_rename",
        serde_json::json!({ "addr": topics::node_hex(node), "name": name }),
        asked,
    );
}

/// Take back something that waits for `node`; `what` it is in words.
fn take_back(app: &mut App, node: u32, waits: Waits, what: &str) {
    match waits {
        Waits::Set(prop) => {
            let _ = app.input.send(Input::Frontend(FrontendCmd::TakeBack {
                node,
                prop: prop.to_string(),
            }));
            app.wanted.remove(&(node, prop));
            let stays = app
                .reading(node, prop)
                .map(|r| values::text(known_prop(app, node, prop), &r.json));
            let text = match stays {
                Some(value) => format!("{}: {} stays {value}", app.name_of(node), values::label(prop)),
                None => format!("Took back {what}"),
            };
            app.say(Tone::Good, text);
        }
        Waits::Command(item) => {
            let asked = Asked {
                what: format!("Taking back `{what}`"),
                done: Some(format!("Took back `{what}`")),
            };
            app.rpc(
                "queue_drop",
                serde_json::json!({ "addr": topics::node_hex(node), "ref": item }),
                asked,
            );
        }
    }
}

fn known_prop(app: &App, node: u32, prop: &str) -> Option<&'static Prop> {
    props::kind(&app.node(node)?.view.kind)?.prop_named(prop)
}

/// A key in an open dialog, which the caller has taken out of `app.modal`: what is not put back
/// is closed. Esc closes every one of them.
fn on_modal_key(app: &mut App, modal: Modal, code: KeyCode, mods: KeyModifiers) {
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
        // Enter keeps it: there is no way back, and a word typed without looking ends in one.
        Modal::Remove(node) => {
            if matches!(code, KeyCode::Char('y' | 'Y')) {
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
            } else if !no && code != KeyCode::Enter {
                app.modal = Some(modal);
            }
        }
        Modal::Rename {
            node,
            mut field,
            fresh,
            ..
        } => {
            let mut error = None;
            match code {
                KeyCode::Esc => return,
                KeyCode::Enter => match name_taken(app, node, field.text().trim()) {
                    None => return rename(app, node, field.text().trim()),
                    why => error = why,
                },
                // The device's limit; the engine refuses a longer one anyway, refusing it here
                // keeps the dialog honest.
                _ => field.key(code, mods, 16),
            }
            app.modal = Some(Modal::Rename {
                node,
                field,
                fresh,
                error,
            });
        }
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
            let waits = app.waits_of(node);
            let at = waits.iter().position(|w| Some(w.0) == chosen);
            let mut to = step(at, waits.len(), code);
            match code {
                KeyCode::Esc => return,
                KeyCode::Delete | KeyCode::Char('x' | 'X') => {
                    if let Some(at) = at {
                        // On to the next one, or the last one left.
                        to = if at + 1 < waits.len() {
                            Some(at + 1)
                        } else {
                            at.checked_sub(1)
                        };
                        take_back(app, node, waits[at].0, &waits[at].1);
                    }
                }
                _ => {}
            }
            app.modal = Some(Modal::Waiting {
                node,
                chosen: to.map(|i| waits[i].0),
            });
        }
        // The arrows go on to the other measured values, everything else closes it.
        Modal::Course { node, prop } => {
            let (rows, _) = app.rows();
            let measured: Vec<_> = rows
                .iter()
                .filter_map(|r| r.prop)
                .filter(|p| values::is_measured(p))
                .collect();
            let at = measured.iter().position(|p| p.name == prop.name);
            if matches!(code, KeyCode::Up | KeyCode::Down)
                && let Some(to) = step(at, measured.len(), code)
            {
                app.value = Some(measured[to].name.to_string());
                app.modal = Some(Modal::Course {
                    node,
                    prop: measured[to],
                });
            }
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
            node,
            prop,
            mut field,
            ..
        } => {
            let mut error = None;
            match code {
                KeyCode::Esc => return,
                KeyCode::Enter => match values::parse(prop, field.text()) {
                    Some(rgb) if values::is_color(prop) => {
                        return set_value(app, node, prop, &format!("0x{rgb:06x}"));
                    }
                    Some(_) => {
                        let value = field.text().trim().replace(',', ".");
                        return set_value(app, node, prop, &value);
                    }
                    None => {
                        error = Some(format!(
                            "{} takes {}, not \"{}\"",
                            values::label(prop.name),
                            values::takes(prop),
                            field.text().trim()
                        ));
                    }
                },
                _ => field.key(code, mods, 16),
            }
            app.modal = Some(Modal::Enter {
                node,
                prop,
                field,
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
            let chosen = app.waits_of(node).get(i).map(|w| w.0);
            app.modal = Some(Modal::Waiting { node, chosen });
        }
        _ => {}
    }
}
