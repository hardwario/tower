//! An MQTT **client** of a gateway: `tower nodes …` and `tower gateway status` talk to any running
//! bridge (on a screen or as a service) through the broker, never through its serial port. One request =
//! publish `gateway/cmd` with a fresh uuid, wait for the matching id on the session's ONE shared
//! `gateway/rsp/+` subscription. Synchronous rumqttc throughout, which stays in here: a [`Session`] hands
//! out [`Message`]s.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use rumqttc::{Client, Connection, ConnectionError, Event as MqttEvent, Incoming, Outgoing, Publish, QoS};
use serde::de::DeserializeOwned;
use tower_host::term::sanitize_line;

use crate::api::{self, ErrorCode, Request, Response};
use crate::config::{ConfigError, Server};
use crate::login::Credentials;
use crate::pair::Registrar;
use crate::payload::{GatewayState, Node, RpcRequest, SCHEMA, State, Status, Table};
use crate::topics::{self, Published};
use crate::{link, tls};

/// Where and how a client connects: the broker a bridge publishes to, the login, the topic prefix (the
/// gateway's) and the time to wait for an answer. Plain data; the CLI builds it from its flags.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub server: Server,
    pub login: Option<Credentials>,
    /// The MQTT topic prefix (must match the gateway's), as given.
    pub prefix: String,
    /// How long the gateway may take to answer ([`api::request::ANSWER_WITHIN`], unless somebody says
    /// otherwise); a request that takes longer by its nature is given its time
    /// ([`Request::timeout`]).
    pub timeout: Duration,
}

/// Why a client did not get what it asked for.
#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// No session with the broker.
    #[error("the broker at {url}: {why}")]
    Connect { url: String, cause: Cause, why: String },
    #[error("the connection to the broker broke: {0}")]
    Lost(String),
    /// The broker says that the gateway is gone, or it has never heard of one.
    #[error("no gateway is online on this broker")]
    Offline,
    /// The bridge and this program do not speak the same API ([`SCHEMA`]).
    #[error("the gateway publishes MQTT schema {0} and this program speaks {SCHEMA}: update one of them")]
    Schema(u32),
    /// The gateway is online and did not answer. What was asked may have been done all the same.
    #[error("the gateway did not answer")]
    NoAnswer,
    /// The gateway, or the node behind it, says no.
    #[error(transparent)]
    Refused(#[from] api::Error),
}

/// What [`ClientError::Connect`] looks like, for the advice that goes with it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// Nobody listens there.
    NotRunning,
    /// The TLS handshake failed.
    Tls,
    /// Somebody listens there and says nothing (a TLS port can keep a plain client waiting: some TLS
    /// stacks wait for a whole record instead of refusing the first byte).
    Silent,
    /// It closed the connection, or refused the login. Some brokers close it without a reason where a
    /// login is missing or wrong, and a TLS port does on the first byte that is not TLS.
    Closed,
    Other,
}

impl Cause {
    fn of(e: &ConnectionError) -> Self {
        use ConnectionError as E;
        match e {
            E::Io(io) if io.kind() == std::io::ErrorKind::ConnectionRefused => Self::NotRunning,
            E::Tls(_) => Self::Tls,
            E::NetworkTimeout => Self::Silent,
            E::ConnectionRefused(_) | E::Io(_) | E::MqttState(_) | E::NotConnAck(_) => Self::Closed,
            _ => Self::Other,
        }
    }
}

/// What came on a topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Message {
    pub topic: String,
    pub payload: Vec<u8>,
    /// The broker had stored it: it is from before the subscription.
    pub retained: bool,
}

/// What a session hears next ([`Session::listen`]).
#[derive(Debug)]
pub enum Heard {
    Message(Message),
    /// Nothing until the deadline.
    Silence,
    /// The connection broke. The next call tries to connect again.
    Lost(String),
    /// It is back, with its subscriptions.
    Back,
}

/// A connected client session.
pub struct Session {
    client: Client,
    connection: Connection,
    prefix: String,
    timeout: Duration,
    /// What is subscribed to, made again on every new connection (a clean session starts without).
    subscribed: Vec<String>,
    /// Messages that came while the session waited for something else.
    held: VecDeque<Message>,
    /// The gateway's last word about itself, once it is subscribed to.
    status: Option<Status>,
}

/// How long a gateway that is said to be offline may take to prove otherwise: its first words may be on
/// their way.
const OFFLINE_GRACE: Duration = Duration::from_secs(1);

