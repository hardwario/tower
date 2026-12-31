//! The local gateway's supervisor: one thread and one loop for the life of the service. It keeps
//! the gateway running on the chosen Radio Dongle, `gateway.dongle` (a USB serial number), whenever
//! that dongle is plugged in, in any socket; it never picks another one. It reports what the broker
//! cannot carry: the state of the gateway, a refusal, the device's log lines. Everything else the
//! service reads from the broker, as any client would.
//!
//! One round of the loop, with the newest settings:
//!
//! 1. The chosen dongle is not plugged in, or none is chosen: `Asking`, look again every second.
//! 2. It is: `Starting`, claim its port, start the bridge (`tower_mqtt::Gateway`) on it.
//! 3. It started: `Running`, relay its events. While the dongle is unplugged the bridge is kept
//!    (its nodes stay visible, and it resumes by itself) and the state is `Asking` again.
//! 4. Newer settings came, whichever they are: stop the bridge and begin the next round.
//!
//! What to do after a start that failed, or a bridge that ended:
//!
//! - a refusal (other firmware, another schema, a mute device, two dongles with the chosen
//!   number): `Refused`, try again when the USB ports change or after a flash;
//! - the port is open elsewhere: `Busy`, try again every second;
//! - the settings are wrong (prefix, login, broker policy, TLS file): `Lost`, try again when they
//!   change;
//! - anything else (the broker's port taken, a crashed engine): `Lost`, try again every 10 s.
//!
//! Newer settings end each of these waits. In remote mode the loop only waits for them.
//!
//! The embedded broker cannot stop (rumqttd has no shutdown). The first start fills its slot, the
//! later bridges run on it, and MQTT clients stay connected to it. So its own settings are those
//! it started with until the app's next start.
//!
//! The hub thread starts the supervisor and its end ends it: the supervisor holds a sender to
//! the hub thread, the service's stop flag (set when the hub thread ends) and the ports the app
//! claims, never the service's state.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use tower_host::port::Port;
use tower_host::term::sanitize_line;
use tower_mqtt::engine::Event;
use tower_mqtt::gateway::{Gateway, GatewayConfig, Link, Refusal, StartError};
use tower_mqtt::mqtt::EmbeddedBroker;
use tower_mqtt::topics;

use crate::msg::HubMsg;
use crate::ports::{Action, Ports, WAIT_FOR_PORT};
use crate::settings::{BrokerSettings, GatewayMode, Settings};
use crate::simulate;
use crate::state::{BrokerState, GatewayState, SeenDongle, ServiceState};
use crate::usb::{Found, Usb, find_dongle};

const SEARCH_EVERY: Duration = Duration::from_secs(1);
const BUSY_EVERY: Duration = Duration::from_secs(1);
const LOST_EVERY: Duration = Duration::from_secs(10);
/// How often the USB ports are listed while a refusal stands.
const PORTS_EVERY: Duration = Duration::from_secs(2);

/// Start the supervisor thread on the service's settings. It takes on whatever settings the hub
/// sends it later, starting the gateway again with them.
pub(crate) fn spawn(state: &ServiceState, hub: Sender<HubMsg>) -> std::io::Result<Sender<Arc<Settings>>> {
    let (tx, newer) = mpsc::channel();
    let supervisor = Supervisor {
        hub,
        stop: state.stopped.clone(),
        ports: state.ports.clone(),
        usb: state.usb.clone(),
        newer,
        settings: state.settings(),
        broker: None,
        broker_settings: None,
        starts: 0,
        busy: None,
    };
    std::thread::Builder::new()
        .name("hub-supervisor".into())
        .spawn(move || supervisor.run())?;
    Ok(tx)
}

/// The gateway's configuration from the settings; the caller adds the port.
fn gateway_config(settings: &Settings, client_id: String) -> GatewayConfig {
    let broker = &settings.broker;
    let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
    GatewayConfig {
        port: None,
        prefix: settings.prefix.clone(),
        user: some(broker.username.trim()),
        password: some(&broker.password),
        link: Link::Embedded {
            // `check()` refused an unparsable bind before it was saved; a hand-edited file
            // falls back to the default address.
            listen: broker.bind.parse().ok(),
            identity: some(&broker.tls_identity).map(Into::into),
            identity_password: some(&broker.tls_identity_password),
            allow_plaintext: broker.allow_plaintext,
        },
        reset: settings.gateway.reset_on_attach,
        client_id: Some(client_id),
    }
}

