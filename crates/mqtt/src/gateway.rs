//! The radio↔MQTT bridge, started: one engine (a pure state machine, `engine`), plain threads
//! around it:
//!
//! ```text
//!  serial thread ──┐                       ┌── engine outputs ──▶ serial writer queue
//!  mqtt conn loop ─┼─▶ Input mpsc ─▶ engine┼── publishes ───────▶ rumqttc Client
//!  1 Hz ticker ────┘      (engine thread)  └── events ──────────▶ frontend (service/TUI/app)
//!  [embedded rumqttd broker thread; with TLS, its front end's thread (tls_front)]
//! ```
//!
//! Startup ([`Gateway::start`]) is synchronous and fail-fast, *before* any thread: first the
//! configuration (the broker address, the access policy (see `mqtt`) and every TLS file (see
//! `tls`)), so a typo fails without touching the port; then the port is opened and the device
//! `Describe`d (the role probe; see `tower_host::mgmt`), and anything but a gateway is a
//! [`Refusal`]. The embedded broker is likewise confirmed listening before anything is
//! announced. What the bridge has to say on the way (warnings, the attach, the broker's
//! listeners) is a `tracing` event; the front end owns everything after `start` returns.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use anyhow::Context;
use tower_host::mgmt::{DescribeOutcome, DeviceInfoOwned, describe};
use tower_host::port::{Board, enumerate, open_console_responsive, pick_port_for};
use tower_host::session::Mismatch;
use tower_host::term::sanitize_line;
use tower_protocol::FrameDecoder;
use tower_protocol::mgmt::DeviceRole;

use crate::engine::{Engine, Event, Input, MqttDir, MqttMsg, Output};
use crate::{mqtt, pair, payload, serial, tables, tls, topics};

/// How a gateway is started: the dongle, the topic prefix, the login, the broker. Plain data;
/// the CLI builds it from its flags.
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    /// The dongle's serial port; `None` picks the one Radio Dongle among the USB serial ports.
    pub port: Option<String>,
    /// The MQTT topic prefix, as given (checked and normalized by [`Gateway::start`]).
    pub prefix: String,
    /// The broker login (the external broker's, or the one account the embedded broker takes).
    pub user: Option<String>,
    pub password: Option<String>,
    pub link: Link,
    /// Reboot the dongle on attach (NRST pulse); clears its RAM downlink queue.
    pub reset: bool,
    /// The bridge's MQTT client id; `None` = `tower-gateway-<addr>`.
    pub client_id: Option<String>,
    /// The folder of the property tables that nodes described themselves with (`tables::Folder`):
    /// read at the start, and a new one is kept there. `None`: a node is asked again in every run.
    pub tables: Option<PathBuf>,
}

/// The broker the gateway publishes to.
#[derive(Debug, Clone)]
pub enum Link {
    /// Host the embedded broker (needs the `embedded-broker` feature).
    Embedded {
        /// Where it listens; `None` = 127.0.0.1:1883, or :8883 with an `identity`.
        listen: Option<SocketAddr>,
        /// Serve TLS with this server identity (a PKCS#12 file).
        identity: Option<PathBuf>,
        /// The identity's password; `None` reads `TOWER_BROKER_TLS_PASSWORD`.
        identity_password: Option<String>,
        /// Let a non-loopback broker serve plain MQTT.
        allow_plaintext: bool,
    },
    /// Connect to an existing broker.
    External {
        /// `HOST[:PORT]` (plain, port 1883) or `mqtts://HOST[:PORT]` (TLS, port 8883).
        broker: String,
        /// Connect over TLS (same as mqtts://).
        tls: bool,
        /// Also trust this CA (PEM), on top of the OS roots.
        ca: Option<PathBuf>,
        /// Present this client certificate (a PKCS#12 file).
        identity: Option<PathBuf>,
    },
}

/// Why [`Gateway::start`] failed.
#[derive(Debug)]
pub enum StartError {
    /// The configuration is wrong (prefix, login, broker address, TLS file, access policy);
    /// nothing was touched.
    Config(anyhow::Error),
    /// The device on the port is not a gateway this build can drive.
    Refused(Refusal),
    /// The port, the broker or a thread could not be set up.
    Io(anyhow::Error),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Config(e) | Self::Io(e) => write!(f, "{e:#}"),
            Self::Refused(r) => r.fmt(f),
        }
    }
}

