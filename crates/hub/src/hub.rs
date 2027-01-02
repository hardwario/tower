//! The hub thread: the service's one writer. Every other thread (the supervisor, the link, the
//! service's handles) sends it a [`HubMsg`]; it updates the [`ServiceState`], tells the
//! [`Observer`], and answers the requests. One std channel instead of a select over several: the
//! messages are few and small, and a 250 ms receive timeout is the clock of the answer deadlines
//! and the periodic refresh.
//!
//! What lives exactly as long as this thread: the data folder's lock, the link, the supervisor
//! (through the stop flag) and every answer still owed. The thread starts them and ends them, on
//! a clean stop and on a panic alike ([`Hub::run`]).

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use rumqttc::QoS;
use serde::de::DeserializeOwned;
use tower_mqtt::api::request::ANSWER_WITHIN;
use tower_mqtt::api::{Request, Response};
use tower_mqtt::config::{Identity, Server};
use tower_mqtt::login::Credentials;
use tower_mqtt::payload::{self, RpcRequest};
use tower_mqtt::tls::{self, Target};
use tower_mqtt::topics::{self, Published};
use tower_rules::{Ended, Engine, Input, Output, PropRef, Rule, RuleId};

use crate::api;
use crate::console::{self, Ask, Board, ConsoleLink, ConsoleState};
use crate::dashboard;
use crate::error::Error;
use crate::flows::{self, FlowsState, FlowsWhy};
use crate::lines::now_ms;
use crate::link::{self, Link};
use crate::lock::InstanceLock;
use crate::mqtt_log::{self, Direction};
use crate::msg::{HubMsg, LinkEvent, Reply};
use crate::observer::Observer;
use crate::property;
use crate::radio;
use crate::rules::{self, RuleNews, RuleSaid};
use crate::said::Said;
use crate::service::ServiceHandle;
use crate::settings::{GatewayMode, Settings, login};
use crate::simulate::SimRequest;
use crate::state::{EventSample, GatewayState, LinkState, LostWhy, NodeState, ServiceState, StateSample};
use crate::supervisor;

/// The observer's periodic refresh.
const REFRESH_EVERY: Duration = Duration::from_secs(5);

/// No news for this long: all the nodes there are have come.
const SETTLED_AFTER: Duration = Duration::from_secs(1);

/// How long the broker's echo of our own publish is waited for: the link subscribes to the topics
/// it publishes to (MQTT 3.1.1 has no "no local"), so each comes back once; the feed already holds
/// it as ours.
const ECHO_WITHIN: Duration = Duration::from_secs(5);

/// The requests waiting for the gateway's answer, by request id. Each is answered once: by the
/// answer, by its timeout or by the lost link. One still here when the hub thread ends is
/// dropped with it, which its caller reads as the stop (`ServiceHandle::ask`), so no caller
/// waits forever.
#[derive(Default)]
struct PendingRpcs(HashMap<String, PendingRpc>);

struct PendingRpc {
    deadline: Instant,
    reply: Reply<serde_json::Value>,
}

impl PendingRpcs {
    fn insert(&mut self, id: String, deadline: Instant, reply: Reply<serde_json::Value>) {
        self.0.insert(id, PendingRpc { deadline, reply });
    }

    /// Whether request `id` is one of ours and still waits.
    fn waits(&self, id: &str) -> bool {
        self.0.contains_key(id)
    }

    /// The end of request `id`: `result` goes to its caller.
    fn answer(&mut self, id: &str, result: Result<serde_json::Value, Error>) {
        if let Some(rpc) = self.0.remove(id) {
            let _ = rpc.reply.send(result);
        }
    }

    /// Every request whose answer time ran out by `now` answers [`Error::Timeout`].
    fn expire(&mut self, now: Instant) {
        let expired: Vec<String> = self
            .0
            .iter()
            .filter(|(_, rpc)| rpc.deadline <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            self.answer(&id, Err(Error::Timeout));
        }
    }

    /// Every request answers `error` (the link dropped: their answers are lost with it).
    fn fail_all(&mut self, error: &Error) {
        for (_, rpc) in self.0.drain() {
            let _ = rpc.reply.send(Err(error.clone()));
        }
    }
}

/// Sets the service's stop flag when dropped: a local of [`Hub::run`], so the flag is set
/// however the hub thread ends, a panic included.
struct StopGuard(Arc<AtomicBool>);

impl Drop for StopGuard {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct Hub {
    state: Arc<ServiceState>,
    observer: Arc<dyn Observer>,
    /// For the supervisor and the links this thread starts.
    tx: Sender<HubMsg>,
    sim: Option<Sender<SimRequest>>,
    /// The gateway's supervisor; `None` when its thread could not start.
    supervisor: Option<supervisor::Handle>,
    /// The open console, if one is, the board of the last one, and the number of its `ConsoleSaid`.
    console: Option<console::Handle>,
    console_board: Option<Board>,
    console_generation: u64,
    /// Node-RED's thread, from the first time the user wants it, and the broker its flows use.
    flows: Option<flows::Handle>,
    flows_mqtt: flows::Mqtt,
    /// The normalized prefix the link reads.
    prefix: String,
    /// Stopped when replaced and when the thread ends (its `Drop`).
    link: Option<Link>,
    generation: u64,
    connected: bool,
    /// The link reads the app's own broker, on which no gateway runs.
    no_gateway: bool,
    /// When the last news of which nodes there are came: after a new link or a new start of the gateway they
    /// all come within a moment.
    news_at: Instant,
    /// The retained node data, as the broker has it; a node's `NodeState` is built from these
    /// once its registry row is there (the retained topics come in any order).
    registry: BTreeMap<u32, payload::Node>,
    states: BTreeMap<u32, Said>,
    queues: BTreeMap<u32, Vec<payload::Queued>>,
    /// The newest time each node was heard at.
    heard: BTreeMap<u32, u64>,
    /// The rules at work, and by which of them a property was set last, until its node answers.
    rules: Engine,
    set_by: BTreeMap<PropRef, RuleId>,
    noise: radio::Noise,
    rpcs: PendingRpcs,
    /// This run's RPC id prefix and counter.
    rpc_session: String,
    next_rpc: u64,
    /// Topics whose payload could not be read: each is logged once.
    warned: HashSet<String>,
    /// What we published lately, to know the broker's echo (topic, payload, when).
    sent: VecDeque<(String, Vec<u8>, Instant)>,
    /// The API server (MCP), dropped after the answers still owed (`rpcs`), so a tool call
    /// waiting for one gets its `Stopped` out before the server stops.
    api: api::Host,
    /// The data folder's lock, held exactly as long as this thread may write into the folder
    /// (the settings): released when the thread ends, last of all it owns.
    _lock: InstanceLock,
}

/// What the hub thread runs.
type Run = Box<dyn FnOnce() + Send>;

impl Hub {
    /// Start the hub thread, which owns `lock` from here on. Nothing else is started here: the
    /// thread itself starts the supervisor or the remote link ([`Hub::start`]), so a thread that
    /// cannot be spawned leaves nothing running and the folder free.
    pub(crate) fn spawn(
        state: Arc<ServiceState>,
        observer: Arc<dyn Observer>,
        lock: InstanceLock,
        tx: Sender<HubMsg>,
        rx: Receiver<HubMsg>,
    ) -> std::io::Result<JoinHandle<()>> {
        Self::spawn_with(state, observer, lock, tx, rx, |run| {
            std::thread::Builder::new().name("hub".into()).spawn(run)
        })
    }

