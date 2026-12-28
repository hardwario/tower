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
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rumqttc::QoS;
use serde::de::DeserializeOwned;
use tower_mqtt::payload::{self, RpcRequest, RpcResponse};
use tower_mqtt::tls::{self, ClientTlsFlags, Target};
use tower_mqtt::topics::{self, Published};

use crate::api;
use crate::error::Error;
use crate::gateway_op::GatewayOp;
use crate::link::{self, Link};
use crate::lock::InstanceLock;
use crate::mqtt_log::{self, Direction};
use crate::msg::{HubMsg, LinkEvent, Reply};
use crate::observer::Observer;
use crate::ports::same_port;
use crate::scenario::Scenario;
use crate::service::ServiceHandle;
use crate::settings::{Applied, GatewayMode, Settings, login};
use crate::simulate::SimRequest;
use crate::state::{EventSample, GatewayState, LinkState, NodeState, ServiceState, StateSample};
use crate::supervisor::{self, Offer};

/// The observer's periodic refresh.
const REFRESH_EVERY: Duration = Duration::from_secs(5);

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
    /// The simulated gateway's scenario, for the supervisor (local mode).
    simulated: Option<Scenario>,
    sim: Option<Sender<SimRequest>>,
    /// The supervisor's hand-over of newer settings, while it runs (local mode).
    supervisor: Option<Arc<supervisor::Retune>>,
    /// What the local gateway runs with, as far as this thread has heard.
    ran: Ran,
    /// The normalized prefix the link reads.
    prefix: String,
    /// Stopped when replaced and when the thread ends (its `Drop`).
    link: Option<Link>,
    generation: u64,
    connected: bool,
    /// The retained node data, as the broker has it; a node's `NodeState` is built from these
    /// once its registry row is there (the retained topics come in any order).
    registry: BTreeMap<u32, payload::Node>,
    states: BTreeMap<u32, BTreeMap<String, payload::State>>,
    pending: BTreeMap<u32, Vec<payload::PendingEntry>>,
    /// The newest `ts` of each node's states and events.
    heard: BTreeMap<u32, u64>,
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

