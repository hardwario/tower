//! The radio↔MQTT bridge, started: one engine (a pure state machine, `engine`), plain threads
//! around it:
//!
//! ```text
//!  serial thread ──┐                       ┌── engine outputs ──▶ serial writer queue
//!  mqtt conn loop ─┼─▶ Input mpsc ─▶ engine┼── publishes ───────▶ rumqttc Client
//!  1 Hz ticker ────┘      (engine thread)  └── events ──────────▶ frontend (service/TUI/app)
//!  [embedded broker thread (broker)]
//! ```
//!
//! Startup ([`Bridge::start`]) is synchronous and fail-fast, *before* any thread: first the
//! configuration (the broker's address, the access policy (see `broker`) and every TLS file (see
//! `tls`)), so a typo fails without touching the port; then the port is opened and the device
//! asked who it is (`probe`), and anything but a gateway is a
//! [`Refusal`]. The embedded broker is likewise confirmed listening before anything is
//! announced. What the bridge has to say on the way (warnings, the attach, the broker's
//! listeners) is a `tracing` event; the front end owns everything after `start` returns.
//!
//! [`Bridge::stop`], or a dropped `Bridge`, ends every thread of it: the last thing it publishes is that
//! the gateway is offline. An embedded broker stops after that. Where another bridge follows on the same
//! broker, [`Bridge::stop_and_clear`] leaves nothing else of this one there.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Weak, mpsc};
use std::thread::{JoinHandle, Thread};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tower_host::link::Link;
use tower_host::mgmt::DeviceInfoOwned;
use tower_host::port::{Board, OpenError, PickError, pick};
use tower_protocol::FrameDecoder;
use tower_protocol::mgmt::DeviceRole;

use crate::broker::{self, BrokerError, Embedded, EmbeddedBroker, front};
use crate::config::{ConfigError, Server};
use crate::engine::{Engine, Event, Input, Leave, MqttDir, MqttMsg, Now, Output};
use crate::login::Credentials;
use crate::probe::{Refusal, Wanted, probe};
use crate::publisher::Publisher;
use crate::{link, payload, serial, tables, tls, topics};

/// How a bridge is started: the dongle, the topic prefix, the login, the broker. Plain data;
/// the CLI builds it from its flags.
#[derive(Debug, Clone)]
pub struct BridgeConfig {
    /// The dongle's serial port; `None` picks the one Radio Dongle among the USB serial ports.
    pub port: Option<String>,
    /// The MQTT topic prefix, as given (checked and normalized by [`Bridge::start`]).
    pub prefix: String,
    /// The login: the external broker's, or the one account the embedded broker takes.
    pub login: Option<Credentials>,
    pub broker: BrokerChoice,
    /// Reboot the dongle on attach (NRST pulse); clears its RAM downlink queue.
    pub reset: bool,
    /// The bridge's MQTT client id; `None` = `tower-gateway-<addr>`.
    pub client_id: Option<String>,
    /// The folder of the property tables that nodes described themselves with (`tables::Folder`):
    /// read at the start, and a new one is kept there. `None`: a node is asked again in every run.
    pub tables: Option<PathBuf>,
    /// Tell Home Assistant about the nodes, on a topic of its own outside the prefix
    /// (docs/cli/mqtt-api.md).
    pub home_assistant: bool,
}

/// The broker the bridge publishes to.
#[derive(Debug, Clone)]
pub enum BrokerChoice {
    /// Host one here.
    Embedded(Embedded),
    /// Connect to an existing one.
    External(Server),
}