    /// [`spawn`](Self::spawn) with the thread's start as a parameter (a test's fails).
    fn spawn_with(
        state: Arc<ServiceState>,
        observer: Arc<dyn Observer>,
        lock: InstanceLock,
        tx: Sender<HubMsg>,
        rx: Receiver<HubMsg>,
        spawn: impl FnOnce(Run) -> std::io::Result<JoinHandle<()>>,
    ) -> std::io::Result<JoinHandle<()>> {
        let mut session = [0u8; 3];
        let _ = getrandom::fill(&mut session);
        let mut rules = Engine::default();
        rules.set_rules(&state.read().rules);
        let before = state.history.last().unwrap_or_else(|e| {
            tracing::warn!("the nodes' last values: {e}");
            BTreeMap::new()
        });
        let states: BTreeMap<u32, Said> = (before
            .into_iter()
            .map(|(addr, values)| (addr, Said::before(values))))
        .collect();
        let hub = Hub {
            prefix: topics::normalize_prefix(&state.settings().prefix),
            state,
            observer,
            tx,
            sim: None,
            supervisor: None,
            console: None,
            console_board: None,
            console_generation: 0,
            flows: None,
            flows_mqtt: flows::Mqtt::default(),
            link: None,
            generation: 0,
            connected: false,
            no_gateway: false,
            news_at: Instant::now(),
            registry: BTreeMap::new(),
            heard: (states
                .iter()
                .filter_map(|(addr, said)| Some((*addr, said.newest()?))))
            .collect(),
            states,
            queues: BTreeMap::new(),
            rules,
            set_by: BTreeMap::new(),
            noise: radio::Noise::default(),
            rpcs: PendingRpcs::default(),
            rpc_session: session.iter().map(|b| format!("{b:02x}")).collect(),
            next_rpc: 0,
            warned: HashSet::new(),
            sent: VecDeque::new(),
            api: api::Host::default(),
            _lock: lock,
        };
        spawn(Box::new(move || hub.run(rx)))
    }

    fn run(mut self, rx: Receiver<HubMsg>) {
        // However this thread ends, the service counts as stopped: the supervisor ends and a
        // device action refuses. A panic (an observer's callback) unwinds through here too, and
        // drops what the clean end below drops.
        let stopped = StopGuard(self.state.stopped.clone());
        self.start();
        let mut refreshed = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(HubMsg::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.rpcs.expire(Instant::now());
            self.tell_rules(None);
            if refreshed.elapsed() >= REFRESH_EVERY {
                refreshed = Instant::now();
                self.observer.refresh(&self.state);
            }
        }
        // The end, in this order. The stop is known (a call that waits for a node sees it and
        // answers `Stopped`). Then the requests still queued are dropped with the channel, and
        // no new one can be sent. The gateway ends next: a program that exits right after would
        // otherwise cut it off, and the dongle would restart as its port closes (so would the board of an
        // open console). Then the hub itself,
        // its fields in their order: its link stops,
        // the answers still owed are dropped, the API server stops (it gives the answers in flight
        // a moment to leave), and the data folder is released last, when nothing can write into
        // it any more. Every reply dropped here reads as `Error::Stopped` to its caller.
        drop(stopped);
        drop(rx);
        if let Some(console) = self.console.take() {
            console.end();
        }
        if let Some(supervisor) = self.supervisor.take() {
            supervisor.wait();
        }
        // It began to end with the stop flag, beside the gateway.
        if let Some(flows) = self.flows.take() {
            flows.wait();
        }
        self.state.history.end();
        drop(self);
    }

    /// What the service runs with, started by the thread that ends it: the supervisor, which runs
    /// the gateway in local mode, the link to the remote broker in remote mode, and the API server
    /// when the settings turn it on.
    fn start(&mut self) {
        self.sync_api();
        let settings = self.state.settings();
        match supervisor::spawn(&self.state, self.tx.clone()) {
            Ok(supervisor) => self.supervisor = Some(supervisor),
            Err(e) => {
                tracing::warn!("starting the gateway's supervisor: {e}");
                self.supervise(settings.clone());
            }
        }
        match settings.gateway.mode {
            // The link follows the broker (`BrokerReady`).
            GatewayMode::Local => self.flows_mqtt = expected_broker(&settings),
            GatewayMode::Remote => self.connect_remote(&settings),
        }
        self.sync_flows();
    }

    /// Hand newer settings to the supervisor: it starts the gateway again with them, or leaves it
    /// stopped in remote mode.
    fn supervise(&mut self, settings: Arc<Settings>) {
        let mode = settings.gateway.mode;
        let taken = (self.supervisor.as_ref()).is_some_and(|supervisor| supervisor.retune(settings));
        if !taken && mode == GatewayMode::Local {
            self.set_gateway(GatewayState::Lost {
                why: LostWhy::Other,
                error: "the gateway's supervisor does not run: start the app again".into(),
            });
        }
    }

    /// Whether the gateway runs here. In remote mode the supervisor may still say something of the
    /// local gateway it is stopping, which no longer counts.
    fn is_local(&self) -> bool {
        self.state.settings().gateway.mode == GatewayMode::Local
    }

