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
//! `tower_mqtt::pair` on a worker thread (the same five steps as `tower nodes add --port`).
//!
//! `mod.rs` holds the state, what the bridge's events do to it and the loop; `keys.rs` the
//! keyboard and the mouse; `draw.rs` the panes, `dialogs.rs` the dialogs, `chart.rs` the radio
//! chart; `values.rs` what a property is called and how its value reads.

mod chart;
mod dialogs;
mod draw;
mod keys;
#[cfg(test)]
mod tests;
mod values;

use std::collections::{BTreeMap, HashMap};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::crossterm::event::{self, Event as TermEvent, KeyEventKind};
use ratatui::layout::Rect;

use crate::EXIT_OK;
use crate::history::History;
use crate::ui::{self, Buttons, Feed, Notice, Prompt, ShellLine, Tone};
use tower_mqtt::engine::{Event, FrontendCmd, Input, MqttDir, MqttMsg, NodeView};
use tower_mqtt::pair::{self, CableMsg, GwParams};
use tower_mqtt::payload::Pairing;
use tower_mqtt::topics::{self, Published};

const LOG_CAP: usize = 2000;
const DIALOG_CAP: usize = 1000;
/// The messages kept, both directions. The filter is a view of them: it never drops one.
const MQTT_CAP: usize = 1000;
/// How long an over-the-air pairing window stays open, in seconds.
const PAIRING_WINDOW: u64 = 60;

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
        buf: String,
        /// The node was paired just now: the dialog says so and offers the name.
        fresh: bool,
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
        baseline: Vec<String>,
        deadline: Instant,
    },
    /// Pick a port from the live list. The list only GROWS (new ports append at the end;
    /// positions never shuffle under the cursor); a removed port is the one exception.
    PairPorts {
        ports: Vec<String>,
        selected: usize,
    },
    /// The cable-pairing worker is running against `port`; its steps stream in. A failure stays
    /// until dismissed.
    PairRun {
        port: String,
        steps: Vec<String>,
        failed: Option<String>,
    },
    /// The commands waiting for a node.
    Waiting {
        node: u32,
        selected: usize,
    },
    /// Set a property to one of its names.
    Choose {
        node: u32,
        prop: &'static tower_protocol::props::Prop,
        selected: usize,
    },
    /// Set a property to a number.
    Enter {
        node: u32,
        prop: &'static tower_protocol::props::Prop,
        buf: String,
        error: Option<String>,
    },
}

/// A node of the registry, with the moment it was last heard (the registry gives an age, which
/// goes stale between its refreshes).
struct Node {
    view: NodeView,
    heard: Option<Instant>,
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
}

/// The last value of one property, as the bridge published it.
struct Reading {
    json: serde_json::Value,
    at: Instant,
    /// An event's running count; `None` for a state.
    count: Option<u32>,
}

/// A live cable-pairing worker: its progress feed, and the return path for the engine RPC
/// responses it is waiting on (`tui-cbl-*` ids are forwarded here).
struct CableSession {
    rx: Receiver<CableMsg>,
    rpc_tx: Sender<tower_mqtt::payload::RpcResponse>,
}

/// What was asked of the bridge, for the notice its answer becomes.
struct Asked {
    /// `Renaming kitchen`, named when it fails.
    what: String,
    /// `Renamed to pantry`, said when it is done; nothing for what shows by itself.
    done: Option<String>,
}

