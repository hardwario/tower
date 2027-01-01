//! The gateway TUI: the interactive front end of `tower gateway` (the default mode).
//!
//! ```text
//!  1 Nodes: who is on the network      │ 2 Values: what the selected node reports,
//!  6 Radio: the channel's noise, RX/TX │           and what can be set
//!                                      │ 3 Shell: a command line on that node
//!  ────────────────────────────────────┴──────────────────────────────────────────
//!  4 Messages (the MQTT traffic) and 5 Log, one pane with two tabs
//! ```
//!
//! **One node is selected**, and the values, the shell and the message filter are that node's:
//! choosing another in the table changes them all. A terminal too small for the six panes gets
//! the nodes and one other pane under them ([`draw::layout`]).
//!
//! All actions ride the engine's own surfaces ([`FrontendCmd`]: the code paths the MQTT clients
//! hit), so the TUI is a *view* over the bridge, never a second implementation, and what it knows
//! of a node's values it reads from the messages the bridge publishes. The cable pairing runs
//! `tower_mqtt::pair` on a worker thread (the same steps as `tower nodes add --cable`).
//!
//! `mod.rs` holds the state, what the bridge's events do to it and the loop; `keys.rs` the
//! keyboard and the mouse; `draw.rs` the panes, `dialogs.rs` the dialogs, `chart.rs` the radio
//! chart, `course.rs` the one of a measured value; `values.rs` what a property is called and how its
//! value reads.

mod chart;
mod course;
mod dialogs;
mod draw;
mod keys;
#[cfg(test)]
mod tests;
mod values;

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use ratatui::crossterm::event::{self, Event as TermEvent, KeyEventKind};
use ratatui::layout::Rect;

use crate::history::History;
use crate::ui::{self, Buttons, Feed, Field, Notice, Prompt, Seen, ShellLine, Tone};
use tower_host::port::Port;
use tower_mqtt::api::answer::RevealedKey;
use tower_mqtt::api::{Error, Request, Response};
use tower_mqtt::engine::{Event, FrontendCmd, Input, MqttDir, MqttMsg, NodeView, SetFate, SetNews};
use tower_mqtt::pair::{self, InProcess, Progress};
use tower_mqtt::payload::{self, Command, Pairing, QueueState, ShellRsp};
use tower_mqtt::topics::{self, Published};
use tower_protocol::msg::ShellResult;
use tower_protocol::props::Prop;

const LOG_CAP: usize = 2000;
const DIALOG_CAP: usize = 1000;
/// The messages kept, both directions. The filter is a view of them: it never drops one.
const MQTT_CAP: usize = 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Nodes,
    Values,
    Shell,
    Messages,
    Log,
    Radio,
}

impl Pane {
    /// In the order of their numbers, which is the order Tab walks them in.
    const ALL: [Pane; 6] = [
        Pane::Nodes,
        Pane::Values,
        Pane::Shell,
        Pane::Messages,
        Pane::Log,
        Pane::Radio,
    ];

    fn number(self) -> u8 {
        Pane::ALL.iter().position(|p| *p == self).expect("a pane") as u8 + 1
    }

    fn name(self) -> &'static str {
        match self {
            Pane::Nodes => "Nodes",
            Pane::Values => "Values",
            Pane::Shell => "Shell",
            Pane::Messages => "Messages",
            Pane::Log => "Log",
            Pane::Radio => "Radio",
        }
    }

    fn next(self) -> Pane {
        Pane::ALL[usize::from(self.number()) % Pane::ALL.len()]
    }

    fn previous(self) -> Pane {
        Pane::ALL[(usize::from(self.number()) + Pane::ALL.len() - 2) % Pane::ALL.len()]
    }
}