impl std::error::Error for StartError {}

/// The attached device refused as the gateway (the role probe's verdict). The CLI maps each
/// to its documented exit code.
#[derive(Debug)]
pub enum Refusal {
    /// It runs other firmware (a node, or something else): flash `apps/radio_gateway`.
    WrongFirmware {
        port: String,
        firmware: String,
        role: DeviceRole,
    },
    /// It answered the management channel but declined the probe (code).
    ProbeRefused { port: String, code: u8 },
    /// Its frames carry another schema tag: it was built from another checkout.
    ProtocolMismatch { port: String, mismatch: Mismatch },
    /// No answer to the probe (twice).
    DeviceTimeout { port: String },
    /// The serial link failed during the probe (a dead link, not a mute device).
    LinkFailed { port: String, error: std::io::Error },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongFirmware { port, firmware, role } => write!(
                f,
                "{port} runs \"{}\" (role {role:?}), not the gateway firmware; flash apps/radio_gateway first",
                sanitize_line(firmware)
            ),
            Self::ProbeRefused { port, code } => {
                write!(f, "{port}: device refused the role probe (code {code})")
            }
            Self::ProtocolMismatch { port, mismatch } => {
                write!(f, "{port}: {}; {}", mismatch.what(), mismatch.remedy())
            }
            Self::DeviceTimeout { port } => {
                write!(f, "{port}: no answer to the management probe; not a gateway?")
            }
            Self::LinkFailed { port, error } => {
                write!(f, "{port}: serial link failed during the role probe: {error}")
            }
        }
    }
}

/// A running gateway. The front end reads `events` and drives it through `frontend`; dropping
/// it stops the embedded broker's TLS front end (the threads end with the process).
pub struct Gateway {
    /// Everything the bridge reports: node and radio state, logs, the MQTT traffic (secrets
    /// redacted), RPC answers.
    pub events: mpsc::Receiver<Event>,
    /// The front end's input to the engine (commands, RPCs).
    pub frontend: mpsc::Sender<Input>,
    /// The normalized topic prefix.
    pub prefix: String,
    /// The dongle's serial port.
    pub port: String,
    /// The gateway's network parameters, for cable pairing.
    pub gw_params: pair::GwParams,
    engine: JoinHandle<()>,
    #[cfg(feature = "embedded-broker")]
    broker: Option<mqtt::EmbeddedBroker>,
}

/// The dongle side of a running gateway: in a real one the serial thread over the port
/// ([`Gateway::start`]); in a simulated one a fake dongle ([`Gateway::start_on`]). It feeds the
/// engine `Input::SerialUp` / `SerialDown` / `SerialFrame` through `input` and carries out the
/// engine's frames and resets from `frames`, until `frames` hangs up (the engine is gone).
pub trait Device: Send + 'static {
    fn run(self: Box<Self>, input: mpsc::Sender<Input>, frames: mpsc::Receiver<serial::Outbound>);
}

/// The real dongle: its open, verified port, run by [`serial::run`], and its USB serial number,
/// by which a reconnect finds it again.
struct SerialDevice {
    sp: Box<dyn serialport::SerialPort>,
    port: String,
    usb_serial: Option<String>,
}

impl Device for SerialDevice {
    fn run(self: Box<Self>, input: mpsc::Sender<Input>, frames: mpsc::Receiver<serial::Outbound>) {
        serial::run(self.sp, self.port, self.usb_serial, input, frames)
    }
}

/// The terminal decision from one `Describe` role probe, factored out of [`verify`] so the
/// role gate is unit-testable without a serial port (the port open + boot-window retry loop
/// stays in `verify`). `Retry` = an inconclusive (mute) probe: the caller tries once more
/// before giving up as a timeout.
enum GateDecision {
    Accept(DeviceInfoOwned),
    Reject(Refusal),
    Retry,
}