/// What the frame drew where, for the mouse.
#[derive(Default)]
struct Places {
    /// The panes, and before them the tabs of the ones sharing an area.
    panes: Vec<(Rect, Pane)>,
    nodes: Vec<(Rect, u32)>,
    values: Vec<(Rect, usize)>,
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
    readings: HashMap<u32, BTreeMap<String, Reading>>,
    /// Values set here and not reported back yet, as text.
    wanted: HashMap<(u32, &'static str), (String, Instant)>,
    /// The selected row of the Values pane.
    value_row: usize,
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
    notice: Option<Notice>,
    next_req: u64,
    asked: HashMap<String, Asked>,
    /// This gateway's network parameters (for the cable-pairing worker).
    gw: GwParams,
    cable: Option<CableSession>,
    /// Last serial-port enumeration (the pairing dialogs poll at 1 Hz).
    last_port_poll: Instant,
    places: Places,
    /// Frames drawn, what the spinners turn by.
    tick: u64,
    /// The time of day for a feed's line (the tests hold it still).
    clock: fn() -> String,
}

/// What the TUI is told about the bridge it fronts.
pub(crate) struct Bridge {
    pub events: Receiver<Event>,
    pub input: Sender<Input>,
    pub prefix: String,
    pub port: String,
    pub broker: String,
    pub simulated: bool,
    pub gw: GwParams,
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
            readings: HashMap::new(),
            wanted: HashMap::new(),
            value_row: 0,
            dialogs: HashMap::new(),
            shell_partial: HashMap::new(),
            prompt: Prompt::new(history),
            log: Feed::new(LOG_CAP),
            messages: Feed::new(MQTT_CAP),
            only_selected: false,
            chart: chart::RadioChart::default(),
            pairing: None,
            modal: None,
            notice: None,
            next_req: 0,
            asked: HashMap::new(),
            gw: bridge.gw,
            cable: None,
            last_port_poll: Instant::now(),
            places: Places::default(),
            tick: 0,
            clock: ui::clock,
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

    fn pairing_open(&self) -> bool {
        self.pairing.as_ref().is_some_and(|p| p.state == "open")
    }

    fn set_focus(&mut self, pane: Pane) {
        self.focus = pane;
        if matches!(pane, Pane::Messages | Pane::Log) {
            self.activity = pane;
        }
        if pane != Pane::Nodes {
            self.lower = pane;
        }
    }