/// A box over the panes that wants an answer (drawn by `dialogs.rs`, its keys in `keys.rs`).
enum Modal {
    Help,
    /// Quitting stops the bridge, so it is asked about.
    Quit,
    Remove(u32),
    Rename {
        node: u32,
        field: Field,
        /// The node was paired just now: the dialog says so and offers the name.
        fresh: bool,
        /// Why the name typed is not taken.
        error: Option<String>,
    },
    ConfirmReveal(u32),
    Key {
        node: u32,
        key: String,
        shown: Instant,
    },
    /// How to pair: over the air, a cable plugged in now, a port from the list.
    PairMenu {
        selected: usize,
    },
    /// The over-the-air window is open: the countdown comes from `App::pairing`; Esc cancels.
    PairOta {
        opened_at: Instant,
        seen_open: bool,
    },
    /// Waiting for a NEW serial device to appear (baseline = the ports at entry); the first
    /// newcomer is paired. 60 s or Esc.
    PairCatch {
        baseline: Vec<Port>,
        deadline: Instant,
    },
    /// Pick a port from the live list: new ports append at the end. The selection stays on its
    /// port; when that is unplugged nothing is selected, so Enter never pairs the board that moved
    /// into its row.
    PairPorts {
        ports: Vec<Port>,
        selected: Option<usize>,
    },
    /// The cable-pairing worker is running against `port`; its steps stream in. A failure stays
    /// until dismissed.
    PairRun {
        port: String,
        steps: Vec<String>,
        failed: Option<String>,
    },
    /// What waits for a node. The chosen entry is kept by what it is: the ones before it leave the
    /// list as the node takes them.
    Waiting {
        node: u32,
        chosen: Option<Waits>,
    },
    /// Set a property to one of its names.
    Choose {
        node: u32,
        prop: &'static Prop,
        selected: usize,
    },
    /// How a measured value moved.
    Course {
        node: u32,
        prop: &'static Prop,
    },
    /// Set a property to a number.
    Enter {
        node: u32,
        prop: &'static Prop,
        field: Field,
        error: Option<String>,
    },
}

/// Something that waits for a node.
#[derive(Clone, PartialEq, Eq)]
enum Waits {
    /// A value set, by its property.
    Set(String),
    /// A command, by its place in the gateway's queue.
    Command(u16),
}

impl Modal {
    /// The node it is about.
    fn node(&self) -> Option<u32> {
        match self {
            Modal::Remove(node)
            | Modal::ConfirmReveal(node)
            | Modal::Rename { node, .. }
            | Modal::Key { node, .. }
            | Modal::Waiting { node, .. }
            | Modal::Choose { node, .. }
            | Modal::Course { node, .. }
            | Modal::Enter { node, .. } => Some(*node),
            _ => None,
        }
    }
}

/// A node of the registry.
struct Node {
    view: NodeView,
}

impl Node {
    fn addr(&self) -> u32 {
        self.view.addr
    }

    /// Its name, or its address while it has none.
    fn title(&self) -> String {
        if self.view.name.is_empty() {
            topics::node_hex(self.view.addr)
        } else {
            self.view.name.clone()
        }
    }

    /// For how many seconds it has been silent at the Unix time `now`; `None`: always, since the
    /// gateway started.
    fn silent(&self, now: u64) -> Option<u64> {
        self.view.last_seen.map(|ts| now.saturating_sub(ts))
    }
}

/// A value set here that the node has not reported back yet.
struct Wanted {
    /// As it is sent: `on`, `21.5`, `#00ff00`.
    value: String,
    since: Instant,
    /// The node has reported the old value since: that report was on its way already. The next one
    /// that differs is the answer.
    crossed: bool,
}

impl Wanted {
    /// With its unit, for a sentence.
    fn shown(&self, prop: &Prop) -> String {
        match values::unit(Some(prop)) {
            "" => self.value.clone(),
            unit => format!("{} {unit}", self.value),
        }
    }
}

/// The last value of one property, as the bridge published it.
struct Reading {
    json: serde_json::Value,
    at: Instant,
    /// An event's running count; `None` for a state.
    count: Option<u32>,
    /// What it was in every report, this one included, where it is a number.
    course: course::Course,
}

/// A live cable-pairing worker: its progress feed, and the return path for the bridge's answers it is
/// waiting for (those to an id that begins with [`pair::RPC_ID`]).
struct CableSession {
    progress: Receiver<Progress>,
    answers: Sender<Response>,
    port: String,
    /// What it said so far, for its dialog when that is opened again.
    steps: Vec<String>,
}

/// What was asked of the bridge, for the notice its answer becomes.
struct Asked {
    /// `Renaming kitchen`, named when it fails.
    what: String,
    done: Done,
}

/// What an answer that says yes is for.
enum Done {
    /// To be told: `Renamed to pantry`.
    Say(String),
    /// It shows by itself.
    Shows,
    /// A node's key, for its dialog.
    Key(u32),
}

/// What the frame drew where, for the mouse.
#[derive(Default)]
struct Places {
    /// The panes, and before them the tabs of the ones sharing an area.
    panes: Vec<(Rect, Pane)>,
    nodes: Vec<(Rect, u32)>,
    values: Vec<(Rect, String)>,
    /// The entries of an open dialog's list.
    choices: Vec<(Rect, usize)>,
    buttons: Buttons,
}

