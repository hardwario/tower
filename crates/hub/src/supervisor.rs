//! The local gateway's supervisor (local mode): finds the Radio Dongle, starts the bridge with
//! the embedded broker (`tower_mqtt::Gateway`), and reports what the broker cannot carry: the
//! search, the start, a refusal, the device's log lines, the serial link. Everything else the
//! service reads from the broker, as any client would.
//!
//! The policy, by outcome of a start:
//!
//! - no dongle (or several, and the settings name none): `Searching`, look again every 3 s;
//! - a refusal (other firmware, another schema, a mute device): `Refused`, try again only when
//!   the USB serial ports change (a re-flashed dongle comes back as a new device), so a node on
//!   the cable is not probed over and over;
//! - the port is open elsewhere: `Busy`, try again every 3 s;
//! - the settings are wrong (prefix, login, broker policy, TLS file): `Lost`, and no retry, as
//!   only a settings change helps and it takes effect at the next start;
//! - anything else (the broker's port taken, a thread): `Lost`, try again every 10 s.
//!
//! A started gateway cannot be stopped (its threads end with the process, rumqttd has no
//! shutdown), so the supervisor starts one at most: a crashed engine stays `Lost`.
//!
//! The hub thread starts the supervisor and its end ends it: the supervisor holds a sender to
//! the hub thread, the service's stop flag (set when the hub thread ends) and the ports the app
//! claims, never the service's state.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use tower_host::port::{Board, enumerate, pick_port_for, usb_ports};
use tower_host::term::sanitize_line;
use tower_mqtt::engine::Event;
use tower_mqtt::gateway::{Gateway, GatewayConfig, Link, Refusal, StartError};
use tower_mqtt::topics;

use crate::msg::HubMsg;
use crate::ports::Ports;
use crate::settings::Settings;
use crate::simulate::{self, FakeDongle, Pace};
use crate::state::{BrokerState, GatewayState};

const SEARCH_EVERY: Duration = Duration::from_secs(3);
const BUSY_EVERY: Duration = Duration::from_secs(3);
const LOST_EVERY: Duration = Duration::from_secs(10);
/// How often the USB ports are listed while a refusal stands.
const PORTS_EVERY: Duration = Duration::from_secs(2);

/// Start the supervisor thread.
pub(crate) fn spawn(
    settings: Arc<Settings>,
    simulated: Option<Pace>,
    hub: Sender<HubMsg>,
    stop: Arc<AtomicBool>,
    ports: Arc<Ports>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("hub-supervisor".into())
        .spawn(move || Supervisor { hub, stop, ports }.run(&settings, simulated))?;
    Ok(())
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
    /// The ports the app is flashing or pairing on (kept off), and the nudge after a flash.
    ports: Arc<Ports>,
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

    fn run(self, settings: &Settings, simulated: Option<Pace>) {
        let config = gateway_config(settings);
        let broker_state = BrokerState::Listening {
            addr: settings.broker.bind.clone(),
            tls: !settings.broker.tls_identity.is_empty(),
            login: !settings.broker.username.trim().is_empty(),
        };
        while !self.stopped() {
            let (port, started) = match simulated {
                Some(pace) => {
                    let port = simulate::PORT.to_string();
                    self.gateway(GatewayState::Starting { port: port.clone() });
                    let device = Box::new(FakeDongle::new(pace));
                    let started =
                        Gateway::start_on(config.clone(), port.clone(), device, simulate::device_info());
                    (port, started)
                }
                None => match pick_port_for(config.port.clone(), Some(Board::RadioDongle)) {
                    Err(e) => {
                        self.gateway(GatewayState::Searching {
                            reason: format!("{e:#}"),
                        });
                        self.wait(Next::After(SEARCH_EVERY));
                        continue;
                    }
                    Ok(port) if self.ports.is_claimed(&port) => {
                        self.gateway(GatewayState::Busy {
                            port: Some(port),
                            error: "the app is flashing the Radio Dongle".into(),
                        });
                        self.wait(Next::After(BUSY_EVERY));
                        continue;
                    }
                    Ok(port) => {
                        self.gateway(GatewayState::Starting { port: port.clone() });
                        let config = GatewayConfig {
                            port: Some(port.clone()),
                            ..config.clone()
                        };
                        (port, Gateway::start(config))
                    }
                },
            };
            let next = match started {
                Ok(gateway) => {
                    let _ = self.hub.send(HubMsg::Broker(broker_state));
                    if let Some(addr) = gateway.broker_addr() {
                        let _ = self.hub.send(HubMsg::BrokerReady(addr));
                    }
                    self.pump(gateway);
                    return;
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
            };
            self.wait(next);
        }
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
            if until.is_some_and(|t| Instant::now() >= t) || self.ports.take_nudge() {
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

    /// Relay the running gateway's log lines and serial link until the stop or its end.
    fn pump(&self, gateway: Gateway) {
        let port = gateway.port.clone();
        let addr = topics::node_hex(gateway.gw_params.addr);
        let running = |serial_up| GatewayState::Running {
            port: port.clone(),
            addr: addr.clone(),
            serial_up,
        };
        self.gateway(running(true));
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
                    self.gateway(running(up));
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

    #[test]
    fn a_held_port_reads_as_busy() {
        assert!(is_busy("opening /dev/ttyUSB0: Device or resource busy"));
        assert!(is_busy("opening COM3: Access is denied."));
        assert!(!is_busy("opening /dev/ttyUSB0: Permission denied"));
    }
}
