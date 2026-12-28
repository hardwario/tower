//! The local gateway's supervisor (local mode): finds the Radio Dongle, starts the bridge with
//! the embedded broker (`tower_mqtt::Gateway`), and reports what the broker cannot carry: the
//! search, the start, a refusal, the device's log lines, the serial link. Everything else the
//! service reads from the broker, as any client would.
//!
//! The policy, by outcome of a start:
//!
//! - no Radio Dongle (or several, none of them the one used last, `gateway.dongle`): `Searching`,
//!   look again every 3 s (only a Radio Dongle is looked for: a Core Module is a node; the
//!   choice is `tower_host::port::choose_dongle`);
//! - a refusal (other firmware, another schema, a mute device): `Refused`, try again only when
//!   the USB serial ports change (a re-flashed dongle comes back as a new device), so a node on
//!   the cable is not probed over and over;
//! - the port is open elsewhere: `Busy`, try again every 3 s;
//! - the settings are wrong (prefix, login, broker policy, TLS file): `Lost`, and no retry
//!   until they change;
//! - anything else (the broker's port taken, a thread): `Lost`, try again every 10 s.
//!
//! A started gateway cannot be stopped (its threads end with the process, rumqttd has no
//! shutdown), so the supervisor starts one at most: a crashed engine stays `Lost`. Until it has
//! started one, newer settings reach it through its [`Retune`] and apply at its next try, at
//! once when it waits (a new `gateway.port` ends a search or a refusal; remote mode ends it).
//! Settings handed over during a try are kept for the next: a try on a board that is not a
//! gateway (a Core Module named as `gateway.port`) must not swallow the port that corrects it.
//!
//! The hub thread starts the supervisor and its end ends it: the supervisor holds a sender to
//! the hub thread, the service's stop flag (set when the hub thread ends) and the ports the app
//! claims, never the service's state.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tower_host::port::{Board, Chosen, NoDongle, Picked, enumerate, pick_dongle, usb_ports};
use tower_host::term::sanitize_line;
use tower_mqtt::engine::Event;
use tower_mqtt::gateway::{Gateway, GatewayConfig, Link, Refusal, StartError};
use tower_mqtt::topics;

use crate::msg::HubMsg;
use crate::ports::{Action, Ports, Refused};
use crate::scenario::Scenario;
use crate::settings::{GatewayMode, Settings};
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
) -> std::io::Result<Arc<Retune>> {
    let retune = Arc::new(Retune::default());
    let supervisor = Supervisor {
        hub,
        stop,
        ports,
        retune: retune.clone(),
    };
    std::thread::Builder::new()
        .name("hub-supervisor".into())
        .spawn(move || supervisor.run(settings, simulated))?;
    Ok(retune)
}

/// Newer settings for a supervisor whose gateway has not started: it takes them on at its next
/// try, at once if it is waiting, right after the one under way otherwise. A started gateway
/// cannot be stopped, so from its start on the settings it runs with stay until the service's
/// next start; a try under way that starts the gateway keeps its own too (it says so in the log).
#[derive(Default)]
pub(crate) struct Retune(Mutex<Slot>);

#[derive(Default)]
struct Slot {
    next: Option<Arc<Settings>>,
    trying: bool,
    started: bool,
}

/// What became of settings handed to the supervisor ([`Retune::offer`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Offer {
    /// Taken: the next try uses them.
    Taken,
    /// Refused: a gateway started, and keeps the settings it started with until the app's next
    /// start (the hub may not have heard of the start yet).
    Started,
    /// Refused: remote mode during a try, which may start a local gateway the hub could no
    /// longer stop. The supervisor searches on with the settings it had.
    Trying,
}