struct App {
    events: Receiver<Event>,
    input: Sender<Input>,
    prefix: String,
    port: String,
    /// The broker, as the header names it.
    broker: String,
    /// The dongle is a simulated one (`--simulate`).
    simulated: bool,
    quit: bool,
    focus: Pane,
    /// What the shared area shows: the pane focused last of those that share it (see
    /// [`draw::layout`]).
    activity: Pane,
    lower: Pane,
    /// The focused pane fills the whole body.
    zoom: bool,
    /// Mouse capture: click and scroll here; off, the terminal's own text selection works.
    mouse: bool,
    serial_up: bool,
    mqtt_up: bool,
    nodes: Vec<Node>,
    /// The selected node's address.
    selected: Option<u32>,
    /// The node that was selected, and left the network while its shell or its values had the
    /// focus. Nothing is selected then: what was meant for it must not reach its neighbour.
    lost: Option<u32>,
    readings: HashMap<u32, BTreeMap<String, Reading>>,
    /// Values set here and not reported back yet.
    wanted: HashMap<(u32, &'static str), Wanted>,
    /// The property selected in the Values pane, by its name (rows come and go as the node
    /// reports); `None` until the pane had the focus.
    value: Option<String>,
    dialogs: HashMap<u32, Feed<ShellLine>>,
    /// Per-node partial shell line: the tail of a chunk that ended mid-line, keyed by the
    /// response id it belongs to.
    shell_partial: HashMap<u32, (String, String)>,
    prompt: Prompt,
    log: Feed<(String, String)>,
    /// The broker traffic, both directions, each with the time it was seen.
    messages: Feed<(String, MqttMsg)>,
    /// Only the selected node's messages are shown.
    only_selected: bool,
    chart: chart::RadioChart,
    pairing: Option<Pairing>,
    modal: Option<Modal>,
    seen: Seen<Modal>,
    /// How far down the help is, where it is higher than the screen.
    help_scroll: u16,
    notice: Option<Notice>,
    next_req: u64,
    asked: HashMap<String, Asked>,
    cable: Option<CableSession>,
    /// Last serial-port enumeration (the pairing dialogs poll at 1 Hz).
    last_port_poll: Instant,
    places: Places,
    /// Frames drawn, what the spinners turn by.
    tick: u64,
    /// The time of day for a feed's line (the tests hold it still).
    clock: fn() -> String,
    /// And Unix time.
    now: fn() -> u64,
}

/// What the TUI is told about the bridge it fronts.
pub(crate) struct Bridge {
    pub events: Receiver<Event>,
    pub input: Sender<Input>,
    pub prefix: String,
    pub port: String,
    pub broker: String,
    pub simulated: bool,
}

/// Whether the Messages pane shows `m` with that filter ([`App::message_filter`]): a node's own
/// messages, and what the radio says about it (`radio/tx`).
fn shows(prefix: &str, filter: Option<Option<u32>>, m: &MqttMsg) -> bool {
    let Some(node) = filter else { return true };
    if topics::node_of(prefix, &m.topic) == node {
        return true;
    }
    let of_radio = m
        .topic
        .strip_prefix(prefix)
        .is_some_and(|t| t.starts_with("radio/"));
    let Some(node) = node.filter(|_| of_radio) else {
        return false;
    };
    let addr = topics::node_hex(node);
    m.payload.windows(addr.len()).any(|w| w == addr.as_bytes())
}

impl App {
    fn new(bridge: Bridge, history: History) -> App {
        App {
            events: bridge.events,
            input: bridge.input,
            prefix: bridge.prefix,
            port: bridge.port,
            broker: bridge.broker,
            simulated: bridge.simulated,
            quit: false,
            focus: Pane::Nodes,
            activity: Pane::Messages,
            lower: Pane::Values,
            zoom: false,
            mouse: true,
            serial_up: true,
            mqtt_up: false,
            nodes: Vec::new(),
            selected: None,
            lost: None,
            readings: HashMap::new(),
            wanted: HashMap::new(),
            value: None,
            dialogs: HashMap::new(),
            shell_partial: HashMap::new(),
            prompt: Prompt::new(history),
            log: Feed::new(LOG_CAP),
            messages: Feed::new(MQTT_CAP),
            only_selected: false,
            chart: chart::RadioChart::default(),
            pairing: None,
            modal: None,
            seen: Seen::new(),
            help_scroll: 0,
            notice: None,
            next_req: 0,
            asked: HashMap::new(),
            cable: None,
            last_port_poll: Instant::now(),
            places: Places::default(),
            tick: 0,
            clock: ui::clock,
            now: ui::unix_now,
        }
    }

    fn node(&self, addr: u32) -> Option<&Node> {
        self.nodes.iter().find(|n| n.addr() == addr)
    }