    fn handle(&mut self, msg: HubMsg) {
        match msg {
            HubMsg::Gateway(gateway) => {
                if self.is_local() {
                    self.set_gateway(gateway);
                }
            }
            HubMsg::Broker(broker) => {
                self.state.write().broker = broker.clone();
                self.observer.broker(&self.state, &broker);
            }
            HubMsg::GatewayLog(line) => {
                self.state.push_gateway_log(&line);
                self.observer.gateway_log(&self.state, &line);
            }
            HubMsg::BrokerReady {
                addr,
                started,
                gateway,
            } => {
                if self.is_local() {
                    self.connect_local(addr, &started);
                    self.no_gateway = !gateway;
                }
            }
            HubMsg::BrokerLeft => {
                if self.is_local() {
                    self.disconnect();
                }
            }
            HubMsg::Link { generation, event } if generation == self.generation => self.on_link(event),
            HubMsg::Link { .. } => {}
            HubMsg::AskGateway { request, reply } => self.ask_gateway(&request, reply),
            HubMsg::SaveSettings {
                settings,
                base,
                reply,
            } => {
                // A save made over settings that changed meanwhile would put back what changed.
                let stale = base.is_some_and(|base| !Arc::ptr_eq(&base, &self.state.settings()));
                let _ = reply.send(if stale {
                    Err(Error::SettingsChanged)
                } else {
                    self.save_settings(*settings)
                });
            }
            HubMsg::Publish {
                topic,
                payload,
                qos,
                retain,
                reply,
            } => {
                let _ = reply.send(self.publish(&topic, payload, qos, retain));
            }
            HubMsg::SimReady(sim) => self.sim = Some(sim),
            HubMsg::Simulate { cmd, reply } => {
                let not = |why: &str| Err(Error::Invalid(why.into()));
                match &self.sim {
                    _ if !self.state.simulated => drop(reply.send(not("the service does not simulate"))),
                    None => drop(reply.send(not("the simulated gateway is not running yet"))),
                    Some(sim) => {
                        if let Err(std::sync::mpsc::SendError((_, reply))) = sim.send((cmd, reply)) {
                            let _ = reply.send(not("the simulated gateway is not running"));
                        }
                    }
                }
            }
            HubMsg::ClearMqttLog { reply } => {
                self.state.mqtt_ring().clear();
                let _ = reply.send(Ok(()));
            }
            HubMsg::OpenConsole { board, reply } => {
                let _ = reply.send(self.open_console(board));
            }
            HubMsg::CloseConsole { reply } => {
                self.console = None;
                self.set_console(None);
                let _ = reply.send(Ok(()));
            }
            HubMsg::AskConsole(ask) => self.ask_console(ask),
            HubMsg::ClearConsole { reply } => {
                self.state.console_log().clear();
                let _ = reply.send(Ok(()));
            }
            HubMsg::ConsoleSaid {
                generation,
                state,
                said,
            } if generation == self.console_generation && self.console.is_some() => {
                let new = self.state.console_log().push(said);
                self.state.write().console = Some(state.clone());
                self.observer.console(&self.state, Some(&state), &new);
            }
            HubMsg::ConsoleSaid { .. } => {}
            HubMsg::Flows(flows) => self.set_flows(flows),
            HubMsg::FlowsLog(new) => {
                let new = self.state.flows_lines().push(new);
                self.observer.flows_log(&self.state, &new);
            }
            HubMsg::OpenFlows { reply } => match &self.flows {
                Some(flows) => flows.open(reply),
                None => drop(reply.send(Err(Error::FlowsNotRunning))),
            },
            HubMsg::RestartFlows { reply } => {
                let _ = reply.send(match &self.flows {
                    Some(flows) => {
                        flows.restart();
                        Ok(())
                    }
                    None => Err(Error::FlowsNotRunning),
                });
            }
            HubMsg::SaveRule { rule, reply } => {
                let _ = reply.send(self.save_rule(*rule));
            }
            HubMsg::DeleteRule { id, reply } => {
                let mut rules = self.state.read().rules.clone();
                rules.retain(|r| r.id != id);
                let _ = reply.send(self.keep_rules(rules));
            }
            HubMsg::SaveCards { cards, reply } => {
                let saved = dashboard::save(&self.state.paths.dashboard(), &cards);
                if saved.is_ok() {
                    self.state.write().cards = cards;
                }
                let _ = reply.send(saved);
            }
            HubMsg::RunRule { id, reply } => {
                let known = self.state.read().rules.iter().any(|r| r.id == id);
                let todo = self.rules.run(&id);
                let _ = reply.send(if known { Ok(()) } else { Err(Error::NoRule) });
                self.follow_rules(todo);
            }
            HubMsg::Shutdown => {}
        }
    }

    /// Open the console on `board`; on the board it is open on already, it stays as it is. The lines of
    /// another board go.
    fn open_console(&mut self, board: Board) -> Result<(), Error> {
        if (self.console.as_ref()).is_some_and(|open| open.board.is(&board)) {
            return Ok(());
        }
        self.console = None;
        self.console_generation += 1;
        if !(self.console_board.as_ref()).is_some_and(|last| last.is(&board)) {
            self.state.console_log().clear();
        }
        self.console_board = Some(board.clone());
        let state = ConsoleState {
            port: board.port.clone(),
            board: board.kind.clone(),
            link: ConsoleLink::Opening,
            firmware: None,
            mismatch: None,
            starting: None,
            busy: false,
            lost: 0,
        };
        let (usb, ports) = (self.state.usb.clone(), self.state.ports.clone());
        match console::open(board, self.console_generation, usb, ports, self.tx.clone()) {
            Ok(console) => {
                self.console = Some(console);
                self.set_console(Some(state));
                Ok(())
            }
            Err(e) => {
                self.set_console(None);
                Err(Error::Io(format!("starting the console: {e}")))
            }
        }
    }

    fn ask_console(&self, ask: Ask) {
        match &self.console {
            Some(console) => console.ask(ask),
            None => ask.refuse(Error::NoConsole),
        }
    }

    fn set_console(&mut self, console: Option<ConsoleState>) {
        self.state.write().console = console.clone();
        self.observer.console(&self.state, console.as_ref(), &[]);
    }

    fn set_flows(&mut self, flows: FlowsState) {
        self.state.write().flows = flows.clone();
        self.observer.flows(&self.state, &flows);
    }

    /// Run Node-RED as the settings say, on the broker its flows use now. Its thread begins with the first
    /// use, so who does not use it has none.
    fn sync_flows(&mut self) {
        let settings = self.state.settings();
        let wanted = settings.flows.enabled.then(|| flows::Wanted {
            mqtt: self.flows_mqtt.clone(),
            language: settings.language,
        });
        if self.flows.is_none() && wanted.is_some() {
            let Some(config) = self.state.flows.clone() else {
                return self.set_flows(FlowsState::Failed {
                    why: FlowsWhy::Missing,
                    error: "this program has no Node-RED".into(),
                });
            };
            let (token, stop) = (self.state.flows_token.clone(), self.state.stopped.clone());
            match flows::spawn(config, token, &self.state.paths, stop, self.tx.clone()) {
                Ok(flows) => self.flows = Some(flows),
                Err(e) => {
                    return self.set_flows(FlowsState::Failed {
                        why: FlowsWhy::Start,
                        error: e.to_string(),
                    });
                }
            }
        }
        match &self.flows {
            Some(flows) => flows.want(wanted),
            // It could not begin, and is not wanted any more.
            None => {
                if self.state.read().flows != FlowsState::Off {
                    self.set_flows(FlowsState::Off);
                }
            }
        }
    }