/// Why a bridge did not start.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    /// The configuration is wrong; nothing was touched.
    #[error(transparent)]
    Config(#[from] ConfigError),
    /// No port was named, and there is not exactly one to take.
    #[error(transparent)]
    Pick(#[from] PickError),
    #[error(transparent)]
    Port(#[from] OpenError),
    /// The device on the port is not a gateway this build can drive.
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error(transparent)]
    Broker(#[from] BrokerError),
    #[error("starting a thread: {0}")]
    Thread(#[from] std::io::Error),
}

/// A running bridge. The front end reads `events` and drives it through `frontend`; dropping it stops
/// it.
pub struct Bridge {
    /// Everything the bridge reports: node and radio state, logs, the MQTT traffic (secrets
    /// redacted), RPC answers.
    pub events: mpsc::Receiver<Event>,
    /// The front end's input to the engine (commands, RPCs).
    pub frontend: mpsc::Sender<Input>,
    /// The normalized topic prefix.
    pub prefix: String,
    /// The dongle's serial port.
    pub port: String,
    /// The gateway's radio address.
    pub addr: u32,
    /// The dongle's own console, which the bridge shares.
    pub consoles: Consoles,
    /// The bridge itself: what runs until it is dropped.
    pub running: Running,
}

/// The way to the console of the dongle the gateway runs on. It keeps nothing running, and may outlive
/// its bridge.
#[derive(Clone, Debug)]
pub struct Consoles(Weak<mpsc::Sender<serial::Outbound>>);

impl Consoles {
    /// Listen in on the dongle, beside whoever else does; `None` once the bridge ended.
    pub fn open(&self) -> Option<serial::Tapped> {
        let (tap, tapped) = serial::tap();
        self.0.upgrade()?.send(serial::Outbound::Tap(tap)).ok()?;
        Some(tapped)
    }
}

/// The threads of a bridge, and the broker they publish to. Dropping it ends them, the broker last (it is
/// apart from [`Bridge`] so that a front end can take the channels out of that).
pub struct Running {
    stop: mpsc::Sender<Input>,
    /// What stays on the broker at the end.
    leave: Leave,
    engine: Option<JoinHandle<()>>,
    serial: Option<JoinHandle<()>>,
    ticker: Option<JoinHandle<()>>,
    mqtt: Thread,
    /// Hangs up when the MQTT thread ends.
    mqtt_ended: mpsc::Receiver<()>,
    /// Told before the engine ends: the connection to the broker ends with its last messages, and is not
    /// made again.
    link: Arc<link::Shared>,
    broker: Option<EmbeddedBroker>,
}

/// How long the last messages may take to the connection, and from there to the broker. They take
/// milliseconds, unless the broker is slow or not there.
const LAST_WORDS: Duration = Duration::from_secs(2);

/// How long a connect under way may take to end when the bridge does. One to a broker on this computer
/// takes milliseconds, and ends in order before the next bridge connects; one to a broker that is not there
/// has nothing to bring out, and nobody waits for it (Windows alone takes two seconds to refuse one).
const CONNECTING: Duration = Duration::from_millis(500);

impl Drop for Running {
    fn drop(&mut self) {
        // The engine says that the gateway is offline, closes the connection to the broker behind that,
        // and hangs up on the others.
        self.link.stopping.store(true, Ordering::SeqCst);
        let _ = self.stop.send(Input::Stop(self.leave));
        for thread in [self.engine.take(), self.serial.take(), self.ticker.take()] {
            let _ = thread.map(JoinHandle::join);
        }
        // Not joined: it may be in the middle of a connect to a broker that is not there. It holds
        // nothing, and ends by itself.
        self.mqtt.unpark();
        let up = self.link.up.load(Ordering::SeqCst);
        let _ = self
            .mqtt_ended
            .recv_timeout(if up { LAST_WORDS } else { CONNECTING });
    }
}

/// Hand the broker what the engine said at its end, and close the connection behind it. `connected` is
/// what the engine knew of that; the edges it did not get to are still in `inputs`.
fn last_words(
    publisher: &mut Publisher<rumqttc::Client>,
    inputs: &mpsc::Receiver<Input>,
    mut connected: bool,
) {
    let end = Instant::now() + LAST_WORDS;
    while !publisher.finish() {
        for input in inputs.try_iter() {
            match input {
                Input::MqttUp => connected = true,
                Input::MqttDown { .. } => connected = false,
                _ => {}
            }
        }
        // Nobody takes them from a link that is down.
        if !connected || Instant::now() >= end {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// The dongle side of a running gateway: in a real one the serial thread over the port
/// ([`Bridge::start`]); in a simulated one a fake dongle ([`Bridge::start_on`]). It feeds the
/// engine `Input::SerialUp` / `SerialDown` / `SerialFrame` through `input` and carries out the
/// engine's frames and resets from `frames`, until `frames` hangs up (the engine is gone).
pub trait Device: Send + 'static {
    fn run(self: Box<Self>, input: mpsc::Sender<Input>, frames: mpsc::Receiver<serial::Outbound>);
}

/// The real dongle: its open, verified port, run by [`serial::run`].
struct SerialDevice(Link);

impl Device for SerialDevice {
    fn run(self: Box<Self>, input: mpsc::Sender<Input>, frames: mpsc::Receiver<serial::Outbound>) {
        serial::run(self.0, input, frames)
    }
}

/// Open `port` and make sure that a gateway is there.
fn attach(port: &str, reset: bool) -> Result<(Link, DeviceInfoOwned), StartError> {
    let mut link = Link::open(port, reset, serial::READ_TIMEOUT)?;
    if reset {
        // Let the freshly-reset dongle boot before probing (Hello + settle happen
        // inside the wait: the probe just retries over the boot window).
        std::thread::sleep(Duration::from_millis(300));
    }
    let info = probe(&mut link, &mut FrameDecoder::new(), Wanted::Gateway)?;
    Ok((link, info))
}

/// The configuration checked before any hardware: the normalized prefix, and the
/// broker (an external target resolved, or the embedded broker's listen address and identity).
struct Checked {
    prefix: String,
    broker: Broker,
}

enum Broker {
    External(tls::Target),
    Embedded(broker::Checked),
}

fn check(config: &BridgeConfig) -> Result<Checked, ConfigError> {
    topics::check_prefix(&config.prefix).map_err(ConfigError::Prefix)?;
    let login = config.login.as_ref();
    let broker = match &config.broker {
        BrokerChoice::External(server) => {
            let target = tls::resolve(server)?;
            if let Some(w) = tls::cleartext_login_warning(&target, login.is_some()) {
                tracing::warn!("warning: {w}");
            }
            Broker::External(target)
        }
        BrokerChoice::Embedded(embedded) => Broker::Embedded(embedded.check(login)?),
    };
    Ok(Checked {
        prefix: topics::normalize_prefix(&config.prefix),
        broker,
    })
}

/// The wall clock, for the engine, which has none.
fn now() -> Now {
    Now {
        unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        utc_offset_min: i16::try_from(chrono::Local::now().offset().local_minus_utc() / 60).unwrap_or(0),
    }
}

impl Bridge {
    /// Check the configuration, attach to the dongle, verify it is a gateway, start the broker
    /// (embedded) or its client, and the threads. Returns once the bridge runs.
    pub fn start(config: &BridgeConfig) -> Result<Self, StartError> {
        // Configuration errors first: they need no hardware and must not wait behind it.
        let checked = check(config)?;
        let port = match &config.port {
            Some(port) => port.clone(),
            None => pick(Some(Board::RadioDongle))?,
        };
        let (link, info) = attach(&port, config.reset)?;
        if let DeviceRole::Gateway { capacity, nodes } = info.role {
            tracing::info!(
                "gateway {} on {port} ({nodes} of {capacity} node slots)",
                topics::node_hex(info.addr)
            );
        }
        Self::launch(config, checked, port, Box::new(SerialDevice(link)), info)
    }

    /// A bridge on another [`Device`] than a serial port: a simulated dongle. The configuration
    /// is checked as [`start`](Self::start) checks it; no port is picked or probed. `port` names
    /// the device where a port name would show (`gateway/status`, the logs); `info` is what its
    /// `Describe` would answer (a gateway role).
    pub fn start_on(
        config: &BridgeConfig,
        port: String,
        device: Box<dyn Device>,
        info: DeviceInfoOwned,
    ) -> Result<Self, StartError> {
        Self::launch(config, check(config)?, port, device, info)
    }

    /// The broker (embedded or its client), the threads and the engine, over an attached device.
    fn launch(
        config: &BridgeConfig,
        checked: Checked,
        port: String,
        device: Box<dyn Device>,
        info: DeviceInfoOwned,
    ) -> Result<Self, StartError> {
        let Checked { prefix, broker } = checked;
        let (target, hosted) = match broker {
            Broker::External(target) => (target, None),
            Broker::Embedded(checked) => {
                let broker = broker::start(checked, front::Limits::DEFAULT)?;
                (broker.target(), Some(broker))
            }
        };
        let addr = info.addr;
        let client_id = config
            .client_id
            .clone()
            .unwrap_or_else(|| format!("tower-gateway-{}", topics::node_hex(addr)));
        let (client, connection) = link::client(&target, config.login.as_ref(), client_id, &prefix);

        // ---- threads ----
        // Every one ends when the engine's thread does, whichever way that ends: so a start that fails
        // between two of them leaves none behind.
        let (input_tx, input_rx) = mpsc::channel::<Input>();
        // The engine's thread holds the one strong end, so the serial thread ends with it.
        let (frame_tx, frame_rx) = mpsc::channel::<serial::Outbound>();
        let frame_tx = Arc::new(frame_tx);
        let consoles = Consoles(Arc::downgrade(&frame_tx));
        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let thread = |name: &str| std::thread::Builder::new().name(name.into());

        let input = input_tx.clone();
        let serial = thread("serial").spawn(move || device.run(input, frame_rx))?;

        let input = input_tx.clone();
        let (ticking, stopped) = mpsc::channel::<()>();
        let ticker = thread("ticker").spawn(move || {
            while input.send(Input::Tick).is_ok()
                && stopped.recv_timeout(Duration::from_secs(1)) == Err(mpsc::RecvTimeoutError::Timeout)
            {
            }
        })?;

        let input = input_tx.clone();
        let shared = Arc::new(link::Shared::default());
        let (ending, mqtt_ended) = mpsc::channel::<()>();
        let mqtt = {
            let (prefix, shared) = (prefix.clone(), shared.clone());
            thread("mqtt").spawn(move || {
                link::run(connection, input, &target.host, &prefix, &shared);
                drop(ending);
            })?
        };

        // ---- engine thread: state machine + output execution ----
        // Before the engine reads the registry: the nodes whose tables are kept need no asking.
        let folder = config.tables.as_ref().map(tables::Folder::new);
        for wrong in folder.iter().flat_map(tables::Folder::load) {
            tracing::warn!("a kept property table is left out: {wrong}");
        }
        let mut engine = Engine::new(prefix.clone(), port.clone(), info, now());
        // Random per-process dedup epoch + starting cmd_id: a fresh host must not be
        // mistaken for (or credited with) a previous one's commands. See the note.
        engine.randomize_ids();
        if config.home_assistant {
            engine.announce_to_home_assistant();
        }
        let mut publisher = Publisher::new(client, prefix.clone());
        let engine = thread("engine").spawn(move || {
            let _ticking = ticking;
            let folder = folder.as_ref();
            let mut connected = false;
            execute(engine.start(), &mut publisher, &frame_tx, &event_tx, folder);
            while let Ok(input) = input_rx.recv() {
                let last = matches!(input, Input::Stop(_));
                match &input {
                    // Mirror inbound broker traffic too (client shell/req + RPCs).
                    Input::MqttIn {
                        topic,
                        payload,
                        retain,
                    } => {
                        let _ = event_tx.send(mirror(MqttDir::In, topic, payload, *retain));
                    }
                    Input::MqttUp => connected = true,
                    Input::MqttDown { .. } => connected = false,
                    _ => {}
                }
                publisher.set_link(connected);
                engine.set_time(now());
                execute(engine.handle(input), &mut publisher, &frame_tx, &event_tx, folder);
                if last {
                    break;
                }
            }
            last_words(&mut publisher, &input_rx, connected);
        })?;

        Ok(Self {
            events: event_rx,
            frontend: input_tx.clone(),
            prefix,
            port,
            addr,
            consoles,
            running: Running {
                stop: input_tx,
                leave: Leave::Everything,
                engine: Some(engine),
                serial: Some(serial),
                ticker: Some(ticker),
                mqtt: mqtt.thread().clone(),
                mqtt_ended,
                link: shared,
                broker: hosted,
            },
        })
    }

    /// Where a local client reaches the embedded broker: plain MQTT on loopback, the address the
    /// bridge's own client uses (see `broker::start`); `None` on an external broker.
    pub fn broker_addr(&self) -> Option<SocketAddr> {
        self.running.broker.as_ref().map(|b| b.local)
    }

    /// Whether the engine thread still runs (it ends by itself only when it crashes).
    pub fn is_alive(&self) -> bool {
        self.running.engine.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// Stop it: once this returns, the dongle's serial port and the embedded broker's are free.
    pub fn stop(self) {}

    /// Stop it and take back what it keeps on the broker (its nodes above all): for a broker that goes on
    /// with another gateway, or with this one under another prefix. Only the status `offline` stays.
    pub fn stop_and_clear(mut self) {
        self.running.leave = Leave::Nothing;
    }

    /// The same where a bridge on the same dongle follows: Home Assistant keeps the nodes.
    pub fn stop_for_the_next(mut self) {
        self.running.leave = Leave::Devices;
    }
}

/// Execute one engine output batch: frames to the serial writer queue, publishes through
/// the non-blocking publisher (mirrored to the frontend first), events to the frontend.
/// Never blocks: the publisher sheds/coalesces instead of parking the engine thread on a
/// full rumqttc queue (which used to freeze serial handling and the TUI while the broker
/// was down).
fn execute(
    outputs: Vec<Output>,
    publisher: &mut Publisher<rumqttc::Client>,
    frames: &mpsc::Sender<serial::Outbound>,
    events: &mpsc::Sender<Event>,
    folder: Option<&tables::Folder>,
) {
    publisher.flush();
    for o in outputs {
        match o {
            Output::SerialSend(frame) => {
                let _ = frames.send(serial::Outbound::Frame(frame));
            }
            Output::SerialReset => {
                let _ = frames.send(serial::Outbound::Reset);
            }
            Output::Publish {
                topic,
                payload,
                retain,
            } => {
                // Mirror every publish to the frontend (the TUI's MQTT feed); the engine
                // stays pure; the runner is the one place that sees the whole broker-bound
                // stream.
                let _ = events.send(mirror(MqttDir::Out, &topic, &payload, retain));
                publisher.publish(topic, payload, retain);
            }
            Output::Subscribe(filter) => publisher.subscribe(filter),
            Output::KeepTable(table) => {
                if let Some(Err(e)) = folder.map(|f| f.save(table)) {
                    let _ = events.send(Event::Log(format!(
                        "cannot keep the properties of `{}` for the next start: {e}",
                        table.name
                    )));
                }
            }
            Output::Event(ev) => {
                let _ = events.send(ev);
            }
        }
    }
    for note in publisher.take_notes() {
        let _ = events.send(Event::Log(note));
    }
}

/// One MQTT message as the frontend's traffic feed sees it, with every secret value
/// (`payload::redact_secrets`) blanked. The TUI must never paint a node key just because
/// it crossed the broker (a `node_add`'s params, a client's `node_key_reveal` answer); its only
/// key display is the confirm-then-auto-hide reveal modal.
fn mirror(dir: MqttDir, topic: &str, payload: &[u8], retain: bool) -> Event {
    Event::Mqtt(MqttMsg {
        dir,
        topic: topic.to_string(),
        payload: payload::redact_secrets(payload).into_owned(),
        retain,
    })
}

#[cfg(test)]
mod tests {
    use tower_protocol::mgmt::{Band, DeviceInfo, MgmtOp, MgmtResult, NodeEntry};
    use tower_protocol::props::Class;
    use tower_protocol::{Msg, decode_msg};

    use super::*;
    use crate::api::answer::Network;
    use crate::api::{ErrorCode, Request};
    use crate::client::{ClientConfig, ClientError, Session};
    use crate::engine::SerialMsg;
    use crate::payload::{GatewayState, Node};

    const GATEWAY: DeviceRole = DeviceRole::Gateway {
        capacity: 16,
        nodes: 1,
    };

    /// A dongle with one node, `hall`, that answers the questions and takes no commands. It tells the
    /// name of every request it got.
    struct FakeDongle(mpsc::Sender<String>);

    impl Device for FakeDongle {
        fn run(self: Box<Self>, input: mpsc::Sender<Input>, frames: mpsc::Receiver<serial::Outbound>) {
            let mut decoder = FrameDecoder::new();
            while let Ok(outbound) = frames.recv() {
                let serial::Outbound::Frame(frame) = outbound else {
                    continue;
                };
                let inner = frame.iter().find_map(|&b| decoder.push(b).map(<[u8]>::to_vec));
                let Some(Ok((_, Msg::MgmtRequest(request)))) = inner.as_deref().map(decode_msg) else {
                    continue;
                };
                let _ = self.0.send(format!("{:?}", request.op));
                let node = NodeEntry {
                    addr: 0xAB12,
                    name: "hall",
                    class: Class::Listening,
                    table: 0,
                    seen_s_ago: None,
                    rssi: None,
                    uplinks: 0,
                    queued: 0,
                    renewing: false,
                };
                let info = DeviceInfo {
                    role: GATEWAY,
                    addr: 0xCAFE,
                    band: Band::Eu868,
                    channel: 1,
                    firmware_name: "radio_gateway",
                    firmware_version: "v1.2.0",
                };
                let (data, end) = match request.op {
                    MgmtOp::Describe => (postcard::to_stdvec(&info).unwrap(), MgmtResult::Ok),
                    MgmtOp::NodeList => (postcard::to_stdvec(&node).unwrap(), MgmtResult::Ok),
                    MgmtOp::QueueList { .. } => (Vec::new(), MgmtResult::Ok),
                    MgmtOp::PairingOpen { .. } => continue, // answered when the window ends
                    _ => (Vec::new(), MgmtResult::NotFound),
                };
                let _ = input.send(Input::SerialFrame(SerialMsg::Mgmt {
                    req_id: request.req_id,
                    chunk: 0,
                    end: Some(end),
                    data,
                }));
            }
        }
    }

    fn bridge(broker: BrokerChoice) -> Bridge {
        bridge_on(FakeDongle(mpsc::channel().0), broker)
    }

    fn bridge_on(dongle: FakeDongle, broker: BrokerChoice) -> Bridge {
        let config = BridgeConfig {
            port: None,
            prefix: "tower/".into(),
            login: None,
            broker,
            reset: false,
            client_id: None,
            tables: None,
            home_assistant: false,
        };
        let info = DeviceInfoOwned {
            role: GATEWAY,
            addr: 0xCAFE,
            band: Band::Eu868,
            channel: 1,
            firmware_name: "radio_gateway".into(),
            firmware_version: "v1.2.0".into(),
        };
        Bridge::start_on(&config, "a fake dongle".into(), Box::new(dongle), info).expect("a bridge")
    }

    fn session(addr: SocketAddr) -> Session {
        Session::connect(&ClientConfig {
            server: Server {
                address: addr.to_string(),
                ..Server::default()
            },
            login: None,
            prefix: "tower/".into(),
            timeout: Duration::from_secs(10),
        })
        .expect("a session")
    }

    /// The same once the gateway is there: a request before that has nobody to hear it.
    fn online(addr: SocketAddr) -> Session {
        let mut client = session(addr);
        let status = client.gateway(Duration::from_secs(10), |s| s.state == GatewayState::Online);
        assert!(status.unwrap().is_some());
        client
    }

    /// From one end to the other: a client asks through the embedded broker, the bridge is stopped, and
    /// another one takes its place on the same port.
    #[test]
    fn a_bridge_answers_stops_and_starts_again() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = free.local_addr().unwrap();
        drop(free);
        let embedded = || {
            BrokerChoice::Embedded(Embedded {
                listen: Some(addr),
                ..Embedded::default()
            })
        };
        let first = bridge(embedded());
        assert!(first.is_alive());
        // The port for clients of this process, behind the public one: the same broker.
        let local = first.broker_addr().expect("an embedded broker");
        assert!(local.ip().is_loopback() && local != addr);
        online(local).request::<Network>(&Request::Describe).unwrap();

        let mut client = online(addr);
        let network: Network = client.request(&Request::Describe).unwrap();
        assert_eq!(
            (network.addr.as_str(), network.band.as_str(), network.channel),
            ("0x0000cafe", "eu868", 1)
        );
        let nodes: Vec<Node> = client.request(&Request::NodeList).unwrap();
        assert_eq!(nodes[0].name, "hall");
        assert_eq!(client.find_node("hall").unwrap().0, 0xAB12);
        assert_eq!(client.find_node("0x0000ab12").unwrap().1.name, "hall");
        match client.find_node("attic") {
            Err(ClientError::Refused(e)) => {
                assert_eq!(e.code, ErrorCode::UnknownNode);
                assert!(e.message.contains("hall"), "{e}");
            }
            other => panic!("{other:?}"),
        }
        let remove = Request::NodeRemove {
            addr: "0x0000ffff".into(),
        };
        match client.request::<()>(&remove) {
            Err(ClientError::Refused(e)) => assert_eq!(e.code, ErrorCode::UnknownNode),
            other => panic!("{other:?}"),
        }

        first.stop();
        drop(std::net::TcpListener::bind(addr).expect("its port is free"));

        let second = bridge(embedded());
        online(addr).request::<Network>(&Request::Describe).unwrap();
        second.stop();
    }

    /// A stopped bridge says so itself on a broker that runs on; its last will is for the others.
    #[test]
    fn a_stopped_bridge_says_that_the_gateway_is_offline() {
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = free.local_addr().unwrap();
        drop(free);
        let embedded = Embedded {
            listen: Some(addr),
            ..Embedded::default()
        };
        let _broker = broker::start(embedded.check(None).unwrap(), front::Limits::DEFAULT).unwrap();
        let bridge = bridge(BrokerChoice::External(Server {
            address: addr.to_string(),
            ..Server::default()
        }));
        assert_eq!(bridge.broker_addr(), None);
        let mut client = online(addr);

        bridge.stop();
        let offline = client.gateway(Duration::from_secs(10), |s| s.state == GatewayState::Offline);
        assert!(offline.unwrap().is_some());
        assert!(matches!(
            session(addr).request::<Network>(&Request::Describe),
            Err(ClientError::Offline)
        ));
    }

    /// The last word of a bridge that stops reaches the dongle: nobody is left to see who joins.
    #[test]
    fn a_stopped_bridge_closes_its_pairing_window_on_the_dongle() {
        let (tell, requests) = mpsc::channel();
        let bridge = bridge_on(
            FakeDongle(tell),
            BrokerChoice::Embedded(Embedded {
                listen: Some("127.0.0.1:0".parse().unwrap()),
                ..Embedded::default()
            }),
        );
        let heard = |what: &str| {
            let end = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let left = end.saturating_duration_since(std::time::Instant::now());
                let request = requests.recv_timeout(left).expect(what);
                if request.contains(what) {
                    return;
                }
            }
        };
        heard("PairingCancel"); // of a bridge that ran before
        let open = br#"{"id":"u1","op":"pairing_open","params":{"window":60}}"#;
        let open = Input::MqttIn {
            topic: "tower/gateway/cmd".into(),
            payload: open.to_vec(),
            retain: false,
        };
        bridge.frontend.send(open).unwrap();
        heard("PairingOpen");
        bridge.stop();
        heard("PairingCancel");
    }

    /// A broker that is not there, or that takes the connection and then says nothing, holds nobody up.
    #[test]
    fn a_bridge_without_its_broker_stops_too() {
        let mute = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addresses = [&mute, &free].map(|l| l.local_addr().unwrap().to_string());
        drop(free);
        for address in addresses {
            let bridge = bridge(BrokerChoice::External(Server {
                address,
                ..Server::default()
            }));
            // The connection is under way, not about to begin.
            std::thread::sleep(Duration::from_millis(100));
            let stopping = std::time::Instant::now();
            bridge.stop();
            assert!(stopping.elapsed() < LAST_WORDS, "{:?}", stopping.elapsed());
        }
    }

    #[test]
    fn mqtt_mirror_never_carries_a_node_key() {
        // Both directions: a client's node_add params (in) and a node_key_reveal answer (out).
        let inbound = br#"{"id":"u1","op":"node_add","params":{"addr":"0x0000ab12","key":"00112233445566778899aabbccddeeff"}}"#;
        let outbound =
            br#"{"id":"u2","ok":true,"result":{"addr":"0x0000ab12","key":"a0a1a2a3a4a5a6a7a8a9aaabacadaeaf"}}"#;
        for (dir, payload) in [(MqttDir::In, &inbound[..]), (MqttDir::Out, &outbound[..])] {
            let Event::Mqtt(m) = mirror(dir, "tower/gateway/cmd", payload, true) else {
                panic!("an MQTT mirror event");
            };
            let text = String::from_utf8(m.payload).unwrap();
            assert!(
                !text.contains("0011223344") && !text.contains("a0a1a2a3"),
                "{text}"
            );
            assert!(text.contains(r#""key":"<redacted>""#), "{text}");
            assert!(m.retain, "the inbound retain flag is mirrored, not hard-coded");
        }
    }
}