/// What ends the wait for the next round; newer settings and a nudge always do.
#[derive(Debug, PartialEq)]
enum Next {
    Now,
    After(Duration),
    /// The USB ports are no longer these.
    PortsChange(Vec<Port>),
    /// Nothing but newer settings.
    Settings,
}

struct Supervisor {
    hub: Sender<HubMsg>,
    stop: Arc<AtomicBool>,
    /// The ports the app works on, and the nudge after a flash.
    ports: Arc<Ports>,
    usb: Arc<dyn Usb>,
    newer: Receiver<Arc<Settings>>,
    settings: Arc<Settings>,
    /// The embedded broker once a gateway started it, for every later one: its TLS front end
    /// lives as long as this.
    broker: Option<EmbeddedBroker>,
    /// What it started with.
    broker_settings: Option<BrokerSettings>,
    /// The starts so far, for an MQTT client id of its own for each ([`Gateway::stop`]).
    starts: u32,
    /// The dongle whose port the last round found busy.
    busy: Option<SeenDongle>,
}

impl Supervisor {
    fn run(mut self) {
        while !self.stopped() {
            let next = match self.settings.gateway.mode {
                GatewayMode::Local => self.round(),
                GatewayMode::Remote => Next::Settings,
            };
            self.wait(next);
        }
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn report(&self, gateway: GatewayState) {
        let _ = self.hub.send(HubMsg::Gateway(gateway));
    }

    fn find(&self, ports: &[Port]) -> Found {
        let chosen = if self.usb.simulated() {
            Some(simulate::USB_SERIAL)
        } else {
            self.settings.gateway.choice()
        };
        find_dongle(chosen, ports)
    }

    /// One round: look for the chosen dongle, start the gateway on it and relay its events until it
    /// ends. What to wait for before the next one.
    fn round(&mut self) -> Next {
        let ports = match self.usb.ports() {
            Ok(ports) => usb_like(ports),
            Err(error) => {
                self.report(GatewayState::Lost { error });
                return Next::After(LOST_EVERY);
            }
        };
        let dongle = match self.find(&ports) {
            Found::Plugged(dongle) => dongle,
            Found::Absent(dongles) => {
                self.busy = None;
                self.report(GatewayState::Asking { dongles });
                return Next::After(SEARCH_EVERY);
            }
            Found::Twins => {
                self.report(twins());
                return Next::PortsChange(ports);
            }
        };
        match self.start(&dongle) {
            Ok(gateway) => {
                self.busy = None;
                self.relay(gateway, dongle)
            }
            Err(why) => {
                let (state, next) = not_started(why, &dongle, ports);
                self.busy = matches!(state, GatewayState::Busy { .. }).then_some(dongle);
                self.report(state);
                next
            }
        }
    }

    /// Start the gateway on `dongle`, its port claimed meanwhile.
    fn start(&mut self, dongle: &SeenDongle) -> Result<Gateway, NotStarted> {
        let ports = self.ports.clone();
        let claim = match ports.claim(&dongle.port, Action::StartGateway) {
            // The Devices page is only asking what the board runs.
            Err(held) if held.is_brief() => {
                self.report_starting(dongle);
                ports.claim_within(&dongle.port, Action::StartGateway, WAIT_FOR_PORT)
            }
            claim => claim,
        };
        let _claim =
            claim.map_err(|held| NotStarted::Busy(format!("the app is using the Radio Dongle: {held}")))?;
        self.report_starting(dongle);
        let settings = self.settings_in_force();
        self.starts += 1;
        let config = gateway_config(&settings, format!("tower-gateway-{}", self.starts));
        let started = self.usb.start(&dongle.port, config, &mut self.broker, &self.hub);
        if self.broker.is_some() && self.broker_settings.is_none() {
            self.broker_settings = Some(settings.broker.clone());
        }
        match started {
            Ok(gateway) => {
                self.report_broker(&gateway, settings);
                Ok(gateway)
            }
            Err(e) => {
                let why = NotStarted::from(e);
                if let NotStarted::Broker(message) = &why {
                    let message = message.clone();
                    let _ = self.hub.send(HubMsg::Broker(BrokerState::Error { message }));
                }
                Err(why)
            }
        }
    }

    /// Not again at every try on a busy port, where the state would change twice a second.
    fn report_starting(&self, dongle: &SeenDongle) {
        if self.busy.as_ref() != Some(dongle) {
            self.report(starting(dongle));
        }
    }

    /// The settings the next bridge runs with: the newest, but the broker's as it started.
    fn settings_in_force(&self) -> Arc<Settings> {
        match &self.broker_settings {
            Some(broker) if *broker != self.settings.broker => {
                tracing::warn!(
                    "the embedded MQTT broker keeps the settings it started with; the new ones apply \
                     at the app's next start"
                );
                Arc::new(Settings {
                    broker: broker.clone(),
                    ..(*self.settings).clone()
                })
            }
            Some(_) | None => self.settings.clone(),
        }
    }

    /// Tell the hub that the broker listens and a bridge runs on it, `started` with these settings.
    fn report_broker(&self, gateway: &Gateway, started: Arc<Settings>) {
        let broker = &started.broker;
        let _ = self.hub.send(HubMsg::Broker(BrokerState::Listening {
            addr: broker.bind.clone(),
            tls: !broker.tls_identity.is_empty(),
            login: !broker.username.trim().is_empty(),
        }));
        if let Some(addr) = gateway.broker_addr() {
            let _ = self.hub.send(HubMsg::BrokerReady { addr, started });
        }
    }

    /// Relay the running gateway's log lines and serial link until it ends: newer settings or the
    /// service's stop, or a crash of its engine.
    fn relay(&mut self, gateway: Gateway, mut dongle: SeenDongle) -> Next {
        let running = |dongle: &SeenDongle| GatewayState::Running {
            port: dongle.port.clone(),
            usb_serial: dongle.usb_serial.clone(),
            addr: topics::node_hex(gateway.gw_params.addr),
        };
        self.report(running(&dongle));
        // While the serial link is down: when the ports were last listed.
        let mut down: Option<Instant> = None;
        while !self.stopped() {
            if self.take_newer(Duration::ZERO) {
                self.stop(gateway);
                return Next::Now;
            }
            match gateway.events.recv_timeout(Duration::from_millis(200)) {
                Ok(Event::Log(line)) => {
                    // The log file keeps them too: the dongle's view of a pairing that did not
                    // join (a refusal, "already registered") is only here.
                    tracing::info!(target: "tower_hub::dongle", "{line}");
                    let _ = self.hub.send(HubMsg::GatewayLog(line));
                }
                Ok(Event::Link { serial_up: true, .. }) => {
                    if down.take().is_some() {
                        self.report(running(&dongle));
                    }
                }
                Ok(Event::Link { serial_up: false, .. }) => {
                    if down.is_none() {
                        down = Some(Instant::now());
                        self.report(self.link_down());
                    }
                }
                // The dongle came back in another USB socket; its link comes up right after.
                Ok(Event::SerialPort(port)) => dongle.port = port,
                // The service reads these from the broker.
                Ok(
                    Event::Registry(_)
                    | Event::Shell { .. }
                    | Event::Radio(_)
                    | Event::Pairing(_)
                    | Event::Rpc(_)
                    | Event::Mqtt(_),
                ) => {}
                Err(RecvTimeoutError::Timeout) if gateway.is_alive() => {}
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    self.stop(gateway);
                    self.report(GatewayState::Lost {
                        error: "the gateway's engine stopped".into(),
                    });
                    return Next::After(LOST_EVERY);
                }
            }
            if down.is_some_and(|listed| listed.elapsed() >= SEARCH_EVERY) {
                down = Some(Instant::now());
                self.report(self.link_down());
            }
        }
        Next::Now
    }