/// Map one `Describe` outcome onto the gateway-verification decision: a non-gateway role or a
/// refused probe is the wrong firmware, a lockstep mismatch (the device's frames carry another
/// schema tag) a protocol mismatch, and a mute probe is retryable.
fn gate_describe(port: &str, outcome: DescribeOutcome) -> GateDecision {
    let port = port.to_string();
    match outcome {
        DescribeOutcome::Info(info) if info.role != DeviceRole::Gateway => {
            GateDecision::Reject(Refusal::WrongFirmware {
                port,
                firmware: info.firmware_name,
                role: info.role,
            })
        }
        DescribeOutcome::Info(info) => GateDecision::Accept(info),
        DescribeOutcome::Refused(code) => GateDecision::Reject(Refusal::ProbeRefused { port, code }),
        DescribeOutcome::Mismatch(mismatch) => {
            GateDecision::Reject(Refusal::ProtocolMismatch { port, mismatch })
        }
        DescribeOutcome::Timeout => GateDecision::Retry,
        // A dead link isn't a mute device: retrying the same broken handle can't help, and
        // reporting "no answer" would send the operator chasing the firmware.
        DescribeOutcome::Failed(error) => GateDecision::Reject(Refusal::LinkFailed { port, error }),
    }
}

/// A verified, open gateway attach, or the refusal.
type Verified = Result<(Box<dyn serialport::SerialPort>, DeviceInfoOwned), Refusal>;

/// The verified gateway attach: open + `Describe` + role gate.
pub fn verify(port: &str, reset: bool) -> anyhow::Result<Verified> {
    let mut sp = open_console_responsive(port, reset)?;
    if reset {
        // Let the freshly-reset dongle boot before probing (Hello + settle happen
        // inside the wait: describe just retries over the boot window).
        std::thread::sleep(Duration::from_millis(300));
    }
    let mut dec = FrameDecoder::new();
    // Two attempts: the first can land in a boot burst / compaction stall.
    for attempt in 0..2 {
        match gate_describe(
            port,
            describe(&mut *sp, &mut dec, 0x7000 + attempt, Duration::from_secs(4)),
        ) {
            GateDecision::Accept(info) => return Ok(Ok((sp, info))),
            GateDecision::Reject(r) => return Ok(Err(r)),
            GateDecision::Retry => {}
        }
    }
    Ok(Err(Refusal::DeviceTimeout {
        port: port.to_string(),
    }))
}

/// The configuration checked before any hardware: the normalized prefix, the login, and the
/// broker (an external target resolved, or the embedded broker's listen address and identity).
struct Checked {
    prefix: String,
    creds: Option<mqtt::Credentials>,
    broker: Broker,
}

enum Broker {
    External(tls::Target),
    #[cfg(feature = "embedded-broker")]
    Embedded {
        listen: SocketAddr,
        identity: Option<tls::BrokerIdentity>,
        allow_plaintext: bool,
    },
}

fn check(config: &GatewayConfig) -> anyhow::Result<Checked> {
    topics::check_prefix(&config.prefix).map_err(anyhow::Error::msg)?;
    let prefix = topics::normalize_prefix(&config.prefix);
    let creds = mqtt::credentials(config.user.as_deref(), config.password.as_deref())?;
    let broker = match &config.link {
        // An external broker: its address and TLS files are resolved (and read) now.
        Link::External {
            broker,
            tls,
            ca,
            identity,
        } => {
            let flags = tls::ClientTlsFlags {
                tls: *tls,
                ca: ca.as_deref(),
                identity: identity.as_deref(),
            };
            let target = tls::resolve_target(broker, &flags)?;
            if let Some(w) = tls::cleartext_login_warning(&target, creds.is_some()) {
                tracing::warn!("warning: {w}");
            }
            Broker::External(target)
        }
        // The embedded broker: its TLS identity is validated and its access policy checked
        // BEFORE touching the port (a non-loopback bind without a login, or without TLS, is
        // refused).
        #[cfg(feature = "embedded-broker")]
        Link::Embedded {
            listen,
            identity,
            identity_password,
            allow_plaintext,
        } => {
            let identity = identity
                .as_deref()
                .map(|path| match identity_password {
                    Some(password) => tls::broker_identity_with(path, password),
                    None => tls::broker_identity(path),
                })
                .transpose()?;
            let default_port = if identity.is_some() {
                tls::MQTTS_PORT
            } else {
                tls::MQTT_PORT
            };
            let listen = listen.unwrap_or_else(|| (std::net::Ipv4Addr::LOCALHOST, default_port).into());
            let access = mqtt::broker_access(listen, creds.as_ref(), identity.is_some(), *allow_plaintext)
                .map_err(anyhow::Error::msg)?;
            if let Some(w) = access.warning {
                tracing::warn!("warning: {w}");
            }
            Broker::Embedded {
                listen,
                identity,
                allow_plaintext: *allow_plaintext,
            }
        }
        #[cfg(not(feature = "embedded-broker"))]
        Link::Embedded { .. } => {
            anyhow::bail!("built without the embedded broker; pass --mqtt [mqtts://]HOST[:PORT]")
        }
    };
    Ok(Checked {
        prefix,
        creds,
        broker,
    })
}