    fn selected_node(&self) -> Option<&Node> {
        self.node(self.selected?)
    }

    /// The node's name for a sentence (its address when it has none, or is gone).
    fn name_of(&self, addr: u32) -> String {
        self.node(addr)
            .map_or_else(|| topics::node_hex(addr), Node::title)
    }

    fn reading(&self, addr: u32, prop: &str) -> Option<&Reading> {
        self.readings.get(&addr)?.get(prop)
    }

    /// What waits for a node, in words: the values that it has not taken, or not reported yet, then
    /// the commands.
    fn waits_of(&self, addr: u32) -> Vec<(Waits, String)> {
        let of_node = self.wanted.iter().filter(|((a, _), _)| *a == addr);
        let mut sets: Vec<(&str, String)> = of_node.map(|((_, prop), w)| (*prop, w.value.clone())).collect();
        let mut commands = Vec::new();
        for entry in self.node(addr).iter().flat_map(|n| &n.view.queue) {
            let text = match &entry.what {
                // Set by another client: of two values of one property the one set here counts, as
                // it takes the other's place or is replaced by it.
                Command::Set { prop, value } => {
                    if !sets.iter().any(|(set, _)| set == prop) {
                        sets.push((prop, values::plain(value)));
                    }
                    continue;
                }
                // The node has it, and only its answer is missing.
                Command::Shell { .. } if entry.state == QueueState::Delivered => continue,
                Command::Shell { line, .. } => line.clone(),
                Command::Time => "the time, which it asked for".into(),
                Command::Describe => "the question what it can do".into(),
            };
            commands.extend(entry.r#ref.map(|at| (Waits::Command(at), text)));
        }
        let mut all: Vec<_> = sets
            .into_iter()
            .map(|(prop, value)| {
                let text = format!("{} → {value}", values::label(prop));
                (Waits::Set(prop.to_string()), text)
            })
            .collect();
        all.sort_by(|a, b| a.1.cmp(&b.1));
        all.extend(commands);
        all
    }

    fn pairing_open(&self) -> bool {
        self.pairing.as_ref().is_some_and(Pairing::is_open)
    }

    fn set_focus(&mut self, pane: Pane) {
        self.focus = pane;
        if matches!(pane, Pane::Messages | Pane::Log) {
            self.activity = pane;
        }
        if pane != Pane::Nodes {
            self.lower = pane;
        } else if self.selected_node().is_none() {
            self.select_near(self.selected.or(self.lost));
        }
    }

    /// Select the node that took the place of `addr` in the list (which is in the order of the
    /// addresses), or the last one; the first one for `None`.
    fn select_near(&mut self, addr: Option<u32>) {
        let next = self.nodes.iter().find(|n| Some(n.addr()) >= addr);
        if let Some(addr) = next.or(self.nodes.last()).map(Node::addr) {
            self.select(addr);
        }
    }

    fn select(&mut self, addr: u32) {
        self.lost = None;
        if self.selected != Some(addr) {
            let before = self.message_filter();
            self.selected = Some(addr);
            self.value = None;
            self.refilter(before);
        }
    }

    fn say(&mut self, tone: Tone, text: impl Into<String>) {
        self.notice = Some(Notice::new(tone, text));
    }

    fn push_log(&mut self, line: impl Into<String>) {
        self.log.push(((self.clock)(), line.into()), true);
    }

    fn dialog_push(&mut self, node: u32, line: ShellLine) {
        self.dialogs
            .entry(node)
            .or_insert_with(|| Feed::new(DIALOG_CAP))
            .push(line, true);
    }

    /// Flush a node's pending partial shell line (a terminal event ends the stream).
    fn shell_flush(&mut self, node: u32) {
        if let Some((_, p)) = self.shell_partial.remove(&node)
            && !p.is_empty()
        {
            self.dialog_push(node, ShellLine::Text(p));
        }
    }

    /// Ask the bridge; its answer becomes a notice.
    fn rpc(&mut self, request: Request, what: String, done: Done) {
        self.next_req += 1;
        let id = format!("tui-{}", self.next_req);
        self.asked.insert(id.clone(), Asked { what, done });
        let _ = self.input.send(Input::Frontend(FrontendCmd::Rpc { id, request }));
    }

    /// The node whose messages the Messages pane shows; `None`: every message.
    fn message_filter(&self) -> Option<Option<u32>> {
        self.only_selected.then_some(self.selected)
    }

    /// The filter was `before`: a view that is held stays where it is.
    fn refilter(&mut self, before: Option<Option<u32>>) {
        let (prefix, after) = (&self.prefix, self.message_filter());
        self.messages.refilter(
            |(_, m)| shows(prefix, before, m),
            |(_, m)| shows(prefix, after, m),
        );
    }

    fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Log(l) => self.push_log(l),
            Event::Set(news) => self.on_set_news(&news),
            Event::Link { serial_up, mqtt_up } => {
                if self.serial_up && !serial_up {
                    self.say(Tone::Bad, "The dongle is gone; waiting for it to come back");
                } else if !self.serial_up && serial_up {
                    self.say(Tone::Good, "The dongle is back");
                }
                self.serial_up = serial_up;
                self.mqtt_up = mqtt_up;
            }
            // The header names it, and the cable pickers leave it out.
            Event::SerialPort(port) => self.port = port,
            Event::Registry(nodes) => self.on_registry(nodes),
            Event::Shell { node, rsp } => self.on_shell(node, rsp),
            Event::Radio(sample) => self.chart.push(sample),
            Event::Mqtt(m) => self.on_message(m),
            Event::Pairing(p) => self.on_pairing(p),
            Event::Rpc(rsp) => self.on_rpc(rsp),
        }
    }

