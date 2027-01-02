//! The local gateway's supervisor: one thread and one loop for the life of the service. It keeps
//! the gateway running on the chosen Radio Dongle, `gateway.dongle` (a USB serial number), whenever
//! that dongle is plugged in, in any socket; it never picks another one. It reports what the broker
//! cannot carry: the state of the gateway, a refusal, the device's log lines. Everything else the
//! service reads from the broker, as any client would.
//!
//! One round of the loop, with the newest settings:
//!
//! 1. The embedded broker does not run: start it, with a dongle or without.
//! 2. The chosen dongle is not plugged in, or none is chosen: `Asking`, look again every second.
//! 3. It is: `Starting`, claim its port, start the bridge (`tower_mqtt::bridge`) on it.
//! 4. It started: `Running`, relay its events. While the dongle is unplugged the bridge is kept
//!    (its nodes stay visible, and it resumes by itself) and the state is `Asking` again.
//! 5. Newer settings came, whichever they are, or the app is to flash the dongle: stop the bridge and begin
//!    the next round.
//!
//! What to do after a start that failed, or a bridge that ended:
//!
//! - a refusal (other firmware, another schema, a mute device, two dongles with the chosen
//!   number): `Refused`, try again when the USB ports change or after a flash;
//! - the port is open elsewhere: `Busy`, try again every second;
//! - the app flashes the dongle: `Flashing`, try again right after;
//! - the settings are wrong (prefix, login, broker policy, TLS file): `Lost`, try again when they
//!   change;
//! - the embedded broker's port is taken: `Lost`, try again every second;
//! - anything else (a crashed engine): `Lost`, try again every 10 s.
//!
//! Newer settings end each of these waits. In remote mode the loop only waits for them.
//!
//! The embedded broker is the supervisor's, not the bridge's: it runs from the first round on, the bridges
//! run on it, and MQTT clients stay connected over a change of the dongle or the prefix. Without a gateway
//! it serves what needs none: TOWER Bridge, the flows, other programs. The service's link reads it then too. A bridge that is stopped for another takes its retained topics with it. New settings of the
//! broker itself start it again, and so does a crashed engine, whose topics nobody took back; remote
//! mode ends it.
//!
//! The hub thread starts the supervisor and its end ends it: the supervisor holds a sender to
//! the hub thread, the service's stop flag (set when the hub thread ends) and the ports the app
//! claims, never the service's state.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use tower_host::port::{Board, OpenErrorKind, Port};
use tower_host::term::sanitize_line;
use tower_mqtt::bridge::{Bridge, BridgeConfig, BrokerChoice, StartError};
use tower_mqtt::broker::{Embedded, EmbeddedBroker};
use tower_mqtt::config::Identity;
use tower_mqtt::engine::Event;
use tower_mqtt::login::Credentials;
use tower_mqtt::probe::Refusal;
use tower_mqtt::topics;

use crate::msg::HubMsg;
use crate::ports::{Action, Ports, WAIT_FOR_PORT};
use crate::settings::{BrokerSettings, GatewayMode, Settings, login};
use crate::simulate;
use crate::state::{BrokerState, GatewayState, LostWhy, RefusedWhy, SeenDongle, ServiceState};
use crate::usb::{Found, Usb, find_dongle};

const SEARCH_EVERY: Duration = Duration::from_secs(1);
const BUSY_EVERY: Duration = Duration::from_secs(1);
const BROKER_EVERY: Duration = Duration::from_secs(1);
const LOST_EVERY: Duration = Duration::from_secs(10);
/// How often the USB ports are listed while a refusal stands.
const PORTS_EVERY: Duration = Duration::from_secs(2);

/// How long the service's end waits for the gateway's: the bridge says on the broker that it is offline
/// and closes the dongle's port so that the board keeps running, within milliseconds. A start under way
/// takes longer (the probe of a mute device), and is not waited for.
const END_WITHIN: Duration = Duration::from_secs(2);

/// The running supervisor, as the hub thread holds it.
pub(crate) struct Handle {
    newer: Sender<Arc<Settings>>,
    /// Hangs up when the thread ends.
    ended: Receiver<()>,
}

impl Handle {
    /// Hand it newer settings, with which it starts the gateway again: whether it takes them (its thread
    /// runs).
    pub(crate) fn retune(&self, settings: Arc<Settings>) -> bool {
        self.newer.send(settings).is_ok()
    }