impl Gateway {
    /// Check the configuration, attach to the dongle, verify it is a gateway, start the broker
    /// (embedded) or its client, and the threads. Returns once the bridge runs.
    pub fn start(config: GatewayConfig) -> Result<Self, StartError> {
        // Configuration errors first: they need no hardware and must not wait behind it.
        let checked = check(&config).map_err(StartError::Config)?;
        let port = pick_port_for(config.port.clone(), Some(Board::RadioDongle)).map_err(StartError::Io)?;

        // ---- fail-fast verification (before threads) ----
        let (sp, info) = match verify(&port, config.reset).map_err(StartError::Io)? {
            Ok(v) => v,
            Err(r) => return Err(StartError::Refused(r)),
        };
        tracing::info!(
            "gateway {} on {port} ({} of {} node slots)",
            topics::node_hex(info.addr),
            info.node_count,
            info.node_capacity
        );
        let usb_serial = enumerate("listing serial ports")
            .ok()
            .and_then(|ports| ports.into_iter().find(|p| p.name == port))
            .and_then(|p| p.usb_serial);
        let device = Box::new(SerialDevice {
            sp,
            port: port.clone(),
            usb_serial,
        });
        Self::launch(&config, checked, port, device, info)
    }

    /// A gateway on another [`Device`] than a serial port: a simulated dongle. The configuration
    /// is checked as [`start`](Self::start) checks it; no port is picked or probed. `port` names
    /// the device where a port name would show (`gateway/status`, the logs); `info` is what its
    /// `Describe` would answer (a gateway role).
    pub fn start_on(
        config: GatewayConfig,
        port: String,
        device: Box<dyn Device>,
        info: DeviceInfoOwned,
    ) -> Result<Self, StartError> {
        let checked = check(&config).map_err(StartError::Config)?;
        Self::launch(&config, checked, port, device, info)
    }