    /// The node's report confirms a set. One that will not reach the node has none, and the arrow to
    /// the new value must not stay. The bridge checks what this screen has checked already, so it is
    /// rare: the value waited too long, or another program took it back.
    fn on_set_news(&mut self, news: &SetNews) {
        self.push_log(news.to_string());
        let SetFate::Rejected(why) = &news.fate else {
            return;
        };
        let table = self.node(news.node).and_then(|n| n.view.table);
        let Some(prop) = table.and_then(|t| t.prop_named(&news.prop)) else {
            return;
        };
        let key = (news.node, prop.name);
        let value = prop.ty.parse(&values::plain(&news.value));
        // Another client's set of the property is not this one.
        if self
            .wanted
            .get(&key)
            .is_some_and(|w| prop.ty.parse(&w.value) == value)
        {
            self.wanted.remove(&key);
            self.say(
                Tone::Bad,
                format!("{} is not set: {why}", values::label(prop.name)),
            );
        }
    }

    fn on_registry(&mut self, nodes: Vec<NodeView>) {
        let mut nodes: Vec<Node> = nodes.into_iter().map(|view| Node { view }).collect();
        nodes.sort_by_key(Node::addr);
        // What the selected node is called, if it was there until now.
        let was = self.selected_node().map(Node::title);
        // And the one a dialog is about (a node paired just now is not in the list yet).
        let asked = self.modal.as_ref().and_then(Modal::node);
        let asked = asked
            .and_then(|addr| self.node(addr))
            .map(|n| (n.addr(), n.title()));
        self.nodes = nodes;
        self.readings
            .retain(|addr, _| self.nodes.iter().any(|n| n.addr() == *addr));
        // A value set that the node had before needs no report of its own; the next full one, a
        // heartbeat away at most, ends the wait (twice that, as one may get lost).
        let limits: HashMap<u32, u64> = self
            .nodes
            .iter()
            .map(|n| (n.addr(), 2 * self.heartbeat(n.addr())))
            .collect();
        self.wanted
            .retain(|(addr, _), w| limits.get(addr).is_some_and(|l| w.since.elapsed().as_secs() < *l));
        self.settle_selection(was);
        if let Some((_, name)) = asked.filter(|(addr, _)| self.node(*addr).is_none()) {
            self.modal = None;
            // The next one, about its neighbour, is not read because this one was.
            self.seen.drawn(None);
            self.say(Tone::Warn, format!("{name} is no longer on the network"));
        }
    }

    /// The nodes changed. The selection stays on its node; when that is gone, the one that took
    /// its place is selected, but not under a command being typed or a value about to be changed.
    /// `was`: the name of the selected node, if it was in the list before.
    fn settle_selection(&mut self, was: Option<String>) {
        if let Some(back) = self.lost.filter(|addr| self.node(*addr).is_some()) {
            return self.select(back);
        }
        match (self.selected, was) {
            (Some(_), _) if self.selected_node().is_some() => {}
            // Just paired: the list with it is on its way.
            (Some(_), None) => {}
            (Some(addr), Some(name)) if matches!(self.focus, Pane::Shell | Pane::Values) => {
                self.selected = None;
                self.lost = Some(addr);
                self.say(Tone::Warn, format!("{name} is no longer on the network"));
            }
            (None, _) if self.lost.is_some() => {}
            (selected, _) => {
                self.selected = None;
                self.select_near(selected);
            }
        }
    }

