//! The local gateway's supervisor (local mode): finds the Radio Dongle, starts the bridge with
//! the embedded broker (`tower_mqtt::bridge`), and reports what the broker cannot carry: the
//! search, the start, a refusal, the device's log lines, the serial link. Everything else the
//! service reads from the broker, as any client would.
//!
//! The policy, by outcome of a start:
//!
//! - no Radio Dongle (or several, and the settings name none): `Searching`, look again every
//!   3 s (only a Radio Dongle is looked for: a Core Module is a node);
//! - a refusal (other firmware, another schema, a mute device): `Refused`, try again only when
//!   the USB serial ports change (a re-flashed dongle comes back as a new device), so a node on
//!   the cable is not probed over and over;
//! - the port is open elsewhere: `Busy`, try again every 3 s;
//! - the settings are wrong (prefix, login, broker policy, TLS file): `Lost`, and no retry
//!   until they change;
//! - anything else (the broker's port taken, a thread): `Lost`, try again every 10 s.
//!
//! The supervisor starts one gateway at most and keeps it until the service stops, which ends it
//! (its [`Bridge`] is dropped): a crashed engine stays `Lost`. Until it has
//! started one, newer settings reach it through its [`Retune`] and apply at its next try, at
//! once when it waits (a new `gateway.port` ends a search or a refusal; remote mode ends it).
//! Settings handed over during a try are kept for the next: a try on a board that is not a
//! gateway (a Core Module named as `gateway.port`) must not swallow the port that corrects it.
//!
//! The hub thread starts the supervisor and its end ends it: the supervisor holds a sender to
//! the hub thread, the service's stop flag (set when the hub thread ends) and the ports the app
//! claims, never the service's state.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tower_host::port::{Board, OpenErrorKind, Port, enumerate, usb_ports};
use tower_host::term::sanitize_line;
use tower_mqtt::bridge::{Bridge, BridgeConfig, BrokerChoice, StartError};
use tower_mqtt::broker::Embedded;
use tower_mqtt::config::Identity;
use tower_mqtt::engine::Event;
use tower_mqtt::probe::Refusal;
use tower_mqtt::topics;

use crate::msg::HubMsg;
use crate::ports::Ports;
use crate::scenario::Scenario;
use crate::settings::{GatewayMode, Settings, login};
use crate::simulate::{self, FakeDongle};
use crate::state::{BrokerState, GatewayState, SeenDongle};

const SEARCH_EVERY: Duration = Duration::from_secs(3);
const BUSY_EVERY: Duration = Duration::from_secs(3);
const LOST_EVERY: Duration = Duration::from_secs(10);
/// How often the USB ports are listed while a refusal stands.
const PORTS_EVERY: Duration = Duration::from_secs(2);

/// Start the supervisor thread. The hub hands it newer settings through the [`Retune`] returned.
pub(crate) fn spawn(
    settings: Arc<Settings>,
    simulated: Option<Scenario>,
    hub: Sender<HubMsg>,
    stop: Arc<AtomicBool>,
    ports: Arc<Ports>,
    tables: Option<PathBuf>,
) -> std::io::Result<Arc<Retune>> {
    let retune = Arc::new(Retune::default());
    let supervisor = Supervisor {
        hub,
        stop,
        ports,
        retune: retune.clone(),
        tables,
    };
    std::thread::Builder::new()
        .name("hub-supervisor".into())
        .spawn(move || supervisor.run(settings, simulated))?;
    Ok(retune)
}

/// Newer settings for a supervisor whose gateway has not started: it takes them on at its next
/// try, at once if it is waiting, right after the one under way otherwise. From the gateway's
/// start on, the settings it runs with stay until the service's
/// next start; a try under way that starts the gateway keeps its own too (it says so in the log).
#[derive(Default)]
pub(crate) struct Retune(Mutex<Slot>);

#[derive(Default)]
struct Slot {
    next: Option<Arc<Settings>>,
    trying: bool,
    started: bool,
}