    fn set_gateway(&mut self, gateway: GatewayState) {
        let before = std::mem::replace(&mut self.state.write().gateway, gateway.clone());
        // The supervisor says at every look (each second) what it sees.
        if before == gateway {
            return;
        }
        // The log says why the app has no gateway once per reason, not at every try.
        if let Some(why) = no_gateway(&gateway)
            && no_gateway(&before) != Some(why.clone())
        {
            tracing::warn!("no gateway: {why}");
        }
        self.observer.gateway(&self.state, &gateway);
    }

    fn set_link(&mut self, link: LinkState) {
        self.state.write().link = link.clone();
        self.observer.link(&self.state, &link);
    }

    /// Stop the link (dropped, it stops), and what was asked through it: its answers would come
    /// through the old link, whose events are no longer read. The network it showed goes too.
    fn disconnect(&mut self) {
        if self.link.take().is_some() {
            self.set_link(LinkState::Disconnected);
        }
        self.connected = false;
        self.no_gateway = false;
        self.generation += 1;
        self.sent.clear();
        self.rpcs.fail_all(&Error::LinkLost);
        self.forget_network();
    }

    /// Start from no nodes and no gateway status, as a new link's retained topics replay them. What a node
    /// said last is shown with it until it says more.
    fn forget_network(&mut self) {
        let had_nodes = !self.registry.is_empty();
        self.registry.clear();
        self.states.values_mut().for_each(Said::remember);
        self.queues.clear();
        {
            let mut s = self.state.write();
            s.nodes.clear();
            s.status = None;
            s.stats = None;
            s.pairing = None;
        }
        if had_nodes {
            self.observer.registry(&self.state, &[]);
        }
    }

    /// Replace the link with one to `target`, reading `filter`.
    fn connect(&mut self, target: &Target, creds: Option<&Credentials>, filter: String) {
        self.disconnect();
        match link::start(self.generation, target, creds, filter, self.tx.clone()) {
            Ok(link) => {
                let target = link.target.clone();
                self.link = Some(link);
                self.set_link(LinkState::Connecting { target, error: None });
            }
            Err(e) => self.set_link(LinkState::Failed {
                target: target.url(),
                error: format!("starting the link: {e}"),
            }),
        }
    }

    /// Local mode: connect to the embedded broker at `addr`, which `started` with these settings: its login,
    /// and the prefix its gateway publishes under (newer ones may have been saved meanwhile).
    fn connect_local(&mut self, addr: SocketAddr, started: &Settings) {
        self.set_prefix(&started.prefix);
        let target = Target {
            host: addr.ip().to_string(),
            port: addr.port(),
            tls: None,
        };
        match login(&started.broker.username, &started.broker.password, "broker") {
            // The embedded broker is ours: the explorer sees everything on it.
            Ok(creds) => {
                self.flows_mqtt = flows::Mqtt::of(&target, creds.clone(), &self.prefix);
                self.sync_flows();
                self.connect(&target, creds.as_ref(), "#".into());
            }
            Err(error) => self.set_link(LinkState::Failed {
                target: target.url(),
                error,
            }),
        }
    }

    /// Remote mode: connect to the broker the settings name.
    fn connect_remote(&mut self, settings: &Settings) {
        let remote = &settings.remote;
        let host = if remote.host.contains(':') {
            format!("[{}]", remote.host)
        } else {
            remote.host.clone()
        };
        let spec = format!("{host}:{}", remote.port);
        let path = |s: &str| (!s.is_empty()).then(|| std::path::PathBuf::from(s));
        let server = Server {
            address: spec.clone(),
            tls: remote.tls,
            ca: path(&remote.ca),
            identity: path(&remote.client_identity).map(|path| Identity {
                path,
                password: remote.client_identity_password.clone(),
            }),
        };
        let target = tls::resolve(&server).map_err(|e| e.to_string());
        let creds = login(&remote.username, &remote.password, "remote broker");
        match (target, creds) {
            (Ok(target), Ok(creds)) => {
                self.flows_mqtt = flows::Mqtt {
                    ca: path(&remote.ca),
                    ..flows::Mqtt::of(&target, creds.clone(), &self.prefix)
                };
                let filter = format!("{}#", self.prefix);
                self.connect(&target, creds.as_ref(), filter)
            }
            (Err(error), _) | (_, Err(error)) => {
                self.disconnect();
                self.set_link(LinkState::Failed { target: spec, error })
            }
        }
    }

    fn on_link(&mut self, event: LinkEvent) {
        let Some(target) = self.link.as_ref().map(|l| l.target.clone()) else {
            return;
        };
        match event {
            LinkEvent::Up => {
                self.connected = true;
                self.news_at = Instant::now();
                // The retained topics are replayed now: start from nothing, so a node removed
                // while the link was down does not linger.
                self.forget_network();
                self.set_link(LinkState::Connected { target });
            }
            LinkEvent::Down(error) => {
                self.connected = false;
                self.set_link(LinkState::Connecting {
                    target,
                    error: Some(error),
                });
                // A clean session: the answers to what is in flight are lost with the link.
                self.rpcs.fail_all(&Error::LinkLost);
            }
            LinkEvent::Message {
                topic,
                payload,
                retained,
                qos,
            } => {
                if !self.is_echo(&topic, &payload) {
                    self.log_mqtt(&topic, &payload, retained, qos, false);
                }
                self.on_message(&topic, &payload, retained);
            }
        }
    }

    /// A payload of `topic`, or `None` (logged once per topic) when it does not parse.
    fn parse<T: DeserializeOwned>(&mut self, topic: &str, payload: &[u8]) -> Option<T> {
        match serde_json::from_slice(payload) {
            Ok(value) => Some(value),
            Err(e) => {
                if self.warned.insert(topic.to_string()) {
                    tracing::warn!("{topic}: unreadable payload ({e}); ignored");
                }
                None
            }
        }
    }