    fn select(&mut self, addr: u32) {
        if self.selected != Some(addr) {
            self.selected = Some(addr);
            self.value_row = 0;
            if self.only_selected {
                self.messages.go_live(); // the view's items changed
            }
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
    fn rpc(&mut self, op: &str, params: serde_json::Value, asked: Asked) {
        self.next_req += 1;
        let id = format!("tui-{}", self.next_req);
        self.asked.insert(id.clone(), asked);
        let _ = self.input.send(Input::Frontend(FrontendCmd::Rpc(
            tower_mqtt::payload::RpcRequest {
                id,
                op: op.into(),
                params,
            },
        )));
    }

    /// Whether the Messages pane shows a message on `topic`.
    fn message_shown(&self, topic: &str) -> bool {
        !self.only_selected || topics::node_of(&self.prefix, topic) == self.selected
    }

    fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Log(l) => {
                self.on_refused_set(&l);
                self.push_log(l);
            }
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

    /// A set has no answer of its own: the node's report confirms it, and a refusal is a line of
    /// the log. The bridge checks what this screen has checked already, so it is rare (its queue
    /// for the node is full), but the arrow to the new value must not stay.
    fn on_refused_set(&mut self, line: &str) {
        let parts = line
            .strip_prefix("refusing set ")
            .and_then(|rest| rest.split_once(": "))
            .and_then(|(what, why)| Some((what.split_once(" on ")?, why)));
        let Some(((prop, addr), why)) = parts else { return };
        let addr = topics::parse_node_hex(addr);
        let before = self.wanted.len();
        self.wanted.retain(|(a, p), _| (Some(*a), *p) != (addr, prop));
        if self.wanted.len() < before {
            self.say(Tone::Bad, format!("{} is not set: {why}", values::label(prop)));
        }
    }

    fn on_registry(&mut self, nodes: Vec<NodeView>) {
        let now = Instant::now();
        let mut nodes: Vec<Node> = nodes
            .into_iter()
            .map(|view| {
                let seen = view
                    .last_seen
                    .and_then(|s| now.checked_sub(Duration::from_secs(s.into())));
                // What was heard since is newer than the registry's count.
                let heard = seen.max(self.node(view.addr).and_then(|n| n.heard));
                Node { view, heard }
            })
            .collect();
        nodes.sort_by_key(Node::addr);
        // The selection stays on its node; when that is gone, on the one that took its place.
        let at = self
            .nodes
            .iter()
            .position(|n| Some(n.addr()) == self.selected)
            .unwrap_or(0);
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
            .retain(|(addr, _), (_, since)| limits.get(addr).is_some_and(|l| since.elapsed().as_secs() < *l));
        if self.selected_node().is_none() {
            self.selected = None;
            let next = self
                .nodes
                .get(at.min(self.nodes.len().saturating_sub(1)))
                .map(Node::addr);
            if let Some(addr) = next {
                self.select(addr);
            }
        }
    }

    fn on_shell(&mut self, node: u32, rsp: tower_mqtt::payload::ShellRsp) {
        if let Some(err) = rsp.error {
            self.shell_flush(node);
            self.dialog_push(node, ShellLine::Trouble(err));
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
            if rsp.result != 0 || (rsp.chunk == 0 && rsp.text.is_empty()) {
                self.dialog_push(node, ShellLine::Done(rsp.result));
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
                Published::State(addr, prop) => self.on_state(*addr, prop, &m.payload),
                Published::Event(addr, prop) => self.on_prop_event(*addr, prop, &m.payload),
                Published::Uplink(addr) => self.heard(*addr),
                _ => {}
            }
        }
        // Two of these a second are the Radio pane's chart, and would leave nothing else to see.
        if published == Published::Radio(topics::Radio::Rssi) {
            return;
        }
        let shown = self.message_shown(&m.topic);
        self.messages.push(((self.clock)(), m), shown);
    }

    fn heard(&mut self, addr: u32) {
        if let Some(n) = self.nodes.iter_mut().find(|n| n.addr() == addr) {
            n.heard = Some(Instant::now());
        }
    }

    fn on_state(&mut self, addr: u32, prop: &str, payload: &[u8]) {
        let known = self.readings.entry(addr).or_default();
        // An empty payload clears the topic: the node runs another app now, or is removed.
        let Ok(state) = serde_json::from_slice::<tower_mqtt::payload::State>(payload) else {
            known.remove(prop);
            return;
        };
        let reading = Reading {
            json: state.value,
            at: Instant::now(),
            count: None,
        };
        known.insert(prop.to_string(), reading);
        self.wanted.retain(|(a, p), _| (*a, *p) != (addr, prop));
    }

    fn on_prop_event(&mut self, addr: u32, prop: &str, payload: &[u8]) {
        if let Ok(ev) = serde_json::from_slice::<tower_mqtt::payload::PropEvent>(payload) {
            let reading = Reading {
                json: ev.value,
                at: Instant::now(),
                count: Some(ev.count),
            };
            self.readings
                .entry(addr)
                .or_default()
                .insert(prop.to_string(), reading);
            self.heard(addr);
        }
    }

    fn on_pairing(&mut self, p: Pairing) {
        let was_open = self.pairing_open();
        let joined = p.joined.as_deref().and_then(topics::parse_node_hex);
        let idle = p.state == "idle";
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
                    self.say(Tone::Warn, "No node joined; the pairing window is closed");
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
                buf: self.node(addr).map(|n| n.view.name.clone()).unwrap_or_default(),
                fresh: true,
            });
        } else {
            self.say(Tone::Good, format!("Paired {}", self.name_of(addr)));
        }
    }