impl Session {
    pub fn connect(config: &ClientConfig) -> Result<Self, ClientError> {
        topics::check_prefix(&config.prefix).map_err(ConfigError::Prefix)?;
        let login = config.login.as_ref();
        let target = tls::resolve(&config.server)?;
        if let Some(w) = tls::cleartext_login_warning(&target, login.is_some()) {
            tracing::warn!("warning: {w}");
        }
        // Two clients of one id throw each other off the broker, and a process id is no name: two
        // computers, or two containers, have the same ones.
        let id = format!("tower-{}", uuid::Uuid::new_v4().simple());
        let (client, connection) = Client::new(link::options(id, &target, login), 32);
        let mut session = Self {
            client,
            connection,
            prefix: topics::normalize_prefix(&config.prefix),
            timeout: config.timeout,
            subscribed: Vec::new(),
            held: VecDeque::new(),
            status: None,
        };
        // Wait for the ConnAck so a refused/unreachable broker (or a refused certificate) fails
        // fast and clean.
        let failed = |cause, why: String| {
            let hint = match cause {
                Cause::Silent | Cause::Closed if target.tls.is_none() => {
                    format!(" ({})", tls::PLAIN_TO_TLS_HINT)
                }
                _ => String::new(),
            };
            ClientError::Connect {
                url: target.url(),
                cause,
                why: format!("{why}{hint}"),
            }
        };
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match session.poll(deadline) {
                Ok(Some(MqttEvent::Incoming(Incoming::ConnAck(_)))) => return Ok(session),
                Ok(Some(_)) => {}
                Ok(None) => return Err(failed(Cause::Silent, "no MQTT answer".into())),
                Err(Broken::Error(e)) => {
                    return Err(failed(Cause::of(&e), link::error_text(&e, &target.host)));
                }
                Err(Broken::Ended) => return Err(failed(Cause::Other, "the connection ended".into())),
            }
        }
    }

    /// The normalized topic prefix.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    fn poll(&mut self, deadline: Instant) -> Result<Option<MqttEvent>, Broken> {
        let left = deadline.saturating_duration_since(Instant::now());
        match self.connection.recv_timeout(left) {
            Ok(Ok(event)) => Ok(Some(event)),
            Ok(Err(e)) => Err(Broken::Error(Box::new(e))),
            Err(rumqttc::RecvTimeoutError::Timeout) => Ok(None),
            Err(rumqttc::RecvTimeoutError::Disconnected) => Err(Broken::Ended),
        }
    }

    /// The next message, or what became of the connection, until `deadline`.
    pub fn listen(&mut self, deadline: Instant) -> Heard {
        if let Some(message) = self.held.pop_front() {
            return Heard::Message(message);
        }
        self.listen_on(deadline)
    }

    fn listen_on(&mut self, deadline: Instant) -> Heard {
        loop {
            match self.poll(deadline) {
                Ok(Some(MqttEvent::Incoming(Incoming::Publish(p)))) => {
                    return Heard::Message(self.take(p));
                }
                Ok(Some(MqttEvent::Incoming(Incoming::ConnAck(_)))) => {
                    for filter in &self.subscribed {
                        let _ = self.client.try_subscribe(filter, QoS::AtLeastOnce);
                    }
                    return Heard::Back;
                }
                Ok(Some(_)) if Instant::now() < deadline => {}
                Ok(_) => return Heard::Silence,
                Err(e) => return Heard::Lost(e.to_string()),
            }
        }
    }

    fn take(&mut self, p: Publish) -> Message {
        if p.topic == topics::gateway_status(&self.prefix)
            && let Ok(status) = serde_json::from_slice(&p.payload)
        {
            self.status = Some(status);
        }
        Message {
            topic: p.topic.clone(),
            payload: p.payload.to_vec(),
            retained: p.retain,
        }
    }

    /// The next message until `deadline`; `None` when none came.
    pub fn next(&mut self, deadline: Instant) -> Result<Option<Message>, ClientError> {
        loop {
            match self.listen(deadline) {
                Heard::Message(message) => return Ok(Some(message)),
                Heard::Silence => return Ok(None),
                Heard::Lost(why) => return Err(ClientError::Lost(why)),
                Heard::Back => {}
            }
        }
    }

    /// Subscribe to `filter` for the rest of the session.
    pub fn subscribe(&mut self, filter: impl Into<String>) -> Result<(), ClientError> {
        let filter = filter.into();
        if self.subscribed.contains(&filter) {
            return Ok(());
        }
        self.client
            .subscribe(&filter, QoS::AtLeastOnce)
            .map_err(|e| ClientError::Lost(e.to_string()))?;
        self.subscribed.push(filter);
        Ok(())
    }

    /// Publish `payload`, and wait until the broker has it. (Publishing alone only hands it to the
    /// connection, which moves nothing until it is polled: a command that ends right after would have
    /// sent nothing.) What comes meanwhile is kept for [`next`](Self::next).
    pub fn publish(&mut self, topic: &str, payload: Vec<u8>) -> Result<(), ClientError> {
        self.client
            .publish(topic, QoS::AtLeastOnce, false, payload)
            .map_err(|e| ClientError::Lost(e.to_string()))?;
        let deadline = Instant::now() + self.timeout;
        let mut sent = None;
        loop {
            match self.poll(deadline) {
                Ok(Some(MqttEvent::Outgoing(Outgoing::Publish(id)))) => sent = Some(id),
                Ok(Some(MqttEvent::Incoming(Incoming::PubAck(ack)))) if sent == Some(ack.pkid) => {
                    return Ok(());
                }
                Ok(Some(MqttEvent::Incoming(Incoming::Publish(p)))) => {
                    let message = self.take(p);
                    self.held.push_back(message);
                }
                Ok(Some(_)) if Instant::now() < deadline => {}
                Ok(_) => return Err(ClientError::Lost("the message was not confirmed".into())),
                Err(e) => return Err(ClientError::Lost(e.to_string())),
            }
        }
    }

    /// Ask the gateway: the result of `request` (`()` for one without), or why there is none.
    pub fn request<T: DeserializeOwned>(&mut self, request: &Request) -> Result<T, ClientError> {
        self.request_beside(request, |_| {})
    }

    /// [`request`](Self::request) for a session with subscriptions of its own: what they bring while
    /// the answer is awaited goes to `other`.
    pub fn request_beside<T: DeserializeOwned>(
        &mut self,
        request: &Request,
        mut other: impl FnMut(&Message),
    ) -> Result<T, ClientError> {
        let id = uuid::Uuid::new_v4().to_string();
        let answers = topics::gateway_rsp(&self.prefix, &id);
        // Ordered before the request on this connection, so the broker has the filter in place before
        // the gateway can answer, and says first whether there is a gateway.
        self.subscribe(topics::gateway_rsp_filter(&self.prefix))?;
        self.subscribe(topics::gateway_status(&self.prefix))?;
        let (op, params) = request.parts();
        let message = RpcRequest {
            id: id.clone(),
            op,
            params,
        };
        let sent = Instant::now();
        self.client
            .publish(
                topics::gateway_cmd(&self.prefix),
                QoS::AtLeastOnce,
                false,
                serde_json::to_vec(&message).unwrap_or_default(),
            )
            .map_err(|e| ClientError::Lost(e.to_string()))?;
        let answer_by = sent + request.timeout(self.timeout);
        loop {
            let offline = match &self.status {
                Some(status) if status.schema != SCHEMA => return Err(ClientError::Schema(status.schema)),
                Some(status) => status.state == GatewayState::Offline,
                None => false,
            };
            let deadline = if offline {
                answer_by.min(sent + OFFLINE_GRACE)
            } else {
                answer_by
            };
            let Some(message) = self.next(deadline)? else {
                return Err(if offline || self.status.is_none() {
                    ClientError::Offline
                } else {
                    ClientError::NoAnswer
                });
            };
            // The shared filter also carries other clients' (and stale) answers: correlate on topic
            // AND id.
            if message.topic != answers {
                other(&message);
            } else if let Ok(answer) = serde_json::from_slice::<Response>(&message.payload)
                && answer.id == id
            {
                return Ok(answer.into_result()?);
            }
        }
    }

    /// The gateway's status as soon as `accept` takes it; `None` when that did not come `within`. (The
    /// first one is there at once, if there has ever been a gateway on this broker.)
    pub fn gateway(
        &mut self,
        within: Duration,
        accept: impl Fn(&Status) -> bool,
    ) -> Result<Option<Status>, ClientError> {
        self.subscribe(topics::gateway_status(&self.prefix))?;
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.status.as_ref().filter(|s| accept(s)) {
                return Ok(Some(status.clone()));
            }
            // What else comes is not waited for here, and not kept.
            if self.next(deadline)?.is_none() {
                return Ok(None);
            }
        }
    }

    /// What the broker retains on `topic` (`None`: nothing).
    pub fn retained(&mut self, topic: &str, window: Duration) -> Result<Option<Vec<u8>>, ClientError> {
        self.subscribe(topic)?;
        let deadline = Instant::now() + window;
        while let Some(message) = self.next(deadline)? {
            if message.topic == topic {
                return Ok(Some(message.payload).filter(|p| !p.is_empty()));
            }
        }
        Ok(None)
    }

    /// Subscribe to `filters` and hand every message the broker retains there to `take`; the
    /// answer is the gateway's registry, each node with its table known (`Node::known_table`) if the
    /// bridge has it: the tables are gathered too ([`take_table`]). The session stays subscribed: what
    /// comes after this returned is new.
    ///
    /// The retained messages come right after the subscription and nothing says which is the last
    /// one: the registry's answer, asked for after it, marks the end, plus a moment of silence for
    /// a broker that hands the two out side by side.
    pub fn gather(
        &mut self,
        filters: &[String],
        mut take: impl FnMut(&Message),
    ) -> Result<Vec<Node>, ClientError> {
        const SILENCE: Duration = Duration::from_millis(150);
        let prefix = self.prefix.clone();
        let mut take = |m: &Message| {
            if !take_table(&prefix, m) {
                take(m);
            }
        };
        for filter in filters.iter().cloned().chain([topics::table_filter(&prefix)]) {
            self.subscribe(filter)?;
        }
        let nodes = self.request_beside(&Request::NodeList, &mut take)?;
        // A busy network is never silent.
        let end = Instant::now() + 5 * SILENCE;
        while let Some(message) = self.next(end.min(Instant::now() + SILENCE))? {
            take(&message);
        }
        Ok(nodes)
    }

    /// A node (its address or its name) with what the broker retains of it: the last value
    /// of every property it reported, by name. Every report that comes after this returned is a
    /// new one ([`gather`](Self::gather)).
    pub fn read_node(&mut self, arg: &str) -> Result<(Node, BTreeMap<String, State>), ClientError> {
        let (addr, Node { addr: hex, .. }) = self.find_node(arg)?;
        let filters = [
            topics::node_state(&self.prefix, addr, "#"),
            topics::node_setting(&self.prefix, addr, "#"),
        ];
        let prefix = self.prefix.clone();
        let mut values = BTreeMap::new();
        let nodes = self.gather(&filters, |m| {
            if let Published::State(of, prop) | Published::Setting(of, prop) =
                topics::classify_published(&prefix, &m.topic)
                && of == addr
                && let Ok(value) = serde_json::from_slice::<State>(&m.payload)
            {
                values.insert(prop, value);
            }
        })?;
        let node = nodes.into_iter().find(|n| n.addr == hex);
        Ok((node.ok_or_else(|| unknown_node(&hex, &[]))?, values))
    }

    /// The registered node that `arg` names, by its address or its name, and its address.
    pub fn find_node(&mut self, arg: &str) -> Result<(u32, Node), ClientError> {
        let nodes: Vec<Node> = self.request(&Request::NodeList)?;
        let wanted = topics::parse_node_hex(arg);
        let found = nodes.iter().find_map(|n| {
            let addr = topics::parse_node_hex(&n.addr)?;
            let is = wanted.map_or(n.name == arg, |wanted| wanted == addr);
            is.then(|| (addr, n.clone()))
        });
        found.ok_or_else(|| unknown_node(arg, &nodes).into())
    }
}