    /// A message of the MQTT API; `retained`: the broker had kept it.
    fn on_message(&mut self, topic: &str, payload: &[u8], retained: bool) {
        let cleared = payload.is_empty();
        if retained {
            self.news_at = Instant::now();
        }
        match topics::classify_published(&self.prefix, topic) {
            Published::Status => {
                self.news_at = Instant::now();
                let status = if cleared {
                    None
                } else {
                    let Some(status) = self.parse::<payload::Status>(topic, payload) else {
                        return;
                    };
                    Some(status)
                };
                let schema = status.as_ref().map(|s| s.schema);
                self.state.write().status = status;
                self.check_schema(schema);
                self.observer.refresh(&self.state);
            }
            Published::Stats => {
                let stats = if cleared { None } else { self.parse(topic, payload) };
                self.state.write().stats = stats;
            }
            Published::Pairing => {
                if cleared {
                    self.state.write().pairing = None;
                } else if let Some(pairing) = self.parse::<payload::Pairing>(topic, payload) {
                    let before = self.state.write().pairing.replace(pairing.clone());
                    log_pairing(before.as_ref(), &pairing);
                    self.observer.pairing(&self.state, &pairing);
                }
            }
            Published::Rsp(id) => {
                if !self.rpcs.waits(&id) {
                    return; // another client's answer
                }
                let Some(rsp) = self.parse::<Response>(topic, payload) else {
                    return;
                };
                self.rpcs.answer(&id, rsp.into_result().map_err(Error::Refused));
            }
            Published::Node(addr) => {
                if cleared {
                    // Also by our own gateway before it starts again: what the node said, and when, is shown
                    // with it when it comes back.
                    self.registry.remove(&addr);
                    self.states.entry(addr).or_default().remember();
                    self.queues.remove(&addr);
                    self.tell_rules(Some(Input::Removed { addr }));
                } else {
                    let Some(node) = self.parse::<payload::Node>(topic, payload) else {
                        return;
                    };
                    // It dates a node heard before the app started, which no `ts` of this run does.
                    if let Some(ts) = node.last_seen {
                        self.heard_at(addr, ts);
                    }
                    if let Some(signal) = radio::signal(addr, &node, self.registry.get(&addr)) {
                        self.keep_radio(&signal);
                    }
                    let lost = node.health == payload::Health::Lost;
                    if self.registry.insert(addr, node).is_none() {
                        self.news_at = Instant::now();
                    }
                    self.tell_rules(Some(Input::Lost { addr, lost }));
                }
                self.rebuild(addr);
                let nodes = self.state.nodes();
                self.observer.registry(&self.state, &nodes);
            }
            Published::State(addr, prop) | Published::Setting(addr, prop) => {
                if cleared {
                    // (The rest of a node that is gone, whose own topic went first, is not the node's word.)
                    if self.registry.contains_key(&addr)
                        && let Some(said) = self.states.get_mut(&addr)
                    {
                        said.clear(&prop);
                    }
                    self.rebuild(addr);
                    return;
                }
                let Some(state) = self.parse::<payload::State>(topic, payload) else {
                    return;
                };
                let sample = StateSample {
                    addr,
                    prop: prop.clone(),
                    value: state.value.clone(),
                    ts: state.ts,
                };
                self.heard_at(addr, state.ts);
                self.states.entry(addr).or_default().say(prop, state);
                self.rebuild(addr);
                self.state.history.value(&sample);
                self.observer.node_state(&self.state, &sample);
                let StateSample { prop, value, .. } = sample;
                let prop = PropRef { addr, prop };
                self.set_by.remove(&prop);
                if let Some(value) = rules::value(&value) {
                    self.tell_rules(Some(Input::State {
                        prop,
                        value,
                        retained,
                    }));
                }
            }
            Published::Event(addr, prop) => {
                if let Some(event) = self.parse::<payload::PropEvent>(topic, payload) {
                    self.heard_at(addr, event.ts);
                    self.rebuild(addr);
                    let sample = EventSample {
                        addr,
                        prop,
                        value: event.value,
                        count: event.count,
                        counter: event.counter,
                        ts: event.ts,
                    };
                    self.state.history.event(&sample);
                    self.observer.node_event(&self.state, &sample);
                    let EventSample {
                        prop, value, counter, ..
                    } = sample;
                    let prop = PropRef { addr, prop };
                    if let Some(value) = rules::value(&value) {
                        self.tell_rules(Some(Input::Event { prop, value, counter }));
                    }
                }
            }
            // What a node that is no standard app reports and takes. The gateway's own process knows it
            // already; in remote mode this is where it comes from (`payload::Node::known_table`).
            Published::Table(fingerprint) => {
                if !cleared && let Some(table) = self.parse::<payload::Table>(topic, payload) {
                    match table.learn(fingerprint) {
                        Ok(_) => self.observer.table(&self.state, fingerprint, &table),
                        Err(why) => tracing::warn!("cannot read the property table {topic}: {why}"),
                    }
                }
            }
            // The node's own message says that the renewal is over.
            Published::KeyRenewed(addr) => {
                tracing::info!("node {} has a new link key", topics::node_hex(addr));
            }
            Published::ShellRsp(addr) => {
                if let Some(rsp) = self.parse::<payload::ShellRsp>(topic, payload) {
                    self.observer.shell(&self.state, addr, &rsp);
                }
            }
            Published::Queue(addr) => {
                if cleared {
                    self.queues.remove(&addr);
                } else {
                    let Some(entries) = self.parse(topic, payload) else {
                        return;
                    };
                    self.queues.insert(addr, entries);
                }
                self.rebuild(addr);
                let nodes = self.state.nodes();
                self.observer.registry(&self.state, &nodes);
            }
            // The call that waits for the set reads it too (`ServiceHandle::set_property`), from the ring;
            // a sleeping node's is rejected long after the call ended.
            Published::Rejected(addr, prop) => {
                if let Some(rejected) = self.parse::<payload::Rejected>(topic, payload) {
                    self.observer.rejected(&self.state, addr, &prop, &rejected);
                    let prop = PropRef { addr, prop };
                    self.rules.asked(&prop, None);
                    if let Some(rule) = self.set_by.remove(&prop) {
                        let error = Error::Refused(rejected.error);
                        self.log_rules(vec![(rule, RuleNews::NotSet { prop, error })]);
                    }
                }
            }
            // Ours or another client's.
            Published::Set(addr, prop) => {
                if let Ok(value) = serde_json::from_slice(payload) {
                    self.rules.asked(&PropRef { addr, prop }, Some(value));
                }
            }
            // Requests (ours and other clients'), the debug uplinks and the radio samples: read
            // by the phases that show them (the MQTT ring and the radio page, T42).
            Published::Radio(topics::Radio::Rssi) => {
                let gateway = self.state.read().status.as_ref().map(|s| s.addr.clone());
                let gateway = gateway.and_then(|addr| topics::parse_node_hex(&addr));
                if let Some(gateway) = gateway
                    && let Some(now) = self.parse::<payload::RadioRssi>(topic, payload)
                    && let Some(noise) = self.noise.measured(gateway, now.rssi, now.ts)
                {
                    self.keep_radio(&noise);
                }
            }
            Published::Cmd
            | Published::Uplink(_)
            | Published::ShellReq(_)
            | Published::Radio(_)
            | Published::Other => {}
        }
    }