    /// The broker (embedded or its client), the threads and the engine, over an attached device.
    fn launch(
        config: &GatewayConfig,
        checked: Checked,
        port: String,
        device: Box<dyn Device>,
        info: DeviceInfoOwned,
    ) -> Result<Self, StartError> {
        let Checked {
            prefix,
            creds,
            broker,
        } = checked;

        // ---- broker resolution ----
        // The embedded broker, held by the `Gateway`: dropping it stops its TLS front end.
        #[cfg(feature = "embedded-broker")]
        let mut held = None;
        // Without the embedded broker, `External` is the only variant left.
        #[cfg_attr(
            not(feature = "embedded-broker"),
            allow(clippy::infallible_destructuring_match)
        )]
        let target = match broker {
            Broker::External(target) => target,
            #[cfg(feature = "embedded-broker")]
            Broker::Embedded {
                listen,
                identity,
                allow_plaintext,
            } => {
                // A wildcard bind is not a destination, and the TLS port is not where the
                // gateway's own client goes: `embedded_broker` says where it connects (plain
                // MQTT on loopback either way; see its docs).
                let broker = mqtt::embedded_broker(
                    listen,
                    creds.as_ref(),
                    identity.as_ref(),
                    allow_plaintext,
                    crate::tls_front::Limits::DEFAULT,
                )
                .map_err(StartError::Io)?;
                let own = broker.own;
                tracing::info!(
                    "embedded MQTT broker on {listen} ({}, {}){}",
                    if identity.is_some() { "TLS" } else { "plain MQTT" },
                    if creds.is_some() {
                        "login required"
                    } else {
                        "anonymous, loopback only"
                    },
                    // Say where the extra listeners are, so they are no surprise in `ss -ltn`.
                    match broker.upstream {
                        Some(upstream) => format!(
                            "; plain MQTT on loopback: {upstream} behind the TLS port, {own} for the \
                             bridge's own client"
                        ),
                        None => String::new(),
                    }
                );
                held = Some(broker);
                tls::Target {
                    host: own.ip().to_string(),
                    port: own.port(),
                    tls: None,
                }
            }
        };

        let hint_host = target.host.clone();
        let params = mqtt::MqttParams {
            target,
            credentials: creds,
            client_id: config
                .client_id
                .clone()
                .unwrap_or_else(|| format!("tower-gateway-{}", topics::node_hex(info.addr))),
        };
        let (client, connection) = mqtt::client(&params, &prefix);

        // ---- threads ----
        let (input_tx, input_rx) = mpsc::channel::<Input>();
        let (frame_tx, frame_rx) = mpsc::channel::<serial::Outbound>();
        let (event_tx, event_rx) = mpsc::channel::<Event>();
        let spawn = |name: &str, f: Box<dyn FnOnce() + Send>| {
            std::thread::Builder::new()
                .name(name.into())
                .spawn(f)
                .with_context(|| format!("spawning the {name} thread"))
                .map_err(StartError::Io)
        };

        {
            let input = input_tx.clone();
            spawn("serial", Box::new(move || device.run(input, frame_rx)))?;
        }
        {
            let input = input_tx.clone();
            let prefix = prefix.clone();
            spawn(
                "mqtt",
                Box::new(move || mqtt::run(connection, input, &hint_host, &prefix)),
            )?;
        }
        {
            let input = input_tx.clone();
            spawn(
                "ticker",
                Box::new(move || {
                    while input.send(Input::Tick).is_ok() {
                        std::thread::sleep(Duration::from_secs(1));
                    }
                }),
            )?;
        }

        // ---- engine thread: state machine + output execution ----
        // The cable-pairing worker provisions nodes toward THIS gateway; its network
        // parameters come from the startup describe (boot-applied, can't drift).
        let gw_params = pair::GwParams {
            addr: info.addr,
            band: info.band,
            channel: info.channel,
        };
        // Before the engine reads the registry: the nodes whose tables are kept need no asking.
        let folder = config.tables.as_ref().map(tables::Folder::new);
        for wrong in folder.iter().flat_map(tables::Folder::load) {
            tracing::warn!("a kept property table is left out: {wrong}");
        }
        let mut engine = Engine::new(prefix.clone(), port.clone(), info);
        // Random per-process dedup epoch + starting cmd_id: a fresh host must not be
        // mistaken for (or credited with) a previous one's commands. See the note.
        engine.randomize_shell_ids();
        let mut publisher = mqtt::Publisher::new(client, prefix.clone());
        let engine = std::thread::Builder::new()
            .name("engine".into())
            .spawn(move || {
                let folder = folder.as_ref();
                execute(engine.start(), &mut publisher, &frame_tx, &event_tx, folder);
                while let Ok(input) = input_rx.recv() {
                    match &input {
                        // Mirror inbound broker traffic too (client shell/req + RPCs).
                        Input::MqttIn {
                            topic,
                            payload,
                            retain,
                        } => {
                            let _ = event_tx.send(mirror(MqttDir::In, topic, payload, *retain));
                        }
                        Input::MqttUp => publisher.set_link(true),
                        Input::MqttDown { .. } => publisher.set_link(false),
                        _ => {}
                    }
                    execute(engine.handle(input), &mut publisher, &frame_tx, &event_tx, folder);
                }
            })
            .context("spawning the engine thread")
            .map_err(StartError::Io)?;

        Ok(Self {
            events: event_rx,
            frontend: input_tx,
            prefix,
            port,
            gw_params,
            engine,
            #[cfg(feature = "embedded-broker")]
            broker: held,
        })
    }

    /// Where a local client reaches the embedded broker: plain MQTT on loopback, the address the
    /// gateway's own client uses (see [`mqtt::embedded_broker`]); `None` on an external broker.
    #[cfg(feature = "embedded-broker")]
    pub fn broker_addr(&self) -> Option<SocketAddr> {
        self.broker.as_ref().map(|b| b.own)
    }

    /// Whether the engine thread still runs (it ends only when it crashes).
    pub fn is_alive(&self) -> bool {
        !self.engine.is_finished()
    }
}