/// What the local gateway runs with, as far as the hub thread has heard: what `restart_pending`
/// is decided from.
#[derive(Clone, Debug, PartialEq)]
enum Ran {
    /// No gateway started, or the hub has not heard of its start yet (its broker not ready):
    /// the settings saved are what the supervisor tries next.
    NotYet,
    /// Remote mode refused during a try that started no gateway: the supervisor searches on with
    /// the settings it had, so the switch waits for the app's next start, or for a save that
    /// changes the gateway's settings once that try is over.
    RemoteRefused,
    /// A gateway started with these settings, and keeps them until the app's next start (a
    /// started gateway cannot be stopped): what [`restart_pending`] compares the settings with.
    With(Arc<Settings>),
}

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
        simulated: Option<Scenario>,
    ) -> std::io::Result<JoinHandle<()>> {
        Self::spawn_with(state, observer, lock, tx, rx, simulated, |run| {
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
        simulated: Option<Scenario>,
        spawn: impl FnOnce(Run) -> std::io::Result<JoinHandle<()>>,
    ) -> std::io::Result<JoinHandle<()>> {
        let hub = Self::new(state, observer, lock, tx, simulated);
        spawn(Box::new(move || hub.run(rx)))
    }

    /// The hub before its thread starts anything ([`run`](Self::run)).
    fn new(
        state: Arc<ServiceState>,
        observer: Arc<dyn Observer>,
        lock: InstanceLock,
        tx: Sender<HubMsg>,
        simulated: Option<Scenario>,
    ) -> Self {
        let mut session = [0u8; 3];
        let _ = getrandom::fill(&mut session);
        Hub {
            prefix: topics::normalize_prefix(&state.settings().prefix),
            state,
            observer,
            tx,
            simulated,
            sim: None,
            supervisor: None,
            ran: Ran::NotYet,
            link: None,
            generation: 0,
            connected: false,
            registry: BTreeMap::new(),
            states: BTreeMap::new(),
            pending: BTreeMap::new(),
            heard: BTreeMap::new(),
            rpcs: PendingRpcs::default(),
            rpc_session: session.iter().map(|b| format!("{b:02x}")).collect(),
            next_rpc: 0,
            warned: HashSet::new(),
            sent: VecDeque::new(),
            api: api::Host::default(),
            _lock: lock,
        }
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
            if refreshed.elapsed() >= REFRESH_EVERY {
                refreshed = Instant::now();
                self.observer.refresh(&self.state);
            }
        }
        // The end, in this order. The stop is known (a call that waits for a node sees it and
        // answers `Stopped`). Then the requests still queued are dropped with the channel, and
        // no new one can be sent. Then the hub itself, its fields in their order: its link stops,
        // the answers still owed are dropped, the API server stops (it gives the answers in flight
        // a moment to leave), and the data folder is released last, when nothing can write into
        // it any more. Every reply dropped here reads as `Error::Stopped` to its caller.
        drop(stopped);
        drop(rx);
        drop(self);
    }

    /// What the service runs with, started by the thread that ends it: the supervisor (local
    /// mode) or the link to the remote broker, and the API server when the settings turn it on.
    fn start(&mut self) {
        self.sync_api();
        let settings = self.state.settings();
        match settings.gateway.mode {
            GatewayMode::Local => self.supervise(settings),
            GatewayMode::Remote => self.connect_remote(&settings),
        }
    }

    /// Local mode: start the supervisor, which finds the dongle and starts the gateway.
    fn supervise(&mut self, settings: Arc<Settings>) {
        let spawned = supervisor::spawn(
            settings,
            self.simulated.clone(),
            self.tx.clone(),
            self.state.stopped.clone(),
            self.state.ports.clone(),
        );
        match spawned {
            Ok(retune) => self.supervisor = Some(retune),
            Err(e) => self.set_gateway(GatewayState::Lost {
                error: format!("starting the gateway's supervisor: {e}"),
            }),
        }
    }

    fn handle(&mut self, msg: HubMsg) {
        match msg {
            // A supervisor the hub left for remote mode may still have said something.
            HubMsg::Gateway(gateway) if self.supervisor.is_some() => self.set_gateway(gateway),
            HubMsg::Gateway(_) => {}
            HubMsg::Broker(broker) => {
                self.state.write().broker = broker.clone();
                self.observer.broker(&self.state, &broker);
            }
            HubMsg::GatewayLog(line) => {
                self.state.push_gateway_log(&line);
                self.observer.gateway_log(&self.state, &line);
            }
            HubMsg::BrokerReady { addr, started } => {
                // The gateway publishes under the prefix it started with, and its broker takes
                // the login it started with: newer settings saved during its start wait for the
                // app's next start.
                self.set_prefix(&started.prefix);
                self.ran = Ran::With(started.clone());
                self.sync_restart_pending();
                let settings = started;
                let target = Target {
                    host: addr.ip().to_string(),
                    port: addr.port(),
                    tls: None,
                };
                match login(&settings.broker.username, &settings.broker.password, "broker") {
                    // The embedded broker is ours: the explorer sees everything on it.
                    Ok(creds) => self.connect(&target, creds.as_ref(), "#".into()),
                    Err(error) => self.set_link(LinkState::Failed {
                        target: target.url(),
                        error,
                    }),
                }
            }
            HubMsg::Remember { serial, started } => self.remember(&serial, &started),
            HubMsg::Link { generation, event } if generation == self.generation => self.on_link(event),
            HubMsg::Link { .. } => {}
            HubMsg::AskGateway { op, reply } => self.ask_gateway(&op, reply),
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
                    _ if self.simulated.is_none() => drop(reply.send(not("the service does not simulate"))),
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
            HubMsg::Shutdown => {}
        }
    }

    fn set_gateway(&mut self, gateway: GatewayState) {
        let before = std::mem::replace(&mut self.state.write().gateway, gateway.clone());
        // The log says why the app has no gateway once per reason, not at every try (3 s, 10 s).
        if let Some(why) = no_gateway(&gateway)
            && no_gateway(&before) != Some(why.clone())
        {
            tracing::warn!("no gateway: {why}");
        }
        self.observer.gateway(&self.state, &gateway);
        // The gateway's port follows its dongle into another socket: a choice by port may now
        // name it, or no longer.
        self.sync_restart_pending();
    }

    /// Bring the snapshot's `restart_pending` up to date ([`restart_pending`]); the observer
    /// hears of a change.
    fn sync_restart_pending(&mut self) {
        let pending = {
            let s = self.state.read();
            let simulated = self.simulated.is_some();
            match &self.ran {
                Ran::NotYet => false,
                Ran::RemoteRefused => true,
                Ran::With(started) => restart_pending(started, &s.settings, &s.gateway, simulated),
            }
        };
        let before = std::mem::replace(&mut self.state.write().restart_pending, pending);
        if before != pending {
            self.observer.restart_pending(&self.state, pending);
        }
    }

    /// Remember `serial` in `gateway.dongle`, as the supervisor asks once the gateway `started`
    /// with those settings runs on it; not when the gateway's dongle settings changed since (the
    /// newer choice wins at the next start). Only that value is written: the other settings are
    /// not checked again, and a first run stays one (the user has saved nothing).
    fn remember(&mut self, serial: &str, started: &Settings) {
        let current = self.state.settings();
        if !current.gateway.same_dongle_choice(&started.gateway) {
            tracing::info!(
                "not remembering the Radio Dongle {serial}: the gateway's dongle settings changed since it \
                 started"
            );
            return;
        }
        let mut new = (*current).clone();
        new.gateway.dongle = serial.to_string();
        let path = self.state.paths.settings();
        if let Err(e) = new.save(&path) {
            tracing::warn!(
                "remembering the Radio Dongle {serial}: saving {}: {e}",
                path.display()
            );
            return;
        }
        let old = std::mem::replace(&mut self.state.write().settings, Arc::new(new.clone()));
        // The gateway runs as if it had started with the dongle remembered: what it runs with is
        // compared against that, so the hub's own write never reads as a choice waiting for a
        // restart.
        if let Ran::With(started) = &self.ran {
            let mut with = (**started).clone();
            with.gateway.dongle = serial.to_string();
            self.ran = Ran::With(Arc::new(with));
        }
        self.observer.settings_changed(&self.state, &old, &new);
        self.sync_restart_pending();
        tracing::info!("remembering the Radio Dongle {serial} as the gateway's");
    }

    fn set_link(&mut self, link: LinkState) {
        self.state.write().link = link.clone();
        self.observer.link(&self.state, &link);
    }

    /// Stop the link (dropped, it stops), and what was asked through it: its answers would come
    /// through the old link, whose events are no longer read. The network it showed goes too.
    fn disconnect(&mut self) {
        self.link = None;
        self.connected = false;
        self.generation += 1;
        self.sent.clear();
        self.rpcs.fail_all(&Error::LinkLost);
        self.forget_network();
    }

    /// Start from no nodes and no gateway status, as a new link's retained topics replay them.
    fn forget_network(&mut self) {
        let had_nodes = !self.registry.is_empty();
        self.registry.clear();
        self.states.clear();
        self.pending.clear();
        self.heard.clear();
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
    fn connect(&mut self, target: &Target, creds: Option<&tower_mqtt::mqtt::Credentials>, filter: String) {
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
        let (ca, identity) = (path(&remote.ca), path(&remote.client_identity));
        let flags = ClientTlsFlags {
            tls: remote.tls,
            ca: ca.as_deref(),
            identity: identity.as_deref(),
        };
        // The client identity's password is not among the settings yet: the environment's.
        let target = tls::resolve_target(&spec, &flags).map_err(|e| format!("{e:#}"));
        let creds = login(&remote.username, &remote.password, "remote broker");
        match (target, creds) {
            (Ok(target), Ok(creds)) => {
                let filter = format!("{}#", self.prefix);
                self.connect(&target, creds.as_ref(), filter)
            }
            (Err(error), _) | (_, Err(error)) => {
                self.link = None;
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

    /// A message of the MQTT API; `retained`: the broker's stored copy (sent at the subscription),
    /// as old as its publish.
    fn on_message(&mut self, topic: &str, payload: &[u8], retained: bool) {
        let cleared = payload.is_empty();
        match topics::classify_published(&self.prefix, topic) {
            Published::Status => {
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
                let Some(rsp) = self.parse::<RpcResponse>(topic, payload) else {
                    return;
                };
                let result = if rsp.ok {
                    Ok(rsp.data)
                } else {
                    Err(Error::Refused(rsp.error.unwrap_or_default()))
                };
                self.rpcs.answer(&id, result);
            }
            Published::Node(addr) => {
                if cleared {
                    self.registry.remove(&addr);
                    self.states.remove(&addr);
                    self.pending.remove(&addr);
                    self.heard.remove(&addr);
                } else {
                    let Some(node) = self.parse::<payload::Node>(topic, payload) else {
                        return;
                    };
                    // A live row's `last_seen` is the node's age as the bridge published it (it
                    // ages it), so it dates a node heard before the app started, which no `ts`
                    // of this run does. A retained copy is as old as its publish: not that.
                    if !retained && let Some(age) = node.last_seen {
                        self.heard_at(addr, unix_now().saturating_sub(u64::from(age)));
                    }
                    self.registry.insert(addr, node);
                }
                self.rebuild(addr);
                let nodes = self.state.nodes();
                self.observer.registry(&self.state, &nodes);
            }
            Published::State(addr, prop) => {
                if cleared {
                    if let Some(states) = self.states.get_mut(&addr) {
                        states.remove(&prop);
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
                self.states.entry(addr).or_default().insert(prop, state);
                self.rebuild(addr);
                self.observer.node_state(&self.state, &sample);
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
                    self.observer.node_event(&self.state, &sample);
                }
            }
            Published::ShellRsp(addr) => {
                if let Some(rsp) = self.parse::<payload::ShellRsp>(topic, payload) {
                    self.observer.shell(&self.state, addr, &rsp);
                }
            }
            Published::ShellPending(addr) => {
                if cleared {
                    self.pending.remove(&addr);
                } else {
                    let Some(entries) = self.parse(topic, payload) else {
                        return;
                    };
                    self.pending.insert(addr, entries);
                }
                self.rebuild(addr);
                let nodes = self.state.nodes();
                self.observer.registry(&self.state, &nodes);
            }
            // Requests (ours and other clients'), the debug uplinks and the radio samples: read
            // by the phases that show them (the MQTT ring and the radio page, T42).
            Published::Cmd
            | Published::Set(..)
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

    /// Bring node `addr`'s `NodeState` in line with the retained data.
    fn rebuild(&mut self, addr: u32) {
        let node = self.registry.get(&addr).map(|node| NodeState {
            node: node.clone(),
            addr_num: addr,
            pending: self.pending.get(&addr).cloned().unwrap_or_default(),
            states: self.states.get(&addr).cloned().unwrap_or_default(),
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

    /// Send `op` on `gateway/cmd` and keep `reply` for its answer, within the op's answer time.
    fn ask_gateway(&mut self, op: &GatewayOp, reply: Reply<serde_json::Value>) {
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
        let request = RpcRequest {
            id: id.clone(),
            op: op.name().to_string(),
            params: op.params(),
        };
        let body = match serde_json::to_vec(&request) {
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
        self.rpcs.insert(id, Instant::now() + op.timeout(), reply);
    }

    /// Publish a message of the explorer's form. The bridge refuses a retained request (the
    /// MQTT API, *Retained*), so that is refused here before it reaches the broker.
    fn publish(&mut self, topic: &str, payload: Vec<u8>, qos: u8, retain: bool) -> Result<(), Error> {
        if topic.is_empty() || topic.contains(['+', '#', '\0']) {
            return Err(Error::Invalid(
                "a topic to publish to is not empty and has no wildcard (+, #)".into(),
            ));
        }
        if payload.len() > tower_mqtt::mqtt::MAX_PAYLOAD {
            return Err(Error::Invalid(format!(
                "the payload is over {} KiB",
                tower_mqtt::mqtt::MAX_PAYLOAD / 1024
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
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let message = self.state.mqtt_ring().push(mqtt_log::Incoming {
            topic,
            payload,
            retained,
            qos,
            direction: Direction::of(&class),
            ours,
            ts_ms,
        });
        self.observer.mqtt_message(&self.state, &message);
    }

    /// Check, save and take on new settings. What the gateway runs with (the mode, the dongle,
    /// the broker, the prefix in local mode) takes effect at once while no local gateway has
    /// started (searching, refused, busy), and at the next start once one has: a started
    /// gateway cannot be stopped. In remote mode a new broker or prefix reconnects the link at
    /// once, and the local mode starts the supervisor.
    fn save_settings(&mut self, new: Settings) -> Result<Applied, Error> {
        // Checked as given: validation would quietly replace what the user has to correct.
        new.check().map_err(Error::Invalid)?;
        let new = new.validated();
        new.save(&self.state.paths.settings())
            .map_err(|e| Error::Io(format!("saving {}: {e}", self.state.paths.settings().display())))?;
        let old = {
            let mut s = self.state.write();
            s.first_run = false;
            std::mem::replace(&mut s.settings, Arc::new(new.clone()))
        };
        if old.mqtt_log_size != new.mqtt_log_size {
            self.state.mqtt_ring().set_capacity(new.mqtt_log_size as usize);
        }
        self.observer.settings_changed(&self.state, &old, &new);
        self.sync_api();
        let gateway = old.gateway != new.gateway || old.broker != new.broker || old.prefix != new.prefix;
        let new = self.state.settings();
        // Handed to the supervisor (local mode), which takes them until a gateway started.
        let offer = match &self.supervisor {
            Some(retune) if gateway => Some(retune.offer(new.clone())),
            _ => None,
        };
        self.ran = match (offer, std::mem::replace(&mut self.ran, Ran::NotYet)) {
            (Some(Offer::Trying), _) => Ran::RemoteRefused,
            // Taken, or the gateway started with the settings the supervisor had: no refusal.
            (Some(Offer::Taken | Offer::Started), Ran::RemoteRefused) => Ran::NotYet,
            (_, ran) => ran,
        };
        self.sync_restart_pending();
        match (&self.supervisor, offer) {
            // Local mode, nothing of the gateway changed.
            (Some(_), None) => Ok(Applied::Now),
            // A started gateway keeps what it runs with: at once only when the settings keep it as
            // it runs (the dongle it runs on chosen again, or kept instead of the one
            // remembered), and the hub has heard of its start.
            (Some(_), Some(Offer::Started)) => {
                let keeps = matches!(self.ran, Ran::With(_)) && !self.state.read().restart_pending;
                Ok(if keeps { Applied::Now } else { Applied::AtNextStart })
            }
            (Some(_), Some(Offer::Trying)) => Ok(Applied::AtNextStart),
            (Some(_), Some(Offer::Taken)) => {
                self.set_prefix(&new.prefix);
                if new.gateway.mode == GatewayMode::Remote {
                    // The supervisor ends at its next look; nothing of it ran.
                    self.supervisor = None;
                    self.set_gateway(GatewayState::Off);
                    self.connect_remote(&new);
                }
                Ok(Applied::Now)
            }
            // Remote mode.
            (None, _) if new.gateway.mode == GatewayMode::Local => {
                self.disconnect();
                self.set_link(LinkState::Disconnected);
                self.set_prefix(&new.prefix);
                self.supervise(new);
                Ok(Applied::Now)
            }
            (None, _) if old.remote != new.remote || old.prefix != new.prefix => {
                self.set_prefix(&new.prefix);
                self.connect_remote(&new);
                Ok(Applied::Now)
            }
            (None, _) => Ok(Applied::Now),
        }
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
            self.state.write().api = api;
            self.observer.refresh(&self.state);
        }
    }
}

/// A window that closed without a join, in the log: the one step of a pairing the dongle does not
/// log itself (its "pairing window open" and "node .. paired, SAS .." lines are already there,
/// with the bridge's note on the join).
fn log_pairing(before: Option<&payload::Pairing>, now: &payload::Pairing) {
    let was_open = before.is_some_and(|p| p.is_open());
    if was_open && now.state == "idle" && now.joined.is_none() {
        tracing::info!("pairing window closed, no node joined");
    }
}

/// Now, in Unix seconds (the `ts` of the MQTT API).
fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Whether settings saved since the local gateway started with `started` apply only at the app's
/// next start (a started gateway cannot be stopped): anything else it runs with changed (the
/// mode, the reset on attach, the broker, the prefix), or the choice of its dongle did and does
/// not name the one it runs on (`gateway`). Choosing the running dongle again, or keeping it
/// instead of the one remembered, needs no restart; nor does any choice of the dongle in the
/// simulation (`simulated`), whose gateway runs on none.
fn restart_pending(started: &Settings, now: &Settings, gateway: &GatewayState, simulated: bool) -> bool {
    let (was, is) = (&started.gateway, &now.gateway);
    if was.mode != is.mode
        || was.reset_on_attach != is.reset_on_attach
        || started.broker != now.broker
        || started.prefix != now.prefix
    {
        return true;
    }
    if simulated || was.same_dongle_choice(is) {
        return false;
    }
    let Some(running) = gateway.dongle() else {
        return true;
    };
    let names_it = match is.port_choice() {
        Some(configured) => same_port(configured, &running.port),
        None => running.usb_serial.is_some() && is.dongle_choice() == running.usb_serial.as_deref(),
    };
    !names_it
}

/// Why the app has no gateway, in the log's words; `None` while one starts or runs.
fn no_gateway(gateway: &GatewayState) -> Option<String> {
    match gateway {
        GatewayState::Off | GatewayState::Starting { .. } | GatewayState::Running { .. } => None,
        GatewayState::Searching { reason, .. } => Some(reason.clone()),
        GatewayState::Refused { reason, .. } => Some(reason.clone()),
        GatewayState::Busy { port, error } => Some(match port {
            Some(port) => format!("{port} is busy: {error}"),
            None => error.clone(),
        }),
        GatewayState::Lost { error } => Some(error.clone()),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;
    use crate::Paths;
    use crate::observer::Silent;

    #[test]
    fn the_log_says_why_there_is_no_gateway() {
        let port = Some("/dev/ttyUSB0".to_string());
        let refused = GatewayState::Refused {
            port: port.clone(),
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
            error: "opening /dev/x: No such file or directory".into(),
        };
        assert!(no_gateway(&lost).unwrap().contains("No such file"));
        let running = GatewayState::Running {
            port: "/dev/ttyUSB0".into(),
            addr: "0x00000001".into(),
            serial_up: false,
            usb_serial: None,
            chosen: Some(crate::state::Chosen::Only),
        };
        assert_eq!(no_gateway(&running), None);
    }

    #[test]
    fn a_restart_is_pending_only_when_the_gateway_would_not_run_as_it_does() {
        const A: &str = "bc-usb-dongle-r1.0-8cf56936bcb1";
        const B: &str = "bc-usb-dongle-r1.0-0e4951c19b97";
        let with = |port: &str, dongle: &str| {
            let mut s = Settings::default();
            s.gateway.port = port.into();
            s.gateway.dongle = dongle.into();
            s
        };
        let running = |port: &str, serial: &str| GatewayState::Running {
            port: port.into(),
            addr: "0x00000001".into(),
            serial_up: true,
            usb_serial: Some(serial.into()),
            chosen: Some(crate::state::Chosen::Remembered),
        };
        let on_a = running("/dev/cu.usbserial-14330", A);
        let started = with("auto", A);
        // Nothing changed, or something the gateway does not run with.
        assert!(!restart_pending(&started, &started, &on_a, false));
        let mut theme = started.clone();
        theme.retention_days = 7;
        assert!(!restart_pending(&started, &theme, &on_a, false));
        // Another dongle chosen, by its serial number or its port: after a restart.
        assert!(restart_pending(&started, &with("auto", B), &on_a, false));
        assert!(restart_pending(
            &started,
            &with("/dev/cu.usbserial-14120", A),
            &on_a,
            false
        ));
        // The running one chosen again, by either: no restart (an undo, or its port named).
        assert!(!restart_pending(
            &started,
            &with("/dev/tty.usbserial-14330", A),
            &on_a,
            false
        ));
        // A substitute (B runs, A remembered) kept by choosing it.
        let on_b = running("/dev/cu.usbserial-14120", B);
        assert!(!restart_pending(&started, &with("auto", B), &on_b, false));
        // The first dongle remembered by the hub itself.
        assert!(!restart_pending(&with("auto", ""), &started, &on_a, false));
        // "auto" in another case, or none: the same choice.
        assert!(!restart_pending(&started, &with(" AUTO ", A), &on_a, false));
        assert!(!restart_pending(&started, &with("", A), &on_a, false));
        // The memory cleared: a restart could take another of several dongles, so it waits.
        assert!(restart_pending(&started, &with("auto", ""), &on_a, false));
        // What else the gateway runs with: after a restart, whatever the dongle.
        let mut prefix = started.clone();
        prefix.prefix = "home/".into();
        assert!(restart_pending(&started, &prefix, &on_a, false));
        let mut remote = started.clone();
        remote.gateway.mode = GatewayMode::Remote;
        assert!(restart_pending(&started, &remote, &on_a, false));
        // No running gateway to compare with: another choice waits for the restart.
        let lost = GatewayState::Lost {
            error: "the engine stopped".into(),
        };
        assert!(restart_pending(&started, &with("auto", B), &lost, false));
        // The simulated gateway runs on no dongle: choosing one changes nothing it runs with.
        assert!(!restart_pending(&started, &with("auto", B), &on_a, true));
        assert!(restart_pending(&started, &prefix, &on_a, true));
    }

    /// A hub without its thread, on a data folder of its own, with `settings` taken on.
    fn hub(settings: Settings) -> (tempfile::TempDir, Hub) {
        let dir = tempfile::tempdir().unwrap();
        let paths = Paths::at(dir.path());
        let lock = InstanceLock::acquire(&paths.lock(), "test").unwrap().unwrap();
        let state = Arc::new(ServiceState::new(
            paths,
            false,
            "test".into(),
            "0".into(),
            None,
            settings,
            false,
        ));
        let (tx, _rx) = mpsc::channel();
        (dir, Hub::new(state, Arc::new(Silent), lock, tx, None))
    }

    #[test]
    fn the_dongle_the_hub_remembers_is_what_the_gateway_runs_with() {
        const A: &str = "bc-usb-dongle-r1.0-8cf56936bcb1";
        const B: &str = "bc-usb-dongle-r1.0-0e4951c19b97";
        let with = |port: &str, dongle: &str| {
            let mut s = Settings::default();
            s.gateway.port = port.into();
            s.gateway.dongle = dongle.into();
            s
        };
        let pending = |hub: &Hub| hub.state.read().restart_pending;

        // A port named in the settings, and the dongle moved to another socket before it was
        // remembered: the port no longer names it, yet the gateway runs as it started.
        let started = with("/dev/cu.usbserial-14330", "");
        let (_dir, mut hub) = hub(started.clone());
        hub.ran = Ran::With(Arc::new(started.clone()));
        hub.set_gateway(GatewayState::Running {
            port: "/dev/cu.usbserial-14120".into(),
            addr: "0x00000001".into(),
            serial_up: true,
            usb_serial: Some(A.into()),
            chosen: Some(crate::state::Chosen::Configured),
        });
        assert!(!pending(&hub));
        hub.remember(A, &started);
        assert_eq!(hub.state.settings().gateway.dongle, A);
        assert_eq!(
            Settings::load(&hub.state.paths.settings())
                .settings
                .gateway
                .dongle,
            A,
            "saved"
        );
        assert!(!pending(&hub), "the hub's own write waits for no restart");

        // A gateway lost after its start: nothing runs to compare with, still no restart.
        let started = with("auto", "");
        let (_dir, mut hub) = self::hub(started.clone());
        hub.ran = Ran::With(Arc::new(started.clone()));
        hub.remember(A, &started);
        hub.set_gateway(GatewayState::Lost {
            error: "the engine stopped".into(),
        });
        assert!(!pending(&hub));

        // The choice changed since the gateway started: the newer one is kept.
        let (_dir, mut hub) = self::hub(with("auto", B));
        hub.ran = Ran::With(Arc::new(started.clone()));
        hub.remember(A, &started);
        assert_eq!(hub.state.settings().gateway.dongle, B);
    }

    #[test]
    fn remote_mode_during_a_try_waits_for_the_next_start() {
        let (_dir, mut hub) = hub(Settings::default());
        hub.supervisor = Some(Arc::new(supervisor::Retune::trying()));
        let mut remote = Settings::default();
        remote.gateway.mode = GatewayMode::Remote;
        remote.remote.host = "127.0.0.1".into();
        // Refused by the supervisor, which searches on: the app says why it stays local.
        assert_eq!(hub.save_settings(remote), Ok(Applied::AtNextStart));
        assert!(hub.state.read().restart_pending);
        assert!(hub.supervisor.is_some() && hub.ran == Ran::RemoteRefused);
        assert_eq!(hub.state.settings().gateway.mode, GatewayMode::Remote, "saved");
        // Local mode again: taken by the try, nothing waits any more.
        assert_eq!(hub.save_settings(Settings::default()), Ok(Applied::Now));
        assert!(!hub.state.read().restart_pending);

        // A gateway that started before the hub heard of it (its broker not ready yet): not a
        // refusal, and once the hub knows what it started with, the restart is pending.
        let started = Settings::default();
        let (_dir, mut hub) = self::hub(started.clone());
        hub.supervisor = Some(Arc::new(supervisor::Retune::after_start()));
        let mut prefix = started.clone();
        prefix.prefix = "home/".into();
        assert_eq!(hub.save_settings(prefix), Ok(Applied::AtNextStart));
        assert!(hub.ran == Ran::NotYet && !hub.state.read().restart_pending);
        hub.ran = Ran::With(Arc::new(started));
        hub.sync_restart_pending();
        assert!(hub.state.read().restart_pending);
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
        rpcs.answer("b", Err(Error::Refused("not found".into())));
        assert_eq!(
            answered.try_iter().collect::<Vec<_>>(),
            [Ok(serde_json::json!(1))]
        );
        assert_eq!(
            refused.try_iter().collect::<Vec<_>>(),
            [Err(Error::Refused("not found".into()))]
        );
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
        let state = Arc::new(ServiceState::new(
            paths.clone(),
            true,
            "test".into(),
            "0".into(),
            None,
            Settings::default(),
            false,
        ));
        let (tx, rx) = mpsc::channel();
        let failed = Hub::spawn_with(
            state.clone(),
            Arc::new(Silent),
            lock,
            tx.clone(),
            rx,
            Some(Scenario::default()),
            |_run| Err(std::io::Error::other("no thread to have")),
        );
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