    fn on_shell(&mut self, node: u32, rsp: ShellRsp) {
        // It did not run, or nobody can tell: what came of the reply stands as it is.
        if let Some(error) = rsp.lost() {
            self.shell_flush(node);
            self.dialog_push(node, ShellLine::Trouble(error.to_string()));
            return;
        }
        // Chunks split at BYTE offsets (the 56 B radio payload), not at line breaks: a line can
        // straddle two chunks. Collect them and break on real newlines only; the remainder waits
        // for the next chunk (or the end).
        let mut buf = match self.shell_partial.remove(&node) {
            Some((id, p)) if id == rsp.id => p,
            // A different command's tail was left behind: flush it.
            Some((_, p)) => {
                if !p.is_empty() {
                    self.dialog_push(node, ShellLine::Text(p));
                }
                String::new()
            }
            None => String::new(),
        };
        buf.push_str(&rsp.text);
        while let Some(i) = buf.find('\n') {
            let line: String = buf.drain(..=i).collect();
            let line = line.trim_end_matches(['\n', '\r']);
            self.dialog_push(node, ShellLine::Text(line.to_string()));
        }
        if rsp.done {
            if !buf.is_empty() {
                self.dialog_push(node, ShellLine::Text(buf));
            }
            // What it printed tells that it worked; a command that prints nothing says so.
            if let Some(error) = rsp.nodes_error() {
                self.dialog_push(node, ShellLine::Trouble(error.to_string()));
            } else if rsp.chunk == 0 && rsp.text.is_empty() {
                self.dialog_push(node, ShellLine::Done(ShellResult::Ok));
            }
        } else {
            self.shell_partial.insert(node, (rsp.id, buf));
        }
    }

    /// A message crossed the broker link: it goes to the feed, and what a node reports in it to
    /// the node's values.
    fn on_message(&mut self, m: MqttMsg) {
        let published = topics::classify_published(&self.prefix, &m.topic);
        if m.dir == MqttDir::Out {
            match &published {
                Published::State(addr, prop) | Published::Setting(addr, prop) => {
                    self.on_state(*addr, prop, &m.payload);
                }
                Published::Event(addr, prop) => self.on_prop_event(*addr, prop, &m.payload),
                _ => {}
            }
        }
        // Two of these a second are the Radio pane's chart, and would leave nothing else to see.
        if published == Published::Radio(topics::Radio::Rssi) {
            return;
        }
        let shown = shows(&self.prefix, self.message_filter(), &m);
        self.messages.push(((self.clock)(), m), shown);
    }

    fn on_state(&mut self, addr: u32, prop: &str, payload: &[u8]) {
        let known = self.readings.entry(addr).or_default();
        // An empty payload clears the topic: the node runs another app now, or is removed.
        let Ok(state) = serde_json::from_slice::<payload::State>(payload) else {
            known.remove(prop);
            return;
        };
        let mut course = known.remove(prop).map(|r| r.course).unwrap_or_default();
        let at = Instant::now();
        if let Some(value) = state.value.as_f64() {
            course.push(at, value);
        }
        let value = values::plain(&state.value);
        let reading = Reading {
            json: state.value,
            at,
            count: None,
            course,
        };
        known.insert(prop.to_string(), reading);
        self.on_answer(addr, prop, &value);
    }

    /// The node reported `prop`: the end of a set that waits for it, told when it is what was set.
    fn on_answer(&mut self, addr: u32, prop: &str, value: &str) {
        let known = self.node(addr).and_then(|n| n.view.table);
        let Some(prop) = known.and_then(|t| t.prop_named(prop)) else {
            return;
        };
        let Some(wanted) = self.wanted.get_mut(&(addr, prop.name)) else {
            return;
        };
        if prop.ty.parse(value) == prop.ty.parse(&wanted.value) {
            let text = format!(
                "{}: {} is {}",
                self.name_of(addr),
                values::label(prop.name),
                self.wanted[&(addr, prop.name)].shown(prop)
            );
            self.say(Tone::Good, text);
        } else if !std::mem::replace(&mut wanted.crossed, true) {
            return;
        }
        self.wanted.remove(&(addr, prop.name));
    }

    fn on_prop_event(&mut self, addr: u32, prop: &str, payload: &[u8]) {
        if let Ok(ev) = serde_json::from_slice::<payload::PropEvent>(payload) {
            let reading = Reading {
                json: ev.value,
                at: Instant::now(),
                count: Some(ev.count),
                course: course::Course::default(),
            };
            self.readings
                .entry(addr)
                .or_default()
                .insert(prop.to_string(), reading);
        }
    }