    /// The state while the bridge has lost its dongle. The bridge looks for it by itself.
    fn link_down(&self) -> GatewayState {
        match self.find(&self.usb.ports().unwrap_or_default()) {
            Found::Plugged(dongle) => starting(&dongle),
            Found::Absent(dongles) => GatewayState::Asking { dongles },
            Found::Twins => twins(),
        }
    }

    /// Stop the bridge. The hub hears it after the bridge's last messages.
    fn stop(&self, gateway: Gateway) {
        gateway.stop();
        let _ = self.hub.send(HubMsg::GatewayStopped);
    }

    /// Take on the newest settings, waiting up to `wait` for some: whether any came.
    fn take_newer(&mut self, wait: Duration) -> bool {
        let Ok(settings) = self.newer.recv_timeout(wait) else {
            return false;
        };
        self.settings = self.newer.try_iter().last().unwrap_or(settings);
        true
    }

    /// Wait for the next round, or the stop.
    fn wait(&mut self, next: Next) {
        if next == Next::Now {
            return;
        }
        let begun = Instant::now();
        let mut listed = begun;
        while !self.stopped() {
            if self.take_newer(Duration::from_millis(100)) || self.ports.take_nudge() {
                return;
            }
            match &next {
                Next::After(wait) if begun.elapsed() >= *wait => return,
                Next::PortsChange(before) if listed.elapsed() >= PORTS_EVERY => {
                    listed = Instant::now();
                    if self.usb.ports().is_ok_and(|now| usb_like(now) != *before) {
                        return;
                    }
                }
                Next::Now | Next::After(_) | Next::PortsChange(_) | Next::Settings => {}
            }
        }
    }
}