/// Execute one engine output batch: frames to the serial writer queue, publishes through
/// the non-blocking publisher (mirrored to the frontend first), events to the frontend.
/// Never blocks: the publisher sheds/coalesces instead of parking the engine thread on a
/// full rumqttc queue (which used to freeze serial handling and the TUI while the broker
/// was down).
fn execute(
    outputs: Vec<Output>,
    publisher: &mut mqtt::Publisher<rumqttc::Client>,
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
/// it crossed the broker (a `node_add`'s params, a client's `reveal_key` answer); its only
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
    use super::*;
    use std::collections::VecDeque;
    use std::io::{Read, Write};

    use tower_protocol::mgmt::{DeviceInfo, MGMT_OK, MGMT_UNSUPPORTED};
    use tower_protocol::msg::{Hello, MgmtResponse};
    use tower_protocol::{CONSOLE_TAG, MAX_WIRE, MsgType, encode_frame_with_tag};

    /// The schema tag of a device built from another checkout.
    const FOREIGN: u16 = CONSOLE_TAG ^ 0x8000;

    /// In-memory duplex port, same contract as the `MockPort`s in `tower_host::mgmt`'s and the
    /// CLI's tests: a drained read returns `TimedOut` exactly like a real serial port past its
    /// read timeout, so `describe`'s read loop exercises its real timeout path.
    struct Mock {
        to_read: VecDeque<u8>,
        written: Vec<u8>,
    }
    impl Mock {
        fn new() -> Self {
            Self {
                to_read: VecDeque::new(),
                written: Vec::new(),
            }
        }
        fn feed(&mut self, bytes: &[u8]) {
            self.to_read.extend(bytes.iter().copied());
        }
    }
    impl Read for Mock {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.to_read.is_empty() {
                return Err(std::io::Error::from(std::io::ErrorKind::TimedOut));
            }
            let n = buf.len().min(self.to_read.len());
            for slot in buf.iter_mut().take(n) {
                *slot = self.to_read.pop_front().unwrap();
            }
            Ok(n)
        }
    }
    impl Write for Mock {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.written.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A postcard `DeviceInfo` record for the given role (the `Describe` reply body).
    fn device_info(role: DeviceRole) -> Vec<u8> {
        postcard::to_stdvec(&DeviceInfo {
            role,
            addr: 0xAB12,
            band: 0,
            channel: 0,
            node_capacity: 32,
            node_count: 0,
            provisioned: true,
            gw_addr: 0xAB12,
            firmware_name: "radio_button",
            firmware_version: "v0.1.0",
        })
        .unwrap()
    }

    /// A single-chunk `MgmtResponse` wire frame answering `req_id`, carrying schema `tag`.
    fn mgmt_response_tagged(tag: u16, req_id: u16, result: u8, data: &[u8]) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame_with_tag(
            tag,
            MsgType::MgmtResponse,
            0,
            &MgmtResponse {
                req_id,
                result,
                chunk: 0,
                last: true,
                data,
            },
            &mut buf,
        )
        .unwrap();
        buf[..n].to_vec()
    }

    /// [`mgmt_response_tagged`] with this build's tag.
    fn mgmt_response(req_id: u16, result: u8, data: &[u8]) -> Vec<u8> {
        mgmt_response_tagged(CONSOLE_TAG, req_id, result, data)
    }

    /// A boot `Hello` carrying schema `tag`.
    fn hello_frame(tag: u16) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame_with_tag(
            tag,
            MsgType::Hello,
            0,
            &Hello {
                firmware_name: "radio_gateway",
                firmware_version: "v0.1.0",
                session_id: 1,
            },
            &mut buf,
        )
        .unwrap();
        buf[..n].to_vec()
    }

    /// Run the real `describe()` role probe over a port scripted with a Hello (which the
    /// probe only lockstep-checks) followed by a `Describe` reply, then classify it through
    /// the gate.
    fn gate_scripted(result: u8, data: &[u8]) -> GateDecision {
        let mut m = Mock::new();
        m.feed(&hello_frame(CONSOLE_TAG));
        m.feed(&mgmt_response(0x7000, result, data));
        let mut dec = FrameDecoder::new();
        let outcome = describe(&mut m, &mut dec, 0x7000, Duration::from_millis(300));
        gate_describe("/dev/ttyTEST", outcome)
    }

    #[test]
    fn wrong_role_node_is_the_wrong_firmware() {
        // The role-gate contract: a dongle running node firmware answers the probe honestly
        // with role Node, and the gate refuses it as the wrong firmware (the CLI's 126,
        // distinct from 124/125 so a script can say "flash the gateway firmware", not "check
        // the cable"), naming what it runs.
        match gate_scripted(MGMT_OK, &device_info(DeviceRole::Node)) {
            GateDecision::Reject(r @ Refusal::WrongFirmware { .. }) => assert_eq!(
                r.to_string(),
                "/dev/ttyTEST runs \"radio_button\" (role Node), not the gateway firmware; \
                 flash apps/radio_gateway first"
            ),
            _ => panic!("a node-role device must be refused"),
        }
    }

    #[test]
    fn role_other_is_the_wrong_firmware() {
        match gate_scripted(MGMT_OK, &device_info(DeviceRole::Other)) {
            GateDecision::Reject(Refusal::WrongFirmware { .. }) => {}
            _ => panic!("a non-gateway role must be refused"),
        }
    }

    #[test]
    fn refused_probe_is_refused() {
        // The device answered the management channel but declined the op (a wrong/older role
        // returns a non-OK result, no DeviceInfo record): still the wrong firmware (126).
        match gate_scripted(MGMT_UNSUPPORTED, &[]) {
            GateDecision::Reject(Refusal::ProbeRefused { code, .. }) => assert_eq!(code, MGMT_UNSUPPORTED),
            _ => panic!("a refused role probe must be rejected"),
        }
    }

    #[test]
    fn gateway_role_is_accepted() {
        match gate_scripted(MGMT_OK, &device_info(DeviceRole::Gateway)) {
            GateDecision::Accept(info) => {
                assert_eq!(info.role, DeviceRole::Gateway);
                assert_eq!(info.addr, 0xAB12);
            }
            _ => panic!("a gateway must be accepted"),
        }
    }

    #[test]
    fn schema_mismatch_is_refused_and_mute_retries() {
        // The two non-Describe outcomes of the gate: a schema mismatch is the lockstep failure
        // (125, not retryable); a mute probe is inconclusive and asks for a retry.
        let m = Mismatch {
            tag: FOREIGN,
            device: None,
        };
        match gate_describe("/dev/ttyTEST", DescribeOutcome::Mismatch(m)) {
            GateDecision::Reject(Refusal::ProtocolMismatch { .. }) => {}
            _ => panic!("a schema mismatch must be refused"),
        }
        assert!(matches!(
            gate_describe("/dev/ttyTEST", DescribeOutcome::Timeout),
            GateDecision::Retry
        ));
    }

    #[test]
    fn a_gateway_from_another_checkout_is_a_protocol_mismatch() {
        // A gateway built from another checkout: its boot Hello and its Describe reply carry
        // another schema tag. Neither is interpreted (the reply's fields could mis-decode); the
        // probe reports the mismatch, naming the firmware its Hello announced, and the gate
        // refuses it before the bridge starts.
        let outcome = {
            let mut m = Mock::new();
            m.feed(&hello_frame(FOREIGN));
            m.feed(&mgmt_response_tagged(
                FOREIGN,
                0x7000,
                MGMT_OK,
                &device_info(DeviceRole::Gateway),
            ));
            describe(
                &mut m,
                &mut FrameDecoder::new(),
                0x7000,
                Duration::from_millis(300),
            )
        };
        match outcome {
            DescribeOutcome::Mismatch(ref m) => {
                assert_eq!(m.tag, FOREIGN);
                assert_eq!(m.device.as_deref(), Some("radio_gateway v0.1.0"));
            }
            _ => panic!("a foreign-tag reply must be a mismatch"),
        }
        match gate_describe("/dev/ttyTEST", outcome) {
            GateDecision::Reject(Refusal::ProtocolMismatch { .. }) => {}
            _ => panic!("a gateway from another checkout must be refused"),
        }
    }

    #[test]
    fn mqtt_mirror_never_carries_a_node_key() {
        // Both directions: a client's node_add params (in) and a reveal_key answer (out).
        let inbound = br#"{"id":"u1","op":"node_add","params":{"addr":"0x0000ab12","key":"00112233445566778899aabbccddeeff"}}"#;
        let outbound =
            br#"{"id":"u2","ok":true,"data":{"addr":"0x0000ab12","key":"a0a1a2a3a4a5a6a7a8a9aaabacadaeaf"}}"#;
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