    /// `gateway/status`'s schema against ours: one side was built from another checkout.
    fn check_schema(&mut self, theirs: Option<u32>) {
        let Some(target) = self.link.as_ref().map(|l| l.target.clone()) else {
            return;
        };
        let current = self.state.link();
        match theirs {
            Some(theirs) if theirs != payload::SCHEMA => {
                let mismatch = LinkState::SchemaMismatch {
                    theirs,
                    ours: payload::SCHEMA,
                };
                if current != mismatch {
                    self.set_link(mismatch);
                }
            }
            _ if matches!(current, LinkState::SchemaMismatch { .. }) && self.connected => {
                self.set_link(LinkState::Connected { target });
            }
            _ => {}
        }
    }

    fn heard_at(&mut self, addr: u32, ts: u64) {
        let heard = self.heard.entry(addr).or_insert(ts);
        *heard = (*heard).max(ts);
    }

    fn keep_radio(&self, sample: &StateSample) {
        self.state.history.value(sample);
        self.observer.radio(&self.state, sample);
    }

    /// Bring node `addr`'s `NodeState` in line with the retained data.
    fn rebuild(&mut self, addr: u32) {
        let node = self.registry.get(&addr).map(|node| NodeState {
            node: node.clone(),
            addr_num: addr,
            queue: self.queues.get(&addr).cloned().unwrap_or_default(),
            states: (self.states.get(&addr)).map_or_else(BTreeMap::new, |said| said.values().clone()),
            heard_ts: self.heard.get(&addr).copied(),
        });
        let mut s = self.state.write();
        match node {
            Some(node) => {
                s.nodes.insert(addr, node);
            }
            None => {
                s.nodes.remove(&addr);
            }
        }
    }

    /// Send `request` on `gateway/cmd` and keep `reply` for its answer, within its answer time.
    fn ask_gateway(&mut self, request: &Request, reply: Reply<serde_json::Value>) {
        if self.no_gateway {
            let _ = reply.send(Err(Error::NoGateway));
            return;
        }
        let link = match &self.link {
            Some(link) if self.connected => link,
            _ => {
                let _ = reply.send(Err(Error::LinkDown));
                return;
            }
        };
        self.next_rpc += 1;
        let id = format!("hub-{}-{}", self.rpc_session, self.next_rpc);
        debug_assert!(payload::valid_request_id(&id));
        let (op, params) = request.parts();
        let message = RpcRequest {
            id: id.clone(),
            op,
            params,
        };
        let body = match serde_json::to_vec(&message) {
            Ok(body) => body,
            Err(e) => {
                let _ = reply.send(Err(Error::Invalid(e.to_string())));
                return;
            }
        };
        let topic = topics::gateway_cmd(&self.prefix);
        if link
            .client
            .try_publish(topic.as_str(), QoS::AtLeastOnce, false, body.clone())
            .is_err()
        {
            let _ = reply.send(Err(Error::LinkDown));
            return;
        }
        self.sent_ours(&topic, &body, false, 1);
        self.rpcs
            .insert(id, Instant::now() + request.timeout(ANSWER_WITHIN), reply);
    }

    /// What happened, for the rules, with what time it is; what they make of it is done.
    fn tell_rules(&mut self, input: Option<Input>) {
        let online =
            (self.state.read().status.as_ref()).is_some_and(|s| s.state == payload::GatewayState::Online);
        self.rules
            .network(self.connected && online && self.news_at.elapsed() >= SETTLED_AFTER);
        let mut todo = self.rules.handle(&Input::Tick(rules::clock()));
        if let Some(input) = input {
            todo.extend(self.rules.handle(&input));
        }
        self.follow_rules(todo);
    }

    fn follow_rules(&mut self, todo: Vec<Output>) {
        let mut news = Vec::new();
        for output in todo {
            news.push(match output {
                Output::Started { rule, ended } => {
                    let what = RuleNews::Started(ended);
                    // Motion every few seconds, in the pause of a rule, is worth one line.
                    let again = |said: &RuleSaid| said.rule.id == rule && said.what == what;
                    if ended != Ended::Done
                        && self
                            .state
                            .rule_lines()
                            .last(|s| s.rule.id == rule)
                            .is_some_and(again)
                    {
                        continue;
                    }
                    (rule, what)
                }
                Output::Set { rule, prop, value } => match self.set_by_rule(&prop, &value) {
                    Ok(value) => {
                        self.set_by.insert(prop.clone(), rule.clone());
                        self.rules.asked(&prop, Some(value.clone()));
                        (rule, RuleNews::Set { prop, value })
                    }
                    Err(error) => (rule, RuleNews::NotSet { prop, error }),
                },
                Output::NotSet { rule, prop } => {
                    let error = Error::ValueUnknown;
                    (rule, RuleNews::NotSet { prop, error })
                }
                Output::Notify { rule, text, value } => (rule, RuleNews::Notify { text, value }),
            });
        }
        self.log_rules(news);
    }

    fn log_rules(&mut self, news: Vec<(RuleId, RuleNews)>) {
        if news.is_empty() {
            return;
        }
        let all = self.state.read().rules.clone();
        // A rule that was deleted meanwhile has nothing more to say.
        let said = news.into_iter().filter_map(|(id, what)| {
            let rule = all.iter().find(|r| r.id == id)?.clone();
            Some((now_ms(), RuleSaid { rule, what }))
        });
        let new = self.state.rule_lines().push(said);
        self.observer.rule_log(&self.state, &new);
    }

    /// Send what a rule sets; answers the value as the property has it.
    fn set_by_rule(&mut self, prop: &PropRef, value: &rules::Value) -> Result<rules::Value, Error> {
        let (set, topic) = {
            let s = self.state.read();
            let node = s.nodes.get(&prop.addr).map(|n| &n.node);
            let value = rules::within(node, prop, value);
            let set = property::check(node, s.status.as_ref(), prop.addr, &prop.prop, &value)?;
            let topic = topics::node_set(&s.prefix, prop.addr, set.prop.name);
            (set, topic)
        };
        let sent = set.value();
        self.publish(&topic, sent.to_string().into_bytes(), 1, false)?;
        Ok(rules::value(&sent).unwrap_or_else(|| value.clone()))
    }

    fn save_rule(&mut self, mut rule: Rule) -> Result<Rule, Error> {
        let mut all = {
            let s = self.state.read();
            rules::check(&rule, &s.nodes)?;
            s.rules.clone()
        };
        if rule.id.is_empty() {
            rule.id = rules::new_id();
            all.push(rule.clone());
        } else {
            let old = all.iter_mut().find(|r| r.id == rule.id).ok_or(Error::NoRule)?;
            *old = rule.clone();
        }
        self.keep_rules(all)?;
        Ok(rule)
    }

    /// Write the rules and work by them from now on.
    fn keep_rules(&mut self, all: Vec<Rule>) -> Result<(), Error> {
        rules::save(&self.state.paths.rules(), &all)?;
        self.rules.set_rules(&all);
        self.state.write().rules = all.clone();
        self.observer.rules(&self.state, &all);
        Ok(())
    }