    /// Wait for the gateway to end, once the stop flag is set ([`END_WITHIN`]).
    pub(crate) fn wait(self) {
        let _ = self.ended.recv_timeout(END_WITHIN);
    }
}

/// Start the supervisor thread on the service's settings.
pub(crate) fn spawn(state: &ServiceState, hub: Sender<HubMsg>) -> std::io::Result<Handle> {
    let (tx, newer) = mpsc::channel();
    let (ending, ended) = mpsc::channel();
    let supervisor = Supervisor {
        hub,
        stop: state.stopped.clone(),
        ports: state.ports.clone(),
        usb: state.usb.clone(),
        newer,
        settings: state.settings(),
        tables: state.paths.tables(),
        broker: None,
        announced: None,
        busy: None,
    };
    std::thread::Builder::new()
        .name("hub-supervisor".into())
        .spawn(move || {
            supervisor.run();
            drop(ending);
        })?;
    Ok(Handle { newer: tx, ended })
}

/// The embedded broker as the settings have it.
fn embedded(broker: &BrokerSettings) -> Embedded {
    let identity = broker.tls_identity.trim();
    Embedded {
        // `check()` refused an unparsable bind before it was saved; a hand-edited file
        // falls back to the default address.
        listen: broker.bind.trim().parse().ok(),
        identity: (!identity.is_empty()).then(|| Identity {
            path: identity.into(),
            password: broker.tls_identity_password.clone(),
        }),
        allow_plaintext: broker.allow_plaintext,
    }
}

/// What the clients of the embedded broker log in with.
fn account(broker: &BrokerSettings) -> Result<Option<Credentials>, NotStarted> {
    login(&broker.username, &broker.password, "broker").map_err(NotStarted::Settings)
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
    /// Where the gateway keeps the property tables of nodes that described themselves.
    tables: PathBuf,
    /// The embedded broker while it runs, and what it runs with.
    broker: Option<(EmbeddedBroker, BrokerSettings)>,
    /// The prefix the hub's link reads the broker with, while it has one.
    announced: Option<String>,
    /// The dongle whose port the last round found busy.
    busy: Option<SeenDongle>,
}