impl Retune {
    /// Hand `settings` over: whether they are taken (no gateway started). Remote mode is refused
    /// during a try, which may start a local gateway that the hub then has.
    pub(crate) fn offer(&self, settings: Arc<Settings>) -> bool {
        let mut slot = self.slot();
        if slot.started || (slot.trying && settings.gateway.mode != GatewayMode::Local) {
            return false;
        }
        slot.next = Some(settings);
        true
    }

    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A try begins, with the settings handed over since the last, if any.
    fn begin(&self) -> Option<Arc<Settings>> {
        let mut slot = self.slot();
        slot.trying = true;
        slot.next.take()
    }

    /// The try did not start a gateway.
    fn end(&self) {
        self.slot().trying = false;
    }

    /// The gateway started: it keeps its settings. Whether newer ones came during the try that
    /// started it (dropped: they apply at the service's next start).
    fn started(&self) -> bool {
        let mut slot = self.slot();
        slot.started = true;
        slot.next.take().is_some()
    }

    fn pending(&self) -> bool {
        self.slot().next.is_some()
    }
}

/// Where the local gateway runs, as [`find_dongle`] decides.
#[derive(Debug, PartialEq)]
enum Found {
    Port(String),
    /// No port to try: why, and the Radio Dongles there are (several, which the settings must
    /// choose between).
    Nothing {
        reason: String,
        dongles: Vec<SeenDongle>,
    },
}

/// The gateway's port (pure): the one the settings name, else the one Radio Dongle among the
/// ports; a single USB serial port of no known board is tried too (a dongle whose bridge
/// predates the serial numbers). Never a Core Module: it is a node.
fn find_dongle(named: Option<&str>, ports: &[Port]) -> Found {
    if let Some(port) = named {
        return Found::Port(port.to_string());
    }
    let dongles: Vec<&Port> = ports
        .iter()
        .filter(|p| p.board() == Some(Board::RadioDongle))
        .collect();
    match dongles[..] {
        [only] => return Found::Port(only.name.clone()),
        [] => {}
        _ => {
            let names: Vec<&str> = dongles.iter().map(|p| p.name.as_str()).collect();
            return Found::Nothing {
                reason: format!(
                    "{} Radio Dongles on USB and gateway.port is \"auto\": set gateway.port to one \
                     of them ({})",
                    dongles.len(),
                    names.join(", ")
                ),
                dongles: dongles
                    .iter()
                    .map(|p| SeenDongle {
                        port: p.name.clone(),
                        usb_serial: p.usb_serial.clone(),
                    })
                    .collect(),
            };
        }
    }
    let unknown: Vec<&Port> = ports
        .iter()
        .filter(|p| p.usb_like() && p.board().is_none())
        .collect();
    if let [only] = unknown[..] {
        return Found::Port(only.name.clone());
    }
    let cores = ports
        .iter()
        .filter(|p| p.board() == Some(Board::CoreModule))
        .count();
    Found::Nothing {
        reason: match cores {
            0 => "no Radio Dongle on USB: plug one in".to_string(),
            n => format!(
                "no Radio Dongle on USB (only {n} Core Module{}, which {} a node): plug one in",
                if n == 1 { "" } else { "s" },
                if n == 1 { "is" } else { "are each" }
            ),
        },
        dongles: Vec::new(),
    }
}

/// The gateway's configuration from the settings (local mode), and the data folder's `tables`; or
/// what is wrong with the settings (half a login, which only a file edited by hand can hold).
pub(crate) fn gateway_config(settings: &Settings, tables: Option<PathBuf>) -> Result<BridgeConfig, String> {
    let broker = &settings.broker;
    let identity = broker.tls_identity.trim();
    Ok(BridgeConfig {
        port: settings.gateway.port_choice().map(str::to_string),
        prefix: settings.prefix.clone(),
        login: login(&broker.username, &broker.password, "broker")?,
        broker: BrokerChoice::Embedded(Embedded {
            // `check()` refused an unparsable bind before it was saved; a hand-edited file
            // falls back to the default address.
            listen: broker.bind.trim().parse().ok(),
            identity: (!identity.is_empty()).then(|| Identity {
                path: identity.into(),
                password: broker.tls_identity_password.clone(),
            }),
            allow_plaintext: broker.allow_plaintext,
        }),
        reset: settings.gateway.reset_on_attach,
        client_id: None,
        tables,
    })
}