    fn on_rpc(&mut self, rsp: tower_mqtt::payload::RpcResponse) {
        // Only this process's own RPCs arrive here: the engine routes responses by the origin of
        // the request, so an MQTT client can't inject one (not even by minting a `tui-…` id).
        // Among ours, the prefix picks the consumer: a cable-pairing worker's is handed through.
        if rsp.id.starts_with("tui-cbl-") {
            if let Some(c) = &self.cable {
                let _ = c.rpc_tx.send(rsp);
            }
            return;
        }
        let asked = self.asked.remove(&rsp.id);
        if !rsp.ok {
            let why = rsp.error.unwrap_or_else(|| "the gateway refused".into());
            let what = asked.map_or_else(|| "The request".into(), |a| a.what);
            self.push_log(format!("{what} failed: {why}"));
            // An opening pairing dialog has nothing to wait for.
            if matches!(self.modal, Some(Modal::PairOta { seen_open: false, .. })) {
                self.modal = None;
            }
            self.say(Tone::Bad, format!("{what} failed: {why}"));
        } else if let Some(key) = rsp.data.get("key").and_then(|v| v.as_str()) {
            let node = rsp
                .data
                .get("addr")
                .and_then(|v| v.as_str())
                .and_then(topics::parse_node_hex)
                .unwrap_or(0);
            self.modal = Some(Modal::Key {
                node,
                key: key.to_string(),
                shown: Instant::now(),
            });
        } else if let Some(done) = asked.and_then(|a| a.done) {
            self.say(Tone::Good, done);
        }
    }
}

pub(crate) fn run(bridge: Bridge) -> Result<u8> {
    let mut app = App::new(bridge, History::load());
    let mut terminal = ratatui::init();
    // Clicks and the wheel need mouse events; released with the terminal below.
    let _ = ratatui::crossterm::execute!(std::io::stdout(), event::EnableMouseCapture);
    let res = run_loop(&mut terminal, &mut app);
    let _ = ratatui::crossterm::execute!(std::io::stdout(), event::DisableMouseCapture);
    ratatui::restore();
    res.map(|()| EXIT_OK)
}

/// How long the loop waits for a key between looks at the bridge's events.
const POLL: Duration = Duration::from_millis(33);
/// Without a key or an event the screen is drawn again this often: ages, countdowns, spinners.
const REDRAW: Duration = Duration::from_millis(200);

fn run_loop(terminal: &mut ratatui::DefaultTerminal, app: &mut App) -> Result<()> {
    let mut drawn: Option<Instant> = None;
    while !app.quit {
        let mut changed = drawn.is_none_or(|at| at.elapsed() >= REDRAW);
        while let Ok(ev) = app.events.try_recv() {
            app.on_event(ev);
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
fn poll_ports(own: &str) -> Vec<String> {
    tower_host::port::usb_ports()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p != own)
        .collect()
}

/// Launch the cable-pairing worker against `port` and switch to the progress view.
fn start_cable(app: &mut App, port: String) {
    let (ptx, prx) = std::sync::mpsc::channel();
    let (rtx, rrx) = std::sync::mpsc::channel();
    pair::spawn(port.clone(), app.gw, app.input.clone(), rrx, ptx);
    app.cable = Some(CableSession { rx: prx, rpc_tx: rtx });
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
        while let Ok(m) = c.rx.try_recv() {
            msgs.push(m);
        }
    }
    for m in msgs {
        on_cable(app, m);
    }
    // The window did not open: the request was refused or lost.
    if let Some(Modal::PairOta { opened_at, seen_open }) = &mut app.modal {
        let open = app.pairing.as_ref().is_some_and(|p| p.state == "open");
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
            start_cable(app, p);
        }
    }
    if poll_due {
        if let Some(Modal::PairPorts { ports, selected }) = &mut app.modal {
            let current = poll_ports(&app.port);
            ports.retain(|p| current.contains(p));
            for p in current {
                if !ports.contains(&p) {
                    ports.push(p);
                }
            }
            *selected = (*selected).min(ports.len().saturating_sub(1));
        }
        app.last_port_poll = Instant::now();
    }
}

fn on_cable(app: &mut App, m: CableMsg) {
    match m {
        CableMsg::Progress(s) => {
            if let Some(Modal::PairRun { steps, .. }) = &mut app.modal {
                steps.push(s);
            }
        }
        CableMsg::Done { addr } => {
            app.cable = None;
            let ask = matches!(app.modal, Some(Modal::PairRun { .. }));
            app.on_paired(addr, ask);
        }
        CableMsg::Failed(e) => {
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