    fn on_pairing(&mut self, p: Pairing) {
        let was_open = self.pairing_open();
        let joined = p.joined.as_deref().and_then(topics::parse_node_hex);
        let idle = !p.is_open();
        let refused = self.pairing.as_ref().and_then(Pairing::refused_node);
        self.pairing = Some(p);
        if !idle || !(was_open || joined.is_some()) {
            return;
        }
        let waiting = matches!(self.modal, Some(Modal::PairOta { .. }));
        match joined {
            Some(addr) => self.on_paired(addr, waiting),
            None => {
                self.push_log("pairing window closed");
                if waiting {
                    self.modal = None;
                    let why = refused.map_or(String::new(), |addr| {
                        format!(": {} is in the list already", self.name_of(addr))
                    });
                    self.say(
                        Tone::Warn,
                        format!("No node joined{why}; the pairing window is closed"),
                    );
                }
            }
        }
    }

    /// A node joined, over the air or over a cable. `ask`: its dialog is open, so it goes on with
    /// the name; otherwise a notice tells.
    fn on_paired(&mut self, addr: u32, ask: bool) {
        self.push_log(format!("paired {}", topics::node_hex(addr)));
        if self.node(addr).is_some() {
            self.select(addr);
        } else {
            self.selected = Some(addr); // the registry with it is on its way
        }
        if ask {
            self.modal = Some(Modal::Rename {
                node: addr,
                field: Field::new(self.node(addr).map(|n| n.view.name.clone()).unwrap_or_default()),
                fresh: true,
                error: None,
            });
        } else {
            self.say(Tone::Good, format!("Paired {}", self.name_of(addr)));
        }
    }

    fn on_rpc(&mut self, rsp: Response) {
        // Only this process's own requests are answered here: the engine routes responses by the origin
        // of the request, so an MQTT client can't inject one (not even by minting a `tui-…` id).
        // Among ours, the prefix picks the consumer: a cable-pairing worker's is handed through.
        if rsp.id.starts_with(pair::RPC_ID) {
            if let Some(c) = &self.cable {
                let _ = c.answers.send(rsp);
            }
            return;
        }
        let Some(Asked { what, done }) = self.asked.remove(&rsp.id) else {
            return;
        };
        let end = match done {
            Done::Key(node) => rsp.into_result::<RevealedKey>().map(|revealed| {
                self.modal = Some(Modal::Key {
                    node,
                    key: revealed.key.reveal(),
                    shown: Instant::now(),
                });
            }),
            Done::Say(text) => rsp
                .into_result::<serde_json::Value>()
                .map(|_| self.say(Tone::Good, text)),
            Done::Shows => rsp.into_result::<serde_json::Value>().map(drop),
        };
        if let Err(why) = end {
            self.on_refused(&what, &why);
        }
    }

    fn on_refused(&mut self, what: &str, why: &Error) {
        // An opening pairing dialog has nothing to wait for.
        if matches!(self.modal, Some(Modal::PairOta { seen_open: false, .. })) {
            self.modal = None;
        }
        self.push_log(format!("{what} failed: {why}"));
        self.say(Tone::Bad, format!("{what} failed: {why}"));
    }
}

pub(crate) fn run(bridge: Bridge) -> Result<()> {
    let mut app = App::new(bridge, History::load());
    let mut terminal = ui::enter().context("`--service` runs the gateway without its screen")?;
    let res = run_loop(&mut terminal, &mut app);
    ui::leave();
    res
}

/// How long the loop waits for a key between looks at the bridge's events.
const POLL: Duration = Duration::from_millis(33);
/// Without a key or an event the screen is drawn again this often: ages, countdowns, spinners.
const REDRAW: Duration = Duration::from_millis(200);

fn run_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> Result<()> {
    let mut drawn: Option<Instant> = None;
    while !app.quit {
        let mut changed = drawn.is_none_or(|at| at.elapsed() >= REDRAW);
        loop {
            match app.events.try_recv() {
                Ok(ev) => app.on_event(ev),
                Err(TryRecvError::Empty) => break,
                // Its thread is gone: the last values would stand here as if all were well.
                Err(TryRecvError::Disconnected) => bail!("the bridge stopped unexpectedly"),
            }
            changed = true;
        }
        // Hide a revealed key after 30 s: screens get walked away from.
        if let Some(Modal::Key { shown, .. }) = &app.modal
            && shown.elapsed().as_secs() >= dialogs::KEY_SHOWN_FOR
        {
            app.modal = None;
        }
        if app.notice.as_ref().is_some_and(Notice::over) {
            app.notice = None;
        }
        tick_pairing(app);
        if changed {
            terminal.draw(|f| draw::ui(f, app))?;
            app.tick += 1;
            drawn = Some(Instant::now());
        }
        // Every key already typed, then the redraw: a burst of typing (or a paste) lands at once.
        let mut wait = POLL;
        while event::poll(wait)? {
            wait = Duration::ZERO;
            match event::read()? {
                TermEvent::Key(key) if key.kind != KeyEventKind::Release => {
                    keys::on_key(app, key.code, key.modifiers);
                }
                TermEvent::Mouse(m) => keys::on_mouse(app, m),
                TermEvent::Paste(text) => keys::on_paste(app, &text),
                _ => {}
            }
            drawn = None;
            if app.quit {
                break;
            }
        }
    }
    Ok(())
}