struct Supervisor {
    hub: Sender<HubMsg>,
    stop: Arc<AtomicBool>,
    /// The ports the app is flashing or pairing on (kept off), and the nudge after a flash.
    ports: Arc<Ports>,
    retune: Arc<Retune>,
    /// Where the gateway keeps the property tables of nodes that described themselves.
    tables: Option<PathBuf>,
}

/// What to do after a failed start.
enum Next {
    After(Duration),
    PortsChange,
    Never,
}

impl Supervisor {
    fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    fn gateway(&self, state: GatewayState) {
        let _ = self.hub.send(HubMsg::Gateway(state));
    }

    /// A line of the gateway's log. The log file keeps them too: the dongle's view of a pairing that
    /// did not join (a refusal, "already registered") and why a set waits are only here.
    fn log(&self, line: String) {
        tracing::info!(target: "tower_hub::dongle", "{line}");
        let _ = self.hub.send(HubMsg::GatewayLog(line));
    }

    fn run(self, mut settings: Arc<Settings>, simulated: Option<Scenario>) {
        while !self.stopped() {
            if let Some(newer) = self.retune.begin() {
                settings = newer;
            }
            if settings.gateway.mode != GatewayMode::Local {
                // The hub switched to remote mode before a gateway started here.
                return;
            }
            match self.attempt(&settings, simulated.as_ref()) {
                Some(next) => {
                    self.retune.end();
                    self.wait(next);
                }
                None => return,
            }
        }
    }

    /// One try at starting the gateway with `settings`: `None` once it ran (and ended), else what
    /// to wait for before the next.
    fn attempt(&self, settings: &Arc<Settings>, simulated: Option<&Scenario>) -> Option<Next> {
        let lost = |error: String| self.gateway(GatewayState::Lost { error });
        let config = match gateway_config(settings, self.tables.clone()) {
            Ok(config) => config,
            Err(wrong) => {
                lost(wrong);
                return Some(Next::Never);
            }
        };
        let (port, started) = match simulated {
            Some(scenario) => {
                let port = simulate::PORT.to_string();
                self.gateway(GatewayState::Starting { port: port.clone() });
                let (sim, commands) = std::sync::mpsc::channel();
                let _ = self.hub.send(HubMsg::SimReady(sim));
                let device = Box::new(FakeDongle::new(scenario, commands));
                let info = simulate::device_info(scenario);
                let started = Bridge::start_on(&config, port.clone(), device, info);
                (port, started)
            }
            None => {
                let found = match enumerate() {
                    Ok(ports) => find_dongle(config.port.as_deref(), &ports),
                    Err(e) => Found::Nothing {
                        reason: e.to_string(),
                        dongles: Vec::new(),
                    },
                };
                let port = match found {
                    Found::Port(port) => port,
                    Found::Nothing { reason, dongles } => {
                        self.gateway(GatewayState::Searching { reason, dongles });
                        return Some(Next::After(SEARCH_EVERY));
                    }
                };
                // What holds it: a flash, or only the Devices page asking what the board runs.
                if let Some(held) = self.ports.held(&port) {
                    self.gateway(GatewayState::Busy {
                        port: Some(port),
                        error: format!("the app is using the Radio Dongle: {held}"),
                    });
                    return Some(Next::After(BUSY_EVERY));
                }
                if config.port.is_none() {
                    tracing::info!("using the Radio Dongle on {port} (gateway.port is \"auto\")");
                }
                self.gateway(GatewayState::Starting { port: port.clone() });
                let config = BridgeConfig {
                    port: Some(port.clone()),
                    ..config
                };
                (port, Bridge::start(&config))
            }
        };
        Some(match started {
            Ok(bridge) => {
                if self.retune.started() {
                    tracing::warn!(
                        "the gateway settings changed while the gateway was starting on {port}: it \
                         runs with the earlier ones until the app's next start"
                    );
                }
                let _ = self.hub.send(HubMsg::Broker(BrokerState::Listening {
                    addr: settings.broker.bind.clone(),
                    tls: !settings.broker.tls_identity.trim().is_empty(),
                    login: !settings.broker.username.trim().is_empty(),
                }));
                if let Some(addr) = bridge.broker_addr() {
                    let _ = self.hub.send(HubMsg::BrokerReady {
                        addr,
                        started: settings.clone(),
                    });
                }
                self.pump(bridge);
                return None;
            }
            Err(StartError::Refused(refusal)) => {
                let port = refusal.port().to_string();
                let board = enumerate()
                    .ok()
                    .and_then(|ports| ports.into_iter().find(|p| p.name == port))
                    .and_then(|p| p.board());
                self.gateway(GatewayState::Refused {
                    port: Some(port),
                    reason: refused_because(&refusal, board),
                });
                Next::PortsChange
            }
            Err(StartError::Config(e)) => {
                lost(e.to_string());
                Next::Never
            }
            // Another program has it: `tower gateway`, `tower console`, a terminal.
            Err(StartError::Port(e)) if e.kind == OpenErrorKind::Busy => {
                self.gateway(GatewayState::Busy {
                    port: Some(port),
                    error: e.to_string(),
                });
                Next::After(BUSY_EVERY)
            }
            Err(StartError::Broker(e)) => {
                let message = e.to_string();
                let _ = self.hub.send(HubMsg::Broker(BrokerState::Error {
                    message: message.clone(),
                }));
                lost(message);
                Next::After(LOST_EVERY)
            }
            Err(e @ (StartError::Port(_) | StartError::Pick(_) | StartError::Thread(_))) => {
                lost(e.to_string());
                Next::After(LOST_EVERY)
            }
        })
    }