impl Supervisor {
    fn run(mut self) {
        while !self.stopped() {
            let local = self.settings.gateway.mode == GatewayMode::Local;
            if !local || (self.broker.as_ref()).is_some_and(|(_, with)| *with != self.settings.broker) {
                self.stop_broker();
            }
            let next = if local { self.round() } else { Next::Settings };
            if next != Next::Now && self.announced.as_ref() != Some(&self.settings.prefix) {
                self.announce(self.settings.clone(), false);
            }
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

    /// One round: see that the broker runs, look for the chosen dongle, start the gateway on it and relay
    /// its events until it ends. What to wait for before the next one.
    fn round(&mut self) -> Next {
        // Without a dongle the broker's own state says why it did not start.
        let hosted = self.host();
        let ports = match self.usb.ports() {
            Ok(ports) => usb_like(ports),
            Err(error) => {
                let why = LostWhy::Other;
                self.report(GatewayState::Lost { why, error });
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
                return match hosted {
                    Ok(()) => Next::PortsChange(ports),
                    Err(_) => Next::After(BROKER_EVERY),
                };
            }
        };
        match hosted.and_then(|()| self.start(&dongle)) {
            Ok(bridge) => {
                self.busy = None;
                self.relay(bridge, dongle)
            }
            Err(why) => {
                let (state, next) = not_started(why, &dongle, ports);
                self.busy = matches!(state, GatewayState::Busy { .. }).then_some(dongle);
                self.report(state);
                next
            }
        }
    }

    /// See that the embedded broker runs.
    fn host(&mut self) -> Result<(), NotStarted> {
        if self.broker.is_none() {
            let with = self.settings.broker.clone();
            let broker = self.start_broker(&with, account(&with)?.as_ref())?;
            self.broker = Some((broker, with));
        }
        Ok(())
    }

    /// Tell the hub to read the broker, if it runs, as `started` has it, with the gateway on it or none.
    fn announce(&mut self, started: Arc<Settings>, gateway: bool) {
        let Some((broker, _)) = &self.broker else { return };
        self.announced = Some(started.prefix.clone());
        let _ = self.hub.send(HubMsg::BrokerReady {
            addr: broker.local,
            started,
            gateway,
        });
    }

    /// Start the gateway on `dongle`, its port claimed meanwhile, on the embedded broker.
    fn start(&mut self, dongle: &SeenDongle) -> Result<Bridge, NotStarted> {
        let settings = self.settings.clone();
        let Some((broker, _)) = &self.broker else {
            return Err(NotStarted::Other("the broker does not run".into()));
        };
        let config = BridgeConfig {
            port: None,
            prefix: settings.prefix.clone(),
            login: account(&settings.broker)?,
            broker: BrokerChoice::External(broker.server()),
            reset: settings.gateway.reset_on_attach,
            client_id: None,
            tables: Some(self.tables.clone()),
            // The broker is the app's own.
            home_assistant: true,
        };
        let claim = match self.ports.claim(&dongle.port, Action::StartGateway) {
            // The Devices page is only asking what the board runs.
            Err(held) if held.is_brief() => {
                self.report_starting(dongle);
                (self.ports).claim_within(&dongle.port, Action::StartGateway, WAIT_FOR_PORT)
            }
            claim => claim,
        };
        let claim = claim.map_err(|held| match held.action {
            Action::Flash(_) => NotStarted::Flashing,
            _ => NotStarted::Busy(format!("the app is using the Radio Dongle: {held}")),
        })?;
        self.report_starting(dongle);
        let bridge = self.usb.start(&dongle.port, config, &self.hub)?;
        // Before the claim ends: an open console would take the port for free.
        (self.ports).share(&dongle.usb_serial, bridge.consoles.clone());
        drop(claim);
        self.announce(settings, true);
        Ok(bridge)
    }

    fn start_broker(
        &self,
        settings: &BrokerSettings,
        login: Option<&Credentials>,
    ) -> Result<EmbeddedBroker, NotStarted> {
        let started = embedded(settings).start(login);
        let _ = self.hub.send(HubMsg::Broker(match &started {
            Ok(_) => BrokerState::Listening {
                addr: settings.bind.clone(),
                tls: !settings.tls_identity.trim().is_empty(),
                login: login.is_some(),
            },
            Err(e) => BrokerState::Error {
                message: e.to_string(),
            },
        }));
        Ok(started?)
    }

    /// End the embedded broker, if it runs: its clients are disconnected, and its port is free.
    fn stop_broker(&mut self) {
        self.let_go();
        if self.broker.take().is_some() {
            let _ = self.hub.send(HubMsg::Broker(BrokerState::Off));
        }
    }

    /// Tell the hub to read the broker no more.
    fn let_go(&mut self) {
        if self.announced.take().is_some() {
            let _ = self.hub.send(HubMsg::BrokerLeft);
        }
    }

    /// Not again at every try on a busy port, where the state would change twice a second.
    fn report_starting(&self, dongle: &SeenDongle) {
        if self.busy.as_ref() != Some(dongle) {
            self.report(starting(dongle));
        }
    }

    /// A line of the gateway's log. The log file keeps them too: the dongle's view of a pairing that
    /// did not join (a refusal, "already registered") and why a set waits are only here.
    fn log(&self, line: String) {
        tracing::info!(target: "tower_hub::dongle", "{line}");
        let _ = self.hub.send(HubMsg::GatewayLog(line));
    }

    /// Relay the running gateway's log lines and serial link until it ends: newer settings or the
    /// service's stop, or a crash of its engine.
    fn relay(&mut self, bridge: Bridge, mut dongle: SeenDongle) -> Next {
        let addr = topics::node_hex(bridge.addr);
        let running = |dongle: &SeenDongle| GatewayState::Running {
            port: dongle.port.clone(),
            usb_serial: dongle.usb_serial.clone(),
            addr: addr.clone(),
        };
        self.report(running(&dongle));
        // While the serial link is down: when the ports were last listed.
        let mut down: Option<Instant> = None;
        while !self.stopped() {
            if self.take_newer(Duration::ZERO) || self.ports.flashing(Some(&dongle.port)) {
                self.stop(bridge, &dongle);
                return Next::Now;
            }
            match bridge.events.recv_timeout(Duration::from_millis(200)) {
                Ok(Event::Log(line)) => self.log(line),
                Ok(Event::Set(news)) => self.log(news.to_string()),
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
                // Node state, radio samples, the MQTT mirror: the service reads the broker.
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) if bridge.is_alive() => {}
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => {
                    self.stop(bridge, &dongle);
                    // With what it retained, which only a running engine takes back.
                    self.stop_broker();
                    self.report(GatewayState::Lost {
                        why: LostWhy::Other,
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

    /// Stop the bridge that ran on `dongle` and take its network off the broker, which another one may run
    /// on next. The hub hears it after the bridge's last messages.
    fn stop(&mut self, bridge: Bridge, dongle: &SeenDongle) {
        let again = self.usb.simulated() || self.settings.gateway.choice() == Some(&dongle.usb_serial);
        if again {
            bridge.stop_for_the_next();
        } else {
            bridge.stop_and_clear();
        }
        self.let_go();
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
    /// The app flashes the dongle.
    Flashing,
    /// Another program, or another action of the app, has the port.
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
            StartError::Config(e) => Self::Settings(e.to_string()),
            // `tower gateway`, `tower console`, a terminal.
            StartError::Port(e) if e.kind == OpenErrorKind::Busy => Self::Busy(e.to_string()),
            StartError::Broker(e) => Self::Broker(e.to_string()),
            StartError::Port(_) | StartError::Pick(_) | StartError::Thread(_) => Self::Other(e.to_string()),
        }
    }
}

/// The state after a start on `dongle` that failed, and when to try again (pure). `ports` are those
/// the round saw.
fn not_started(why: NotStarted, dongle: &SeenDongle, ports: Vec<Port>) -> (GatewayState, Next) {
    let port = Some(dongle.port.clone());
    let lost = |why, error| GatewayState::Lost { why, error };
    match why {
        NotStarted::Refused(refusal) => {
            let (why, reason) = refused_because(&refusal, &dongle.usb_serial);
            (
                GatewayState::Refused { port, why, reason },
                Next::PortsChange(ports),
            )
        }
        NotStarted::Flashing => {
            let (port, usb_serial) = (dongle.port.clone(), dongle.usb_serial.clone());
            (
                GatewayState::Flashing { port, usb_serial },
                Next::After(BUSY_EVERY),
            )
        }
        NotStarted::Busy(error) => (GatewayState::Busy { port, error }, Next::After(BUSY_EVERY)),
        NotStarted::Settings(error) => (lost(LostWhy::Settings, error), Next::Settings),
        NotStarted::Broker(error) => (lost(LostWhy::Broker, error), Next::After(BROKER_EVERY)),
        NotStarted::Other(error) => (lost(LostWhy::Other, error), Next::After(LOST_EVERY)),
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
        why: RefusedWhy::SameNumber,
        reason: crate::devices::DeviceError::SameNumber.to_string(),
    }
}

/// The ports a board can be on: the others (Bluetooth) come and go without meaning.
fn usb_like(ports: Vec<Port>) -> Vec<Port> {
    ports.into_iter().filter(Port::usb_like).collect()
}

/// A refusal in the app's words. Only a board known for a Radio Dongle is one to flash: on another, the
/// gateway's firmware could overwrite a node.
fn refused_because(refusal: &Refusal, usb_serial: &str) -> (RefusedWhy, String) {
    match refusal {
        Refusal::WrongFirmware { port, firmware, .. } => {
            let firmware = sanitize_line(firmware);
            match Board::from_usb_serial(usb_serial) {
                Some(Board::RadioDongle) => (
                    RefusedWhy::OtherFirmware,
                    format!(
                        "{port} is a Radio Dongle running \"{firmware}\", not the gateway firmware: flash \
                         radio_gateway onto it"
                    ),
                ),
                _ => (
                    RefusedWhy::OtherBoard,
                    format!("{port} runs \"{firmware}\", not the gateway firmware"),
                ),
            }
        }
        Refusal::ProtocolMismatch { .. } => (RefusedWhy::Mismatch, refusal.to_string()),
        Refusal::DeviceTimeout { .. } => (RefusedWhy::Silent, refusal.to_string()),
        Refusal::ProbeRefused { .. } | Refusal::ProbeUnreadable { .. } | Refusal::LinkFailed { .. } => {
            (RefusedWhy::NoAnswer, refusal.to_string())
        }
    }
}

#[cfg(test)]
mod tests;