/// Nobody is called `arg`; `nodes` are the ones there are.
fn unknown_node(arg: &str, nodes: &[Node]) -> api::Error {
    let called: Vec<&str> = nodes
        .iter()
        .map(|n| if n.name.is_empty() { &n.addr } else { &n.name })
        .map(String::as_str)
        .collect();
    let known = match called[..] {
        [] => String::new(),
        _ => format!(" (it has: {})", called.join(", ")),
    };
    api::Error::new(
        ErrorCode::UnknownNode,
        format!("no node \"{arg}\" on this gateway{known}"),
    )
}

impl Registrar for Session {
    fn ask(&mut self, request: Request) -> Result<serde_json::Value, api::Error> {
        self.request(&request).map_err(|e| match e {
            ClientError::Refused(e) => e,
            // The request went out: nobody can tell whether it was carried out.
            ClientError::NoAnswer => ErrorCode::NoAnswer.into(),
            ClientError::Lost(_) => api::Error::new(ErrorCode::NoAnswer, e.to_string()),
            ClientError::Offline => api::Error::new(ErrorCode::GatewayOffline, e.to_string()),
            _ => api::Error::new(ErrorCode::Failed, e.to_string()),
        })
    }
}

/// What ended a poll of the connection.
enum Broken {
    Error(Box<ConnectionError>),
    /// Every handle of it is gone.
    Ended,
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Error(e) => e.fmt(f),
            Self::Ended => f.write_str("the connection ended"),
        }
    }
}

/// Learn the property table if `m` is one; whether it was. One that cannot be read leaves its nodes
/// without, which their reader says.
pub fn take_table(prefix: &str, m: &Message) -> bool {
    let Published::Table(fingerprint) = topics::classify_published(prefix, &m.topic) else {
        return false;
    };
    if m.payload.is_empty() {
        return true; // cleared: no node names it any more
    }
    let learned = serde_json::from_slice::<Table>(&m.payload)
        .map_err(|e| e.to_string())
        .and_then(|t| t.learn(fingerprint));
    if let Err(why) = learned {
        tracing::warn!(
            "cannot read the property table {}: {why}",
            sanitize_line(&m.topic)
        );
    }
    true
}