    /// Publish a message of the explorer's form. The bridge refuses a retained request (the
    /// MQTT API, *Retained*), so that is refused here before it reaches the broker.
    fn publish(&mut self, topic: &str, payload: Vec<u8>, qos: u8, retain: bool) -> Result<(), Error> {
        if !topics::is_publishable(topic) {
            return Err(Error::Invalid(
                "a topic to publish to is not empty and has no wildcard (+, #)".into(),
            ));
        }
        if payload.len() > tower_mqtt::link::MAX_PAYLOAD {
            return Err(Error::Invalid(format!(
                "the payload is over {} KiB",
                tower_mqtt::link::MAX_PAYLOAD / 1024
            )));
        }
        let qos_level = match qos {
            0 => QoS::AtMostOnce,
            1 => QoS::AtLeastOnce,
            _ => return Err(Error::Invalid("QoS is 0 or 1".into())),
        };
        let class = topics::classify_published(&self.prefix, topic);
        if retain && Direction::of(&class) == Direction::ToGateway {
            return Err(Error::RetainForbidden);
        }
        let link = match &self.link {
            Some(link) if self.connected => link,
            _ => return Err(Error::LinkDown),
        };
        link.client
            .try_publish(topic, qos_level, retain, payload.clone())
            .map_err(|_| Error::LinkDown)?;
        self.sent_ours(topic, &payload, retain, qos);
        Ok(())
    }

    /// Our own publish, into the feed and the list the broker's echo is matched against.
    fn sent_ours(&mut self, topic: &str, payload: &[u8], retained: bool, qos: u8) {
        self.log_mqtt(topic, payload, retained, qos, true);
        let now = Instant::now();
        while self
            .sent
            .front()
            .is_some_and(|(.., at)| now.duration_since(*at) > ECHO_WITHIN)
        {
            self.sent.pop_front();
        }
        self.sent.push_back((topic.to_string(), payload.to_vec(), now));
    }

    /// Whether a received message is the broker's echo of one we published (taken off the list).
    fn is_echo(&mut self, topic: &str, payload: &[u8]) -> bool {
        let now = Instant::now();
        let found = self.sent.iter().position(|(t, p, at)| {
            t == topic && p.as_slice() == payload && now.duration_since(*at) <= ECHO_WITHIN
        });
        found.is_some_and(|i| self.sent.remove(i).is_some())
    }

    fn log_mqtt(&mut self, topic: &str, payload: &[u8], retained: bool, qos: u8, ours: bool) {
        let class = topics::classify_published(&self.prefix, topic);
        let message = self.state.mqtt_ring().push(mqtt_log::Incoming {
            topic,
            payload,
            retained,
            qos,
            direction: Direction::of(&class),
            ours,
            endless: matches!(class, Published::Radio(topics::Radio::Rssi)),
            ts_ms: now_ms(),
        });
        self.observer.mqtt_message(&self.state, &message);
    }

    /// Check, save and take on new settings. They take effect at once: in local mode another dongle,
    /// broker, prefix or reset on attach stops the gateway and starts it again, in remote mode another
    /// broker or prefix connects the link again, and another mode does the one or the other.
    fn save_settings(&mut self, new: Settings) -> Result<(), Error> {
        // Checked as given: validation would quietly replace what the user has to correct.
        new.check().map_err(Error::Invalid)?;
        let new = new.validated();
        let old = self.state.settings();
        let restarts = old.gateway != new.gateway || old.broker != new.broker || old.prefix != new.prefix;
        if restarts && self.state.is_pairing() {
            return Err(Error::Pairing);
        }
        new.save(&self.state.paths.settings())
            .map_err(|e| Error::Io(format!("saving {}: {e}", self.state.paths.settings().display())))?;
        let new = Arc::new(new);
        {
            let mut s = self.state.write();
            s.first_run = false;
            s.settings = new.clone();
        }
        if old.retention_days != new.retention_days {
            self.state.history.keep(new.retention_days);
        }
        if old.mqtt_log_size != new.mqtt_log_size {
            self.state.mqtt_ring().set_capacity(new.mqtt_log_size as usize);
        }
        self.observer.settings_changed(&self.state, &old, &new);
        self.sync_api();
        match (old.gateway.mode, new.gateway.mode) {
            (GatewayMode::Local, GatewayMode::Local) => {
                if restarts {
                    self.flows_mqtt = expected_broker(&new);
                    self.supervise(new);
                }
            }
            (GatewayMode::Local, GatewayMode::Remote) => {
                self.supervise(new.clone());
                self.set_gateway(GatewayState::Off);
                self.set_prefix(&new.prefix);
                self.connect_remote(&new);
            }
            (GatewayMode::Remote, GatewayMode::Local) => {
                self.disconnect();
                self.flows_mqtt = expected_broker(&new);
                self.supervise(new);
            }
            (GatewayMode::Remote, GatewayMode::Remote) => {
                if old.remote != new.remote || old.prefix != new.prefix {
                    self.set_prefix(&new.prefix);
                    self.connect_remote(&new);
                }
            }
        }
        self.sync_flows();
        Ok(())
    }
    fn set_prefix(&mut self, prefix: &str) {
        self.prefix = topics::normalize_prefix(prefix);
        self.state.write().prefix = self.prefix.clone();
    }