/// Why the gateway did not start.
enum NotStarted {
    /// The device on the port is not a gateway this build can drive.
    Refused(Refusal),
    /// Another program, or an action of the app, has the port.
    Busy(String),
    /// A setting is wrong.
    Settings(String),
    /// The embedded broker could not start.
    Broker(String),
    Other(String),
}

impl From<StartError> for NotStarted {
    fn from(e: StartError) -> Self {
        match e {
            StartError::Refused(refusal) => Self::Refused(refusal),
            StartError::Config(e) => Self::Settings(format!("{e:#}")),
            StartError::Io(e) => {
                let error = format!("{e:#}");
                if error.contains("embedded MQTT broker") {
                    Self::Broker(error)
                } else if is_busy(&error) {
                    Self::Busy(error)
                } else {
                    Self::Other(error)
                }
            }
        }
    }
}

/// The state after a start on `dongle` that failed, and when to try again (pure). `ports` are those
/// the round saw.
fn not_started(why: NotStarted, dongle: &SeenDongle, ports: Vec<Port>) -> (GatewayState, Next) {
    let port = Some(dongle.port.clone());
    match why {
        NotStarted::Refused(refusal) => {
            let reason = refused_because(&refusal);
            (GatewayState::Refused { port, reason }, Next::PortsChange(ports))
        }
        NotStarted::Busy(error) => (GatewayState::Busy { port, error }, Next::After(BUSY_EVERY)),
        NotStarted::Settings(error) => (GatewayState::Lost { error }, Next::Settings),
        NotStarted::Broker(error) | NotStarted::Other(error) => {
            (GatewayState::Lost { error }, Next::After(LOST_EVERY))
        }
    }
}

fn starting(dongle: &SeenDongle) -> GatewayState {
    GatewayState::Starting {
        port: dongle.port.clone(),
        usb_serial: dongle.usb_serial.clone(),
    }
}

/// Several dongles have the chosen number.
fn twins() -> GatewayState {
    GatewayState::Refused {
        port: None,
        reason: crate::devices::DeviceError::SameNumber.to_string(),
    }
}

/// The ports a board can be on: the others (Bluetooth) come and go without meaning.
fn usb_like(ports: Vec<Port>) -> Vec<Port> {
    ports.into_iter().filter(Port::usb_like).collect()
}

/// A refusal in the app's words: other firmware on the dongle is replaced from the app.
fn refused_because(refusal: &Refusal) -> String {
    match refusal {
        Refusal::WrongFirmware { port, firmware, .. } => format!(
            "{port} is a Radio Dongle running \"{}\", not the gateway firmware: flash radio_gateway \
             onto it",
            sanitize_line(firmware)
        ),
        Refusal::ProbeRefused { .. }
        | Refusal::ProtocolMismatch { .. }
        | Refusal::DeviceTimeout { .. }
        | Refusal::LinkFailed { .. } => refusal.to_string(),
    }
}

/// Whether an open error means another program holds the port (`tower gateway`, `tower
/// console`, a terminal): EBUSY on Linux and macOS, "Access is denied" on Windows.
fn is_busy(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("busy") || error.contains("in use") || error.contains("access is denied")
}

#[cfg(test)]
mod tests;
