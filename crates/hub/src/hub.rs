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
use crate::service::ServiceHandle;
use crate::settings::{Applied, BrokerSettings, GatewayMode, Settings, login};
use crate::simulate::SimRequest;
use crate::state::{EventSample, GatewayState, LinkState, NodeState, ServiceState, StateSample};
use crate::supervisor;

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
    sim: Option<Sender<SimRequest>>,
    /// Newer settings for the supervisor; `None` when its thread could not start.
    supervisor: Option<Sender<Arc<Settings>>>,
    /// What the embedded broker runs with, once a gateway started it: until the service's end.
    broker: Option<BrokerSettings>,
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
        let hub = Hub {
            prefix: topics::normalize_prefix(&state.settings().prefix),
            state,
            observer,
            tx,
            sim: None,
            supervisor: None,
            broker: None,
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

    /// What the service runs with, started by the thread that ends it: the supervisor, which runs
    /// the gateway in local mode, the link to the remote broker in remote mode, and the API server
    /// when the settings turn it on.
    fn start(&mut self) {
        self.sync_api();
        let settings = self.state.settings();
        match supervisor::spawn(&self.state, self.tx.clone()) {
            Ok(newer) => self.supervisor = Some(newer),
            Err(e) => {
                tracing::warn!("starting the gateway's supervisor: {e}");
                self.supervise(settings.clone());
            }
        }
        match settings.gateway.mode {
            // The link follows the gateway (`BrokerReady`).
            GatewayMode::Local => {}
            GatewayMode::Remote => self.connect_remote(&settings),
        }
    }

    /// Hand newer settings to the supervisor: it starts the gateway again with them, or leaves it
    /// stopped in remote mode.
    fn supervise(&mut self, settings: Arc<Settings>) {
        let mode = settings.gateway.mode;
        let taken = (self.supervisor.as_ref()).is_some_and(|newer| newer.send(settings).is_ok());
        if !taken && mode == GatewayMode::Local {
            self.set_gateway(GatewayState::Lost {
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
            HubMsg::BrokerReady { addr, started } => {
                self.broker = Some(started.broker.clone());
                if self.is_local() {
                    self.connect_local(addr, &started);
                }
            }
            HubMsg::GatewayStopped => {
                if self.is_local() {
                    self.disconnect();
                }
            }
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
            HubMsg::Shutdown => {}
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

    /// Local mode: connect to the embedded broker at `addr`, on which the gateway `started`: it
    /// publishes under the prefix it started with, and its broker takes the login it started with
    /// (newer settings may have been saved meanwhile).
    fn connect_local(&mut self, addr: SocketAddr, started: &Settings) {
        self.set_prefix(&started.prefix);
        let target = Target {
            host: addr.ip().to_string(),
            port: addr.port(),
            tls: None,
        };
        match login(&started.broker.username, &started.broker.password, "broker") {
            // The embedded broker is ours: the explorer sees everything on it.
            Ok(creds) => self.connect(&target, creds.as_ref(), "#".into()),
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
            // The node's own message says that the renewal is over.
            Published::KeyRenewed(addr) => {
                tracing::info!("node {} has a new link key", topics::node_hex(addr));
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

    /// Check, save and take on new settings. They take effect at once: in local mode another
    /// dongle, prefix or reset on attach stops the gateway and starts it again, in remote mode
    /// another broker or prefix connects the link again, and another mode does the one or the other.
    /// Only the embedded broker's own settings wait for the next start once it runs.
    fn save_settings(&mut self, new: Settings) -> Result<Applied, Error> {
        // Checked as given: validation would quietly replace what the user has to correct.
        new.check().map_err(Error::Invalid)?;
        let new = new.validated();
        let old = self.state.settings();
        let restarts = old.gateway != new.gateway || old.prefix != new.prefix;
        if restarts && self.pairing() {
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
        if old.mqtt_log_size != new.mqtt_log_size {
            self.state.mqtt_ring().set_capacity(new.mqtt_log_size as usize);
        }
        self.observer.settings_changed(&self.state, &old, &new);
        self.sync_api();
        let broker = old.broker != new.broker;
        match (old.gateway.mode, new.gateway.mode) {
            (GatewayMode::Local, GatewayMode::Local) => {
                // A broker that has not started (its port was taken) starts with the new settings.
                if restarts || (broker && self.broker.is_none()) {
                    self.supervise(new.clone());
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
                self.supervise(new.clone());
            }
            (GatewayMode::Remote, GatewayMode::Remote) => {
                if old.remote != new.remote || old.prefix != new.prefix {
                    self.set_prefix(&new.prefix);
                    self.connect_remote(&new);
                }
            }
        }
        let waits = broker && self.broker.as_ref().is_some_and(|runs| *runs != new.broker);
        Ok(if waits { Applied::AtNextStart } else { Applied::Now })
    }

    /// Whether a node is being paired to the running local gateway: a pairing window is open, or
    /// a cable pairing is under way.
    fn pairing(&self) -> bool {
        let s = self.state.read();
        let running = matches!(s.gateway, GatewayState::Running { .. });
        let window = s.pairing.as_ref().is_some_and(|p| p.state == "open");
        running && (window || self.state.ports.pairing_by_cable())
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
/// log itself (its "pairing window open" and "node .. paired" lines are already there).
fn log_pairing(before: Option<&payload::Pairing>, now: &payload::Pairing) {
    let was_open = before.is_some_and(|p| p.state == "open");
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
    use crate::scenario::Scenario;
    use crate::simulate::Simulated;
    use crate::state::SeenDongle;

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
            Arc::new(Simulated::new(Scenario::default())),
            "test".into(),
            "0".into(),
            None,
            Settings::default(),
            false,
        ));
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