    /// Wait for the next attempt, or the stop.
    fn wait(&self, next: Next) {
        let ports = matches!(next, Next::PortsChange).then(|| usb_ports().unwrap_or_default());
        let until = match next {
            Next::After(d) => Some(Instant::now() + d),
            Next::PortsChange | Next::Never => None,
        };
        let mut listed = Instant::now();
        while !self.stopped() {
            std::thread::sleep(Duration::from_millis(100));
            if until.is_some_and(|t| Instant::now() >= t) || self.ports.take_nudge() || self.retune.pending()
            {
                return;
            }
            if let Some(before) = &ports
                && listed.elapsed() >= PORTS_EVERY
            {
                listed = Instant::now();
                if usb_ports().unwrap_or_default() != *before {
                    return;
                }
            }
        }
    }

    /// Relay the running gateway's log lines and serial link until the stop, which ends it with this
    /// call, or its own end.
    fn pump(&self, bridge: Bridge) {
        let mut port = bridge.port.clone();
        let addr = topics::node_hex(bridge.addr);
        let running = |port: &str, serial_up| GatewayState::Running {
            port: port.to_string(),
            addr: addr.clone(),
            serial_up,
        };
        self.gateway(running(&port, true));
        let mut serial_up = true;
        while !self.stopped() {
            match bridge.events.recv_timeout(Duration::from_millis(200)) {
                Ok(Event::Log(line)) => self.log(line),
                Ok(Event::Set(news)) => self.log(news.to_string()),
                Ok(Event::Link { serial_up: up, .. }) if up != serial_up => {
                    serial_up = up;
                    self.gateway(running(&port, up));
                }
                // The dongle came back in another USB socket: the app's state names its port, so
                // the Devices page marks it and an action there is refused as the gateway's.
                Ok(Event::SerialPort(moved)) => {
                    port = moved;
                    self.gateway(running(&port, serial_up));
                }
                // Node state, radio samples, the MQTT mirror: the service reads the broker.
                Ok(_) => {}
                Err(RecvTimeoutError::Timeout) if bridge.is_alive() => {}
                Err(_) => {
                    self.gateway(GatewayState::Lost {
                        error: "the gateway's engine stopped".into(),
                    });
                    return;
                }
            }
        }
    }
}