    /// Start, restart or stop the API server as the settings say. Its handle is made here, on
    /// the hub thread, the way `Service::start` makes one.
    fn sync_api(&mut self) {
        let (state, tx) = (self.state.clone(), self.tx.clone());
        let handle = move || ServiceHandle::new(state, tx, std::thread::current().id());
        if let Some(api) = self.api.sync(&self.state.settings().api, handle) {
            self.state.write().api = api.clone();
            self.observer.api(&self.state, &api);
            self.observer.refresh(&self.state);
        }
    }
}

/// Where the embedded broker will listen, before it does: it starts with the gateway, and Node-RED may run
/// without one. What it then reports counts (`connect_local`); it is another address only when it serves TLS
/// or a port is taken from the system.
fn expected_broker(settings: &Settings) -> flows::Mqtt {
    let bind = settings.broker.bind.trim().parse::<SocketAddr>();
    let port = bind.map_or(1883, |addr| addr.port());
    let target = Target {
        host: "127.0.0.1".into(),
        port,
        tls: None,
    };
    let account = login(&settings.broker.username, &settings.broker.password, "broker");
    flows::Mqtt::of(&target, account.unwrap_or_default(), &settings.prefix)
}

/// A window that closed without a join, in the log: the one step of a pairing the dongle does not
/// log itself (its "pairing window open" and "node .. paired" lines are already there).
fn log_pairing(before: Option<&payload::Pairing>, now: &payload::Pairing) {
    let was_open = before.is_some_and(payload::Pairing::is_open);
    if was_open && !now.is_open() && now.joined.is_none() {
        tracing::info!("pairing window closed, no node joined");
    }
}

/// Why the app has no gateway, in the log's words; `None` while one starts or runs.
fn no_gateway(gateway: &GatewayState) -> Option<String> {
    match gateway {
        GatewayState::Off | GatewayState::Starting { .. } | GatewayState::Running { .. } => None,
        GatewayState::Asking { dongles } if dongles.is_empty() => {
            Some("the gateway waits for a Radio Dongle on USB".into())
        }
        GatewayState::Asking { dongles } => {
            let ports: Vec<&str> = dongles.iter().map(|d| d.port.as_str()).collect();
            Some(format!(
                "the gateway waits for the user to choose a Radio Dongle ({})",
                ports.join(", ")
            ))
        }
        GatewayState::Refused { reason, .. } => Some(reason.clone()),
        GatewayState::Flashing { port, .. } => Some(format!("the gateway waits for the flash of {port}")),
        GatewayState::Busy { port, error } => Some(match port {
            Some(port) => format!("{port} is busy: {error}"),
            None => error.clone(),
        }),
        GatewayState::Lost { error, .. } => Some(error.clone()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use tower_mqtt::api::ErrorCode;

    use super::*;
    use crate::Paths;
    use crate::observer::Silent;
    use crate::scenario::Scenario;
    use crate::simulate::Simulated;
    use crate::state::{RefusedWhy, SeenDongle};

    #[test]
    fn the_log_says_why_there_is_no_gateway() {
        let port = Some("/dev/ttyUSB0".to_string());
        let refused = GatewayState::Refused {
            port: port.clone(),
            why: RefusedWhy::OtherBoard,
            reason: "a Core Module".into(),
        };
        assert_eq!(no_gateway(&refused).as_deref(), Some("a Core Module"));
        let busy = GatewayState::Busy {
            port,
            error: "the app is using the Radio Dongle: describing it since 15:54:54".into(),
        };
        assert_eq!(
            no_gateway(&busy).as_deref(),
            Some("/dev/ttyUSB0 is busy: the app is using the Radio Dongle: describing it since 15:54:54")
        );
        let lost = GatewayState::Lost {
            why: LostWhy::Other,
            error: "opening /dev/x: No such file or directory".into(),
        };
        assert!(no_gateway(&lost).unwrap().contains("No such file"));
        let running = GatewayState::Running {
            port: "/dev/ttyUSB0".into(),
            usb_serial: "bc-usb-dongle-1".into(),
            addr: "0x00000001".into(),
        };
        assert_eq!(no_gateway(&running), None);
        let asking = |dongles| no_gateway(&GatewayState::Asking { dongles }).unwrap();
        assert!(asking(Vec::new()).ends_with("waits for a Radio Dongle on USB"));
        let seen = SeenDongle {
            port: "/dev/ttyUSB1".into(),
            usb_serial: "bc-usb-dongle-2".into(),
        };
        assert!(asking(vec![seen]).ends_with("(/dev/ttyUSB1)"));
    }

    #[test]
    fn a_pending_request_is_answered_once_however_it_ends() {
        let now = Instant::now();
        let soon = now + Duration::from_secs(10);
        let mut rpcs = PendingRpcs::default();
        let ask = |rpcs: &mut PendingRpcs, id: &str, deadline| {
            let (reply, answer) = mpsc::channel();
            rpcs.insert(id.to_string(), deadline, reply);
            answer
        };

        // The answer, the gateway's refusal too; a second answer to the id finds nobody.
        let answered = ask(&mut rpcs, "a", soon);
        let refused = ask(&mut rpcs, "b", soon);
        assert!(rpcs.waits("a") && !rpcs.waits("other-client"));
        rpcs.answer("a", Ok(serde_json::json!(1)));
        rpcs.answer("a", Ok(serde_json::json!(2)));
        let no = || Error::Refused(ErrorCode::UnknownNode.into());
        rpcs.answer("b", Err(no()));
        assert_eq!(
            answered.try_iter().collect::<Vec<_>>(),
            [Ok(serde_json::json!(1))]
        );
        assert_eq!(refused.try_iter().collect::<Vec<_>>(), [Err(no())]);
        assert!(!rpcs.waits("a"));

        // The timeout: only what is due.
        let due = ask(&mut rpcs, "c", now);
        let later = ask(&mut rpcs, "d", soon);
        rpcs.expire(now);
        assert_eq!(due.try_iter().collect::<Vec<_>>(), [Err(Error::Timeout)]);
        assert!(later.try_recv().is_err() && rpcs.waits("d"));

        // The lost link: everything in flight.
        let lost = ask(&mut rpcs, "e", soon);
        rpcs.fail_all(&Error::LinkLost);
        assert_eq!(later.try_iter().collect::<Vec<_>>(), [Err(Error::LinkLost)]);
        assert_eq!(lost.try_iter().collect::<Vec<_>>(), [Err(Error::LinkLost)]);
        rpcs.expire(soon);
        assert!(later.try_recv().is_err(), "answered once");

        // The stop: dropped with the hub, so the caller's wait ends (it reads `Stopped`).
        let stopped = ask(&mut rpcs, "f", soon);
        drop(rpcs);
        assert_eq!(stopped.recv(), Err(mpsc::RecvError));
    }

    #[test]
    fn a_hub_thread_that_cannot_start_leaves_nothing_running() {
        // Local mode, simulated: a start that got as far as the supervisor would bring the
        // gateway and its broker up.
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        let lock = InstanceLock::acquire(&paths.lock(), "test").unwrap().unwrap();
        let usb = Arc::new(Simulated::new(Scenario::default()));
        let config = crate::ServiceConfig::test(paths.clone());
        let state = Arc::new(ServiceState::new(config, usb, Settings::default(), false));
        let (tx, rx) = mpsc::channel();
        let failed = Hub::spawn_with(state.clone(), Arc::new(Silent), lock, tx.clone(), rx, |_run| {
            Err(std::io::Error::other("no thread to have"))
        });
        assert_eq!(failed.unwrap_err().to_string(), "no thread to have");

        // The hub went with the thread it never got: nothing reads the channel, and the folder is
        // free for the next start.
        assert!(tx.send(HubMsg::Shutdown).is_err());
        assert!(InstanceLock::acquire(&paths.lock(), "test").unwrap().is_ok());
        // No supervisor either: one would hold the stop flag and the claimed ports with the state.
        assert_eq!(Arc::strong_count(&state.stopped), 1);
        assert_eq!(Arc::strong_count(&state.ports), 1);
        assert_eq!(
            Arc::strong_count(&state),
            1,
            "the hub's own hold of the state is gone"
        );
    }
}
