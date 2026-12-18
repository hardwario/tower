//! The hub thread: the service's one writer. Every other thread (the supervisor, the link, the
//! service's methods) sends it a [`HubMsg`]; it updates the [`ServiceState`], tells the
//! [`Observer`], and answers RPCs. One std channel instead of a select over several: the
//! messages are few and small, and a 250 ms receive timeout is the clock of the RPC deadlines
//! and the periodic refresh.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use rumqttc::QoS;
use serde::de::DeserializeOwned;
use tower_mqtt::payload::{self, RpcRequest, RpcResponse};
use tower_mqtt::tls::{self, ClientTlsFlags, Target};
use tower_mqtt::topics::{self, Published};

use crate::link::{self, Link, LinkEvent};
use crate::mqtt_log::{self, Direction};
use crate::observer::Observer;
use crate::service::{Applied, PublishError, RpcError};
use crate::settings::{GatewayMode, Settings, login};
use crate::simulate::Pace;
use crate::state::{BrokerState, EventSample, GatewayState, LinkState, NodeState, ServiceState, StateSample};
use crate::supervisor;

/// The observer's periodic refresh.
const REFRESH_EVERY: Duration = Duration::from_secs(5);

/// How long the broker's echo of our own publish is waited for: the link subscribes to the topics
/// it publishes to (MQTT 3.1.1 has no "no local"), so each comes back once; the feed already holds
/// it as ours.
const ECHO_WITHIN: Duration = Duration::from_secs(5);

pub(crate) enum HubMsg {
    Gateway(GatewayState),
    Broker(BrokerState),
    GatewayLog(String),
    /// The embedded broker listens there: connect the link.
    BrokerReady(SocketAddr),
    Link {
        generation: u64,
        event: LinkEvent,
    },
    Rpc {
        op: String,
        params: serde_json::Value,
        timeout: Duration,
        reply: Sender<Result<serde_json::Value, RpcError>>,
    },
    Settings {
        settings: Box<Settings>,
        reply: Sender<Result<Applied, String>>,
    },
    /// A message from the MQTT explorer's publish form.
    Publish {
        topic: String,
        payload: Vec<u8>,
        qos: u8,
        retain: bool,
        reply: Sender<Result<(), PublishError>>,
    },
    ClearMqttLog,
    Shutdown,
}

struct PendingRpc {
    deadline: Instant,
    reply: Sender<Result<serde_json::Value, RpcError>>,
}

pub(crate) struct Hub {
    state: Arc<ServiceState>,
    observer: Arc<dyn Observer>,
    tx: Sender<HubMsg>,
    /// The normalized prefix the link reads.
    prefix: String,
    link: Option<Link>,
    generation: u64,
    connected: bool,
    /// The supervisor's stop flag (local mode).
    stop: Arc<AtomicBool>,
    /// The retained node data, as the broker has it; a node's `NodeState` is built from these
    /// once its registry row is there (the retained topics come in any order).
    registry: BTreeMap<u32, payload::Node>,
    states: BTreeMap<u32, BTreeMap<String, payload::State>>,
    pending: BTreeMap<u32, Vec<payload::PendingEntry>>,
    /// The newest `ts` of each node's states and events.
    heard: BTreeMap<u32, u64>,
    rpcs: HashMap<String, PendingRpc>,
    /// This run's RPC id prefix and counter.
    rpc_session: String,
    next_rpc: u64,
    /// Topics whose payload could not be read: each is logged once.
    warned: HashSet<String>,
    /// What we published lately, to know the broker's echo (topic, payload, when).
    sent: VecDeque<(String, Vec<u8>, Instant)>,
}

impl Hub {
    /// Start the hub thread (and, in local mode, the supervisor).
    pub(crate) fn spawn(
        state: Arc<ServiceState>,
        observer: Arc<dyn Observer>,
        tx: Sender<HubMsg>,
        rx: Receiver<HubMsg>,
        simulated: Option<Pace>,
    ) -> std::io::Result<std::thread::JoinHandle<()>> {
        let settings = state.settings();
        let mut session = [0u8; 3];
        let _ = getrandom::fill(&mut session);
        let mut hub = Hub {
            state,
            observer,
            tx,
            prefix: topics::normalize_prefix(&settings.prefix),
            link: None,
            generation: 0,
            connected: false,
            stop: Arc::new(AtomicBool::new(false)),
            registry: BTreeMap::new(),
            states: BTreeMap::new(),
            pending: BTreeMap::new(),
            heard: BTreeMap::new(),
            rpcs: HashMap::new(),
            rpc_session: session.iter().map(|b| format!("{b:02x}")).collect(),
            next_rpc: 0,
            warned: HashSet::new(),
            sent: VecDeque::new(),
        };
        match settings.gateway.mode {
            GatewayMode::Local => {
                supervisor::spawn(
                    settings.clone(),
                    simulated,
                    hub.tx.clone(),
                    hub.stop.clone(),
                    hub.state.ports.clone(),
                )?;
            }
            GatewayMode::Remote => hub.connect_remote(&settings),
        }
        std::thread::Builder::new()
            .name("hub".into())
            .spawn(move || hub.run(rx))
    }