/// USB serial ports minus the gateway's own (a node can't be on OUR port).
fn poll_ports(own: &str) -> Vec<Port> {
    tower_host::port::usb_ports()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p.name != own)
        .collect()
}

/// Launch the cable-pairing worker against `port` and switch to the progress view.
fn start_cable(app: &mut App, port: String) {
    let (reports, progress) = std::sync::mpsc::channel();
    let (answers, receiver) = std::sync::mpsc::channel();
    let bridge = InProcess {
        frontend: app.input.clone(),
        answers: receiver,
    };
    if let Err(e) = pair::in_background(port.clone(), bridge, reports) {
        return app.say(Tone::Bad, format!("Pairing over the cable did not start: {e}"));
    }
    app.cable = Some(CableSession {
        progress,
        answers,
        port: port.clone(),
        steps: Vec::new(),
    });
    app.modal = Some(Modal::PairRun {
        port,
        steps: Vec::new(),
        failed: None,
    });
}

/// Per-turn pairing housekeeping: the cable worker's progress, a window that never opened, the
/// catch window's newcomer and its end, the port list.
fn tick_pairing(app: &mut App) {
    let mut msgs = Vec::new();
    if let Some(c) = &app.cable {
        while let Ok(m) = c.progress.try_recv() {
            msgs.push(m);
        }
    }
    for m in msgs {
        on_cable(app, m);
    }
    // The window did not open: the request was refused or lost.
    if let Some(Modal::PairOta { opened_at, seen_open }) = &mut app.modal {
        let open = app.pairing.as_ref().is_some_and(Pairing::is_open);
        *seen_open |= open;
        if !*seen_open && opened_at.elapsed().as_secs() >= 5 {
            app.modal = None;
            app.say(Tone::Bad, "The gateway did not open the pairing window");
        }
    }
    let poll_due = app.last_port_poll.elapsed().as_secs() >= 1;
    if let Some(Modal::PairCatch { baseline, deadline }) = &app.modal {
        if Instant::now() >= *deadline {
            app.modal = None;
            app.say(Tone::Warn, "No new board was plugged in within a minute");
        } else if poll_due && let Some(p) = poll_ports(&app.port).into_iter().find(|p| !baseline.contains(p))
        {
            start_cable(app, p.name);
        }
    }
    if poll_due {
        if let Some(Modal::PairPorts { ports, selected }) = &mut app.modal {
            update_ports(ports, selected, poll_ports(&app.port));
        }
        app.last_port_poll = Instant::now();
    }
}

/// The list of ports as it is now (see [`Modal::PairPorts`]).
fn update_ports(ports: &mut Vec<Port>, selected: &mut Option<usize>, current: Vec<Port>) {
    let first = ports.is_empty();
    let chosen = selected.and_then(|i| ports.get(i)).map(|p| p.name.clone());
    ports.retain(|p| current.contains(p));
    for p in current {
        if !ports.contains(&p) {
            ports.push(p);
        }
    }
    *selected = if first && !ports.is_empty() {
        Some(0)
    } else {
        chosen.and_then(|name| ports.iter().position(|p| p.name == name))
    };
}

fn on_cable(app: &mut App, m: Progress) {
    match m {
        Progress::Step(step) => {
            let s = step.to_string();
            if let Some(c) = &mut app.cable {
                c.steps.push(s.clone());
            }
            if let Some(Modal::PairRun { steps, .. }) = &mut app.modal {
                steps.push(s);
            }
        }
        Progress::Ended(Ok(paired)) => {
            app.cable = None;
            let ask = matches!(app.modal, Some(Modal::PairRun { .. }));
            app.on_paired(paired.addr, ask);
        }
        Progress::Ended(Err(e)) => {
            let e = e.to_string();
            app.cable = None;
            app.push_log(format!("cable pairing failed: {e}"));
            if let Some(Modal::PairRun { failed, .. }) = &mut app.modal {
                *failed = Some(e);
            } else {
                app.say(Tone::Bad, format!("Pairing over the cable failed: {e}"));
            }
        }
    }
}