impl Retune {
    /// Hand `settings` over: taken while no gateway started, except remote mode during a try.
    pub(crate) fn offer(&self, settings: Arc<Settings>) -> Offer {
        let mut slot = self.slot();
        if slot.started {
            return Offer::Started;
        }
        if slot.trying && settings.gateway.mode != GatewayMode::Local {
            return Offer::Trying;
        }
        slot.next = Some(settings);
        Offer::Taken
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

    /// A supervisor in the middle of a try, for the hub's tests.
    #[cfg(test)]
    pub(crate) fn trying() -> Self {
        let retune = Self::default();
        retune.begin();
        retune
    }

    /// A supervisor whose gateway started, for the hub's tests.
    #[cfg(test)]
    pub(crate) fn after_start() -> Self {
        let retune = Self::default();
        retune.started();
        retune
    }
}

/// The search's state when [`pick_dongle`] chose no port: its reason, and the dongles the
/// settings can choose between.
fn searching(none: &NoDongle) -> GatewayState {
    GatewayState::Searching {
        reason: none.to_string(),
        dongles: none
            .candidates()
            .iter()
            .map(|p| SeenDongle {
                port: p.name.clone(),
                usb_serial: p.usb_serial.clone(),
            })
            .collect(),
    }
}

/// The USB serial number to remember as `gateway.dongle` once a gateway runs on a dongle with
/// `usb_serial` (as its bridge follows it), `chosen` so, while `remembered` is the one remembered
/// (`""` for none): the first one, and one the settings named by its port; never a substitute
/// taken while the one remembered is absent, a dongle without a serial number, nor the simulated
/// one (`chosen` none), nor one with blanks around it (the settings keep it trimmed, so it would
/// never match again). Decided once per start, against the settings the gateway started with.
fn to_remember(remembered: &str, chosen: Option<Chosen>, usb_serial: Option<&str>) -> Option<String> {
    let serial = usb_serial.filter(|s| !s.is_empty() && s.trim() == *s)?;
    let chosen = chosen?;
    let named = match chosen {
        Chosen::Configured => true,
        Chosen::Remembered | Chosen::Substitute | Chosen::Only => false,
    };
    (serial != remembered && (remembered.is_empty() || named)).then(|| serial.to_string())
}

/// The log's line for a dongle the settings did not name.
fn using(picked: &Picked) -> Option<String> {
    let Picked {
        port,
        usb_serial,
        chosen,
    } = picked;
    let serial = usb_serial.as_deref().unwrap_or("no USB serial number");
    match chosen {
        Chosen::Configured => None,
        Chosen::Remembered => Some(format!(
            "using the Radio Dongle chosen for the gateway ({serial}) on {port}"
        )),
        Chosen::Substitute => Some(format!(
            "using the Radio Dongle {serial} on {port}: the one chosen for the gateway is not plugged in"
        )),
        Chosen::Only => Some(format!("using the Radio Dongle {serial} on {port}, the only one")),
    }
}

/// The gateway's configuration from the settings (local mode).
pub(crate) fn gateway_config(settings: &Settings) -> GatewayConfig {
    let broker = &settings.broker;
    let some = |s: &str| (!s.is_empty()).then(|| s.to_string());
    GatewayConfig {
        port: settings.gateway.port_choice().map(str::to_string),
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
        client_id: None,
    }
}

struct Supervisor {
    hub: Sender<HubMsg>,
    stop: Arc<AtomicBool>,
    /// The ports the app is working on (kept off), the claim of the one the gateway starts on,
    /// and the nudge after a flash.
    ports: Arc<Ports>,
    retune: Arc<Retune>,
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
        let config = gateway_config(settings);
        // The real dongle's port, claimed until the start ended (the gateway's state then
        // marks it as its own).
        let mut claim = None;
        // The port, the dongle as chosen (none in the simulation), the start.
        let (port, picked, started) = match simulated {
            Some(scenario) => {
                let port = simulate::PORT.to_string();
                self.gateway(GatewayState::Starting {
                    port: port.clone(),
                    usb_serial: None,
                    chosen: None,
                });
                let (sim, commands) = std::sync::mpsc::channel();
                let _ = self.hub.send(HubMsg::SimReady(sim));
                let device = Box::new(FakeDongle::new(scenario, commands));
                let info = simulate::device_info(scenario);
                let started = Gateway::start_on(config.clone(), port.clone(), device, info);
                (port, None, started)
            }
            None => {
                let picked = match pick_dongle(config.port.as_deref(), settings.gateway.dongle_choice()) {
                    Ok(picked) => picked,
                    Err(none) => {
                        self.gateway(searching(&none));
                        return Some(Next::After(SEARCH_EVERY));
                    }
                };
                let port = picked.port.clone();
                // Claimed for the start, not checked before it: an action that began in between
                // would open the port with the gateway (issue #33). What holds it: a flash, or
                // only the Devices page asking what the board runs.
                claim = match self.ports.claim(&port, "starting the gateway", Action::Gateway) {
                    Ok(claim) => Some(claim),
                    Err(Refused::Held(held)) => {
                        let held = held.what;
                        self.gateway(GatewayState::Busy {
                            port: Some(port),
                            error: format!("the app is using the Radio Dongle: {held}"),
                        });
                        return Some(Next::After(BUSY_EVERY));
                    }
                    // The service is about to stop (a restart): no new start.
                    Err(Refused::Closed) => return Some(Next::After(BUSY_EVERY)),
                };
                if let Some(line) = using(&picked) {
                    tracing::info!("{line}");
                }
                self.gateway(GatewayState::Starting {
                    port: port.clone(),
                    usb_serial: picked.usb_serial.clone(),
                    chosen: Some(picked.chosen),
                });
                let config = GatewayConfig {
                    port: Some(port.clone()),
                    ..config
                };
                (port, Some(picked), Gateway::start(config))
            }
        };
        drop(claim);
        Some(match started {
            Ok(gateway) => {
                if self.retune.started() {
                    tracing::warn!(
                        "the gateway settings changed while the gateway was starting on {port}: it \
                         runs with the earlier ones until the app's next start"
                    );
                }
                let _ = self.hub.send(HubMsg::Broker(BrokerState::Listening {
                    addr: settings.broker.bind.clone(),
                    tls: !settings.broker.tls_identity.is_empty(),
                    login: !settings.broker.username.trim().is_empty(),
                }));
                if let Some(addr) = gateway.broker_addr() {
                    let _ = self.hub.send(HubMsg::BrokerReady {
                        addr,
                        started: settings.clone(),
                    });
                }
                let chosen = picked.map(|p| p.chosen);
                let usb_serial = gateway.usb_serial.as_deref();
                if let Some(serial) = to_remember(&settings.gateway.dongle, chosen, usb_serial) {
                    let _ = self.hub.send(HubMsg::Remember {
                        serial,
                        started: settings.clone(),
                    });
                }
                self.pump(gateway, chosen);
                return None;
            }
            Err(StartError::Refused(refusal)) => {
                let port = match &refusal {
                    Refusal::WrongFirmware { port, .. }
                    | Refusal::ProbeRefused { port, .. }
                    | Refusal::ProtocolMismatch { port, .. }
                    | Refusal::DeviceTimeout { port }
                    | Refusal::LinkFailed { port, .. } => port.clone(),
                };
                let board = enumerate("listing serial ports")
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
                self.gateway(GatewayState::Lost {
                    error: format!("{e:#}"),
                });
                Next::Never
            }
            Err(StartError::Io(e)) => {
                let error = format!("{e:#}");
                if error.contains("embedded MQTT broker") {
                    let _ = self.hub.send(HubMsg::Broker(BrokerState::Error {
                        message: error.clone(),
                    }));
                    self.gateway(GatewayState::Lost { error });
                    Next::After(LOST_EVERY)
                } else if is_busy(&error) {
                    self.gateway(GatewayState::Busy {
                        port: Some(port),
                        error,
                    });
                    Next::After(BUSY_EVERY)
                } else {
                    self.gateway(GatewayState::Lost { error });
                    Next::After(LOST_EVERY)
                }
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

    /// Relay the running gateway's log lines and serial link until the stop or its end. `chosen`
    /// is how [`pick_dongle`] chose its dongle (none in the simulation).
    fn pump(&self, gateway: Gateway, chosen: Option<Chosen>) {
        let mut port = gateway.port.clone();
        let addr = topics::node_hex(gateway.gw_params.addr);
        let usb_serial = gateway.usb_serial.clone();
        let running = |port: &str, serial_up| GatewayState::Running {
            port: port.to_string(),
            addr: addr.clone(),
            serial_up,
            usb_serial: usb_serial.clone(),
            chosen,
        };
        self.gateway(running(&port, true));
        let mut serial_up = true;
        while !self.stopped() {
            match gateway.events.recv_timeout(Duration::from_millis(200)) {
                Ok(Event::Log(line)) => {
                    // The log file keeps them too: the dongle's view of a pairing that did not
                    // join (a refusal, "already registered") is only here.
                    tracing::info!(target: "tower_hub::dongle", "{line}");
                    let _ = self.hub.send(HubMsg::GatewayLog(line));
                }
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
                Err(RecvTimeoutError::Timeout) if gateway.is_alive() => {}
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

/// Whether an open error means another program holds the port (`tower gateway`, `tower
/// console`, a terminal): EBUSY on Linux and macOS, "Access is denied" on Windows.
fn is_busy(error: &str) -> bool {
    let error = error.to_ascii_lowercase();
    error.contains("busy") || error.contains("in use") || error.contains("access is denied")
}

#[cfg(test)]
mod tests {
    use tower_host::port::{Port, choose_dongle};

    use super::*;

    #[test]
    fn the_settings_make_the_gateway_config() {
        let mut settings = Settings::default();
        let config = gateway_config(&settings);
        assert_eq!(config.port, None, "auto picks the dongle");
        assert_eq!((config.user, config.password), (None, None));
        let Link::Embedded { listen, identity, .. } = config.link else {
            panic!("local mode hosts the broker");
        };
        assert_eq!(listen, Some("127.0.0.1:1883".parse().unwrap()));
        assert_eq!(identity, None);

        settings.gateway.port = "/dev/ttyUSB3".into();
        settings.broker.username = "tower".into();
        settings.broker.password = "secret".into();
        let config = gateway_config(&settings);
        assert_eq!(config.port.as_deref(), Some("/dev/ttyUSB3"));
        assert_eq!(config.user.as_deref(), Some("tower"));
        assert_eq!(config.password.as_deref(), Some("secret"));
    }

    #[test]
    fn a_refusal_never_advises_the_gateway_firmware_on_a_core_module() {
        let node = |port: &str| Refusal::WrongFirmware {
            port: port.into(),
            firmware: "radio_button".into(),
            role: tower_protocol::mgmt::DeviceRole::Node,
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

    /// The search shows the choice's reason and the dongles the settings can choose between,
    /// never a Core Module and never the CLI's advice (the choice itself is tested in
    /// `tower_host::port`).
    #[test]
    fn the_search_lists_only_the_dongles_to_choose_between() {
        let core = usb("/dev/cu.usbserial-14130", Some("hio-core-module-2416969388"));
        let a = usb("/dev/cu.usbserial-14330", Some("bc-usb-dongle-r1.0-8cf56936bcb1"));
        let b = usb("/dev/cu.usbserial-14120", Some("bc-usb-dongle-r1.0-0e4951c19b97"));
        let none = choose_dongle(&[core.clone(), a, b], None, None).unwrap_err();
        let GatewayState::Searching { reason, dongles } = searching(&none) else {
            panic!("a search");
        };
        assert!(reason.contains("set gateway.dongle"), "{reason}");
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
        let alone = choose_dongle(&[core], None, None).unwrap_err();
        assert_eq!(
            searching(&alone),
            GatewayState::Searching {
                reason: "no Radio Dongle on USB (only 1 Core Module, which is a node): plug one in".into(),
                dongles: Vec::new(),
            }
        );
    }

    #[test]
    fn the_dongle_is_remembered_when_first_or_named() {
        const A: &str = "bc-usb-dongle-r1.0-8cf56936bcb1";
        const B: &str = "bc-usb-dongle-r1.0-0e4951c19b97";
        // The first dongle, whichever way it was found.
        assert_eq!(to_remember("", Some(Chosen::Only), Some(A)).as_deref(), Some(A));
        assert_eq!(
            to_remember("", Some(Chosen::Configured), Some(A)).as_deref(),
            Some(A)
        );
        // A port the settings name replaces the one remembered.
        assert_eq!(
            to_remember(A, Some(Chosen::Configured), Some(B)).as_deref(),
            Some(B)
        );
        // Already remembered; a substitute while it is absent does not replace it.
        assert_eq!(to_remember(A, Some(Chosen::Remembered), Some(A)), None);
        assert_eq!(to_remember(A, Some(Chosen::Configured), Some(A)), None);
        assert_eq!(to_remember(A, Some(Chosen::Substitute), Some(B)), None);
        // No serial number to remember, or the simulation.
        assert_eq!(to_remember("", Some(Chosen::Only), None), None);
        assert_eq!(to_remember("", Some(Chosen::Configured), Some("")), None);
        assert_eq!(to_remember("", None, Some(A)), None);
        assert_eq!(to_remember("", Some(Chosen::Only), Some(" A1 ")), None);
    }

    #[test]
    fn the_log_says_which_dongle_was_taken_and_why() {
        let picked = |chosen| Picked {
            port: "/dev/cu.usbserial-14120".into(),
            usb_serial: Some("bc-usb-dongle-r1.0-0e4951c19b97".into()),
            chosen,
        };
        assert_eq!(using(&picked(Chosen::Configured)), None, "the settings named it");
        assert_eq!(
            using(&picked(Chosen::Remembered)).unwrap(),
            "using the Radio Dongle chosen for the gateway (bc-usb-dongle-r1.0-0e4951c19b97) on /dev/cu.usbserial-14120"
        );
        assert_eq!(
            using(&picked(Chosen::Substitute)).unwrap(),
            "using the Radio Dongle bc-usb-dongle-r1.0-0e4951c19b97 on /dev/cu.usbserial-14120: the one \
             chosen for the gateway is not plugged in"
        );
        assert!(using(&picked(Chosen::Only)).unwrap().ends_with("the only one"));
    }

    #[test]
    fn newer_settings_reach_a_supervisor_only_before_its_gateway_started() {
        let retune = Retune::default();
        let settings = Arc::new(Settings::default());
        // Waiting between tries: taken at the next.
        assert_eq!(retune.offer(settings.clone()), Offer::Taken);
        assert!(retune.pending());
        assert!(retune.begin().is_some());
        // During a try (a Core Module named as the port, refused): kept for the next one.
        assert_eq!(retune.offer(settings.clone()), Offer::Taken);
        retune.end();
        assert!(retune.pending(), "the try that failed did not swallow them");
        assert!(retune.begin().is_some());
        // Remote mode during a try, which may start a local gateway: refused.
        let mut remote = Settings::default();
        remote.gateway.mode = GatewayMode::Remote;
        assert_eq!(retune.offer(Arc::new(remote)), Offer::Trying);
        // A try that starts the gateway keeps its own settings and says newer ones came.
        assert_eq!(retune.offer(settings.clone()), Offer::Taken);
        assert!(retune.started(), "newer settings came during the try");
        retune.end();
        assert_eq!(
            retune.offer(settings.clone()),
            Offer::Started,
            "a started gateway keeps its settings"
        );
        assert!(!Retune::default().started(), "none came");
    }

    #[test]
    fn a_held_port_reads_as_busy() {
        assert!(is_busy("opening /dev/ttyUSB0: Device or resource busy"));
        assert!(is_busy("opening COM3: Access is denied."));
        assert!(!is_busy("opening /dev/ttyUSB0: Permission denied"));
    }
}