    fn run(mut self, rx: Receiver<HubMsg>) {
        let mut refreshed = Instant::now();
        loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(HubMsg::Shutdown) | Err(RecvTimeoutError::Disconnected) => break,
                Ok(msg) => self.handle(msg),
                Err(RecvTimeoutError::Timeout) => {}
            }
            self.expire_rpcs();
            if refreshed.elapsed() >= REFRESH_EVERY {
                refreshed = Instant::now();
                self.observer.refresh(&self.state);
            }
        }
        self.stop.store(true, Ordering::Relaxed);
        if let Some(link) = self.link.take() {
            link.stop();
        }
        for (_, rpc) in self.rpcs.drain() {
            let _ = rpc.reply.send(Err(RpcError::Stopped));
        }
    }

    fn handle(&mut self, msg: HubMsg) {
        match msg {
            HubMsg::Gateway(gateway) => {
                self.state.write().gateway = gateway.clone();
                self.observer.gateway(&self.state, &gateway);
            }
            HubMsg::Broker(broker) => {
                self.state.write().broker = broker.clone();
                self.observer.broker(&self.state, &broker);
            }
            HubMsg::GatewayLog(line) => {
                self.state.push_gateway_log(&line);
                self.observer.gateway_log(&self.state, &line);
            }
            HubMsg::BrokerReady(addr) => {
                let settings = self.state.settings();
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
            HubMsg::Link { generation, event } if generation == self.generation => self.on_link(event),
            HubMsg::Link { .. } => {}
            HubMsg::Rpc {
                op,
                params,
                timeout,
                reply,
            } => self.rpc(op, params, timeout, reply),
            HubMsg::Settings { settings, reply } => {
                let _ = reply.send(self.save_settings(*settings));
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
            HubMsg::ClearMqttLog => self.state.mqtt_ring().clear(),
            HubMsg::Shutdown => {}
        }
    }

    fn set_link(&mut self, link: LinkState) {
        self.state.write().link = link.clone();
        self.observer.link(&self.state, &link);
    }

    /// Replace the link with one to `target`, reading `filter`.
    fn connect(&mut self, target: &Target, creds: Option<&tower_mqtt::mqtt::Credentials>, filter: String) {
        if let Some(old) = self.link.take() {
            old.stop();
        }
        self.connected = false;
        self.generation += 1;
        self.sent.clear();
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
                if let Some(old) = self.link.take() {
                    old.stop();
                }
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
                self.set_link(LinkState::Connected { target });
                if had_nodes {
                    self.observer.registry(&self.state, &[]);
                }
            }
            LinkEvent::Down(error) => {
                self.connected = false;
                self.set_link(LinkState::Connecting {
                    target,
                    error: Some(error),
                });
                // A clean session: the answers to what is in flight are lost with the link.
                for (_, rpc) in self.rpcs.drain() {
                    let _ = rpc.reply.send(Err(RpcError::LinkLost));
                }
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
                self.on_message(&topic, &payload);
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

    fn on_message(&mut self, topic: &str, payload: &[u8]) {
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
                if !self.rpcs.contains_key(&id) {
                    return; // another client's answer
                }
                let Some(rsp) = self.parse::<RpcResponse>(topic, payload) else {
                    return;
                };
                if let Some(rpc) = self.rpcs.remove(&id) {
                    let _ = rpc.reply.send(if rsp.ok {
                        Ok(rsp.data)
                    } else {
                        Err(RpcError::Failed(rsp.error.unwrap_or_default()))
                    });
                }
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

    fn rpc(
        &mut self,
        op: String,
        params: serde_json::Value,
        timeout: Duration,
        reply: Sender<Result<serde_json::Value, RpcError>>,
    ) {
        let link = match &self.link {
            Some(link) if self.connected => link,
            _ => {
                let _ = reply.send(Err(RpcError::LinkDown));
                return;
            }
        };
        self.next_rpc += 1;
        let id = format!("hub-{}-{}", self.rpc_session, self.next_rpc);
        debug_assert!(payload::valid_request_id(&id));
        let request = RpcRequest {
            id: id.clone(),
            op,
            params,
        };
        let body = match serde_json::to_vec(&request) {
            Ok(body) => body,
            Err(e) => {
                let _ = reply.send(Err(RpcError::Failed(e.to_string())));
                return;
            }
        };
        let topic = topics::gateway_cmd(&self.prefix);
        if link
            .client
            .try_publish(topic.as_str(), QoS::AtLeastOnce, false, body.clone())
            .is_err()
        {
            let _ = reply.send(Err(RpcError::LinkDown));
            return;
        }
        self.sent_ours(&topic, &body, false, 1);
        self.rpcs.insert(
            id,
            PendingRpc {
                deadline: Instant::now() + timeout,
                reply,
            },
        );
    }

    /// Publish a message of the explorer's form. The bridge refuses a retained request (the
    /// MQTT API, *Retained*), so that is refused here before it reaches the broker.
    fn publish(&mut self, topic: &str, payload: Vec<u8>, qos: u8, retain: bool) -> Result<(), PublishError> {
        if topic.is_empty() || topic.contains(['+', '#', '\0']) {
            return Err(PublishError::Invalid(
                "a topic to publish to is not empty and has no wildcard (+, #)".into(),
            ));
        }
        if payload.len() > tower_mqtt::mqtt::MAX_PAYLOAD {
            return Err(PublishError::Invalid(format!(
                "the payload is over {} KiB",
                tower_mqtt::mqtt::MAX_PAYLOAD / 1024
            )));
        }
        let qos_level = match qos {
            0 => QoS::AtMostOnce,
            1 => QoS::AtLeastOnce,
            _ => return Err(PublishError::Invalid("QoS is 0 or 1".into())),
        };
        let class = topics::classify_published(&self.prefix, topic);
        if retain && Direction::of(&class) == Direction::ToGateway {
            return Err(PublishError::RetainForbidden);
        }
        let link = match &self.link {
            Some(link) if self.connected => link,
            _ => return Err(PublishError::LinkDown),
        };
        link.client
            .try_publish(topic, qos_level, retain, payload.clone())
            .map_err(|_| PublishError::LinkDown)?;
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

    fn expire_rpcs(&mut self) {
        let now = Instant::now();
        let expired: Vec<String> = self
            .rpcs
            .iter()
            .filter(|(_, rpc)| rpc.deadline <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in expired {
            if let Some(rpc) = self.rpcs.remove(&id) {
                let _ = rpc.reply.send(Err(RpcError::Timeout));
            }
        }
    }

    /// Check, save and take on new settings. What the gateway runs with (the mode, the dongle,
    /// the broker, the prefix in local mode) takes effect at the next start: a started gateway
    /// cannot be stopped. In remote mode a new broker or prefix reconnects the link at once.
    fn save_settings(&mut self, new: Settings) -> Result<Applied, String> {
        // Checked as given: validation would quietly replace what the user has to correct.
        new.check()?;
        let new = new.validated();
        new.save(&self.state.paths.settings())
            .map_err(|e| format!("saving {}: {e}", self.state.paths.settings().display()))?;
        let old = {
            let mut s = self.state.write();
            s.first_run = false;
            std::mem::replace(&mut s.settings, Arc::new(new.clone()))
        };
        if old.mqtt_log_size != new.mqtt_log_size {
            self.state.mqtt_ring().set_capacity(new.mqtt_log_size as usize);
        }
        self.observer.settings_changed(&self.state, &old, &new);
        let remote = old.gateway.mode == GatewayMode::Remote && new.gateway.mode == GatewayMode::Remote;
        if remote && (old.remote != new.remote || old.prefix != new.prefix) {
            self.prefix = topics::normalize_prefix(&new.prefix);
            self.connect_remote(&new);
            return Ok(Applied::Now);
        }
        let restart = old.gateway != new.gateway || old.broker != new.broker || old.prefix != new.prefix;
        Ok(if restart {
            Applied::AtNextStart
        } else {
            Applied::Now
        })
    }
}

/// A window that closed without a join, in the log: the one step of a pairing the dongle does not
/// log itself (its "pairing window open" and "node .. paired, SAS .." lines are already there,
/// with the bridge's note on the join).
fn log_pairing(before: Option<&payload::Pairing>, now: &payload::Pairing) {
    let was_open = before.is_some_and(|p| p.state == "open");
    if was_open && now.state == "idle" && now.joined.is_none() {
        tracing::info!("pairing window closed, no node joined");
    }
}