/// A refusal in the app's words. Other firmware is told apart by the board: on a Core Module
/// the remedy is another port, never the gateway's firmware on it (an agent following the
/// CLI's "flash radio_gateway" would overwrite a node); only a Radio Dongle is flashed.
fn refused_because(refusal: &Refusal, board: Option<Board>) -> String {
    let Refusal::WrongFirmware { port, firmware, .. } = refusal else {
        return refusal.to_string();
    };
    let firmware = sanitize_line(firmware);
    match board {
        Some(Board::RadioDongle) => format!(
            "{port} is a Radio Dongle running \"{firmware}\", not the gateway firmware: flash \
             radio_gateway onto it"
        ),
        Some(Board::CoreModule) => format!(
            "{port} is a Core Module running \"{firmware}\", a node; the gateway runs on a Radio \
             Dongle: set gateway.port to a Radio Dongle's port or to \"auto\""
        ),
        None => format!(
            "{port} runs \"{firmware}\", not the gateway firmware; the gateway is radio_gateway on a \
             Radio Dongle: set gateway.port to a Radio Dongle's port or to \"auto\""
        ),
    }
}

#[cfg(test)]
mod tests {
    use tower_mqtt::probe::Wanted;

    use super::*;

    #[test]
    fn the_settings_make_the_gateway_config() {
        let mut settings = Settings::default();
        let config = gateway_config(&settings, None).unwrap();
        assert_eq!(config.port, None, "auto picks the dongle");
        assert_eq!(config.login, None);
        let BrokerChoice::Embedded(broker) = config.broker else {
            panic!("local mode hosts the broker");
        };
        assert_eq!(broker.listen, Some("127.0.0.1:1883".parse().unwrap()));
        assert!(broker.identity.is_none());

        settings.gateway.port = "/dev/ttyUSB3".into();
        settings.broker.username = "tower".into();
        settings.broker.password = "secret".into();
        settings.broker.tls_identity = "/etc/tower/broker.p12".into();
        let config = gateway_config(&settings, None).unwrap();
        assert_eq!(config.port.as_deref(), Some("/dev/ttyUSB3"));
        let login = config.login.unwrap();
        assert_eq!(
            (login.user.as_str(), login.password.as_str()),
            ("tower", "secret")
        );
        let BrokerChoice::Embedded(broker) = config.broker else {
            panic!("local mode hosts the broker");
        };
        assert_eq!(
            broker.identity.unwrap().path,
            std::path::Path::new("/etc/tower/broker.p12")
        );

        // Half a login, in a file edited by hand, is an error and not an open broker.
        settings.broker.password.clear();
        assert!(gateway_config(&settings, None).unwrap_err().contains("password"));
    }

    #[test]
    fn a_refusal_never_advises_the_gateway_firmware_on_a_core_module() {
        let node = |port: &str| Refusal::WrongFirmware {
            port: port.into(),
            firmware: "radio_button".into(),
            wanted: Wanted::Gateway,
        };
        let on_core = refused_because(&node("/dev/cu.usbserial-14130"), Some(Board::CoreModule));
        assert_eq!(
            on_core,
            "/dev/cu.usbserial-14130 is a Core Module running \"radio_button\", a node; the gateway \
             runs on a Radio Dongle: set gateway.port to a Radio Dongle's port or to \"auto\""
        );
        let on_dongle = refused_because(&node("/dev/cu.usbserial-14120"), Some(Board::RadioDongle));
        assert_eq!(
            on_dongle,
            "/dev/cu.usbserial-14120 is a Radio Dongle running \"radio_button\", not the gateway \
             firmware: flash radio_gateway onto it"
        );
        let unknown = refused_because(&node("/dev/ttyACM0"), None);
        assert!(!unknown.contains("flash"), "{unknown}");
        for reason in [on_core, on_dongle, unknown] {
            assert!(
                !reason.contains("apps/"),
                "no repository path in the app: {reason}"
            );
        }
        // The other refusals keep the bridge's words.
        let mute = Refusal::DeviceTimeout {
            port: "/dev/ttyACM0".into(),
        };
        assert_eq!(refused_because(&mute, None), mute.to_string());
    }

    fn usb(name: &str, serial: Option<&str>) -> Port {
        Port {
            name: name.into(),
            usb: true,
            usb_serial: serial.map(String::from),
            usb_id: Some((0x0403, 0x6015)),
        }
    }

    #[test]
    fn the_gateway_is_only_ever_looked_for_on_a_radio_dongle() {
        let core = usb("/dev/cu.usbserial-14130", Some("hio-core-module-2416969388"));
        let dongle = usb("/dev/cu.usbserial-14330", Some("bc-usb-dongle-r1.0-8cf56936bcb1"));
        let other_dongle = usb("/dev/cu.usbserial-14120", Some("bc-usb-dongle-r1.0-0e4951c19b97"));
        let plain = usb("/dev/ttyUSB0", Some("A50285BI"));
        let port = |p: &Port| Found::Port(p.name.clone());

        // The settings' port, whatever is there.
        assert_eq!(
            find_dongle(Some("/dev/ttyS9"), &[]),
            Found::Port("/dev/ttyS9".into())
        );
        // The one dongle, next to Core Modules and other ports.
        assert_eq!(
            find_dongle(None, &[core.clone(), dongle.clone(), plain.clone()]),
            port(&dongle)
        );
        // A lone port of no known board may be an older dongle; a lone Core Module never is.
        assert_eq!(find_dongle(None, &[plain.clone(), core.clone()]), port(&plain));
        let Found::Nothing { reason, dongles } = find_dongle(None, std::slice::from_ref(&core)) else {
            panic!("a Core Module is not the gateway");
        };
        assert_eq!(
            reason,
            "no Radio Dongle on USB (only 1 Core Module, which is a node): plug one in"
        );
        assert!(dongles.is_empty());
        assert_eq!(
            find_dongle(None, &[]),
            Found::Nothing {
                reason: "no Radio Dongle on USB: plug one in".into(),
                dongles: Vec::new()
            }
        );

        // Two dongles: the settings choose, and the answer lists only the dongles.
        let Found::Nothing { reason, dongles } = find_dongle(None, &[core, dongle, other_dongle]) else {
            panic!("two dongles are a choice for the settings");
        };
        assert_eq!(
            reason,
            "2 Radio Dongles on USB and gateway.port is \"auto\": set gateway.port to one of them \
             (/dev/cu.usbserial-14330, /dev/cu.usbserial-14120)"
        );
        assert!(!reason.contains("-d/--device"), "no CLI advice in the app");
        assert_eq!(
            dongles,
            [
                SeenDongle {
                    port: "/dev/cu.usbserial-14330".into(),
                    usb_serial: Some("bc-usb-dongle-r1.0-8cf56936bcb1".into()),
                },
                SeenDongle {
                    port: "/dev/cu.usbserial-14120".into(),
                    usb_serial: Some("bc-usb-dongle-r1.0-0e4951c19b97".into()),
                },
            ]
        );
    }

    #[test]
    fn newer_settings_reach_a_supervisor_only_before_its_gateway_started() {
        let retune = Retune::default();
        let settings = Arc::new(Settings::default());
        // Waiting between tries: taken at the next.
        assert!(retune.offer(settings.clone()));
        assert!(retune.pending());
        assert!(retune.begin().is_some());
        // During a try (a Core Module named as the port, refused): kept for the next one.
        assert!(retune.offer(settings.clone()));
        retune.end();
        assert!(retune.pending(), "the try that failed did not swallow them");
        assert!(retune.begin().is_some());
        // Remote mode during a try, which may start a local gateway: refused.
        let mut remote = Settings::default();
        remote.gateway.mode = GatewayMode::Remote;
        assert!(!retune.offer(Arc::new(remote)));
        // A try that starts the gateway keeps its own settings and says newer ones came.
        assert!(retune.offer(settings.clone()));
        assert!(retune.started(), "newer settings came during the try");
        retune.end();
        assert!(
            !retune.offer(settings.clone()),
            "a started gateway keeps its settings"
        );
        assert!(!Retune::default().started(), "none came");
    }
}
