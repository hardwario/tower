//! `tower gateway`: the radio↔MQTT bridge process. The bridge itself is
//! `tower_mqtt::gateway` (its engine, threads, broker and the fail-fast startup with the role
//! probe); this module turns the flags into its configuration, maps a refused attach onto the
//! documented exit codes (124 mute / 125 protocol mismatch / 126 wrong firmware role), and runs
//! the front end on the main thread: the TUI, or the headless service (`--service`).

pub(crate) mod service;
pub(crate) mod tui;

use std::path::PathBuf;

use anyhow::Result;
use clap::Args;
use tower_host::port::Board;
use tower_mqtt::gateway::{Gateway, GatewayConfig, Link, Refusal, StartError};
use tower_mqtt::mqtt::EmbeddedBroker;

use crate::render::warn_mismatch;
use crate::{EXIT_DEVICE_TIMEOUT, EXIT_ERROR, EXIT_PROTOCOL_MISMATCH, EXIT_WRONG_FIRMWARE};

/// `tower gateway` arguments.
#[derive(Args, Debug)]
pub(crate) struct GatewayOpts {
    /// Host the embedded MQTT broker on ADDR:PORT (default 127.0.0.1:1883, or :8883 with
    /// --broker-tls-identity; unless --mqtt picks an external broker instead). A loopback bind
    /// is anonymous (any local user/process can drive the gateway); any other bind requires
    /// --mqtt-user + TOWER_MQTT_PASSWORD and TLS (--broker-tls-identity, or
    /// --broker-allow-plaintext).
    #[cfg(feature = "embedded-broker")]
    #[arg(long, value_name = "ADDR:PORT", conflicts_with = "mqtt")]
    pub broker: Option<Option<std::net::SocketAddr>>,
    /// Serve the embedded broker over TLS with this server identity: a PKCS#12 file with the
    /// certificate (chain) and its private key, password in TOWER_BROKER_TLS_PASSWORD.
    #[cfg(feature = "embedded-broker")]
    #[arg(long, value_name = "P12", conflicts_with = "mqtt")]
    pub broker_tls_identity: Option<PathBuf>,
    /// Let a non-loopback embedded broker serve plain MQTT (the login and node keys then cross
    /// the network in clear text).
    #[cfg(feature = "embedded-broker")]
    #[arg(long, conflicts_with_all = ["mqtt", "broker_tls_identity"])]
    pub broker_allow_plaintext: bool,
    /// Connect to an existing MQTT broker instead of hosting one: HOST[:PORT] (plain, port
    /// 1883) or mqtts://HOST[:PORT] (TLS, port 8883).
    #[arg(long, value_name = "[mqtts://]HOST[:PORT]")]
    pub mqtt: Option<String>,
    /// Connect to the --mqtt broker over TLS (same as mqtts://; default port 8883).
    #[arg(long, requires = "mqtt")]
    pub mqtt_tls: bool,
    /// Also trust this CA (PEM) for the --mqtt broker's certificate, on top of the OS roots
    /// (for a private or self-signed broker). The host name is always verified.
    #[arg(long, value_name = "PEM", requires = "mqtt")]
    pub mqtt_ca: Option<PathBuf>,
    /// Present this client certificate to the --mqtt broker (mutual TLS): a PKCS#12 file,
    /// password in TOWER_MQTT_CLIENT_IDENTITY_PASSWORD.
    #[arg(long, value_name = "P12", requires = "mqtt")]
    pub mqtt_client_identity: Option<PathBuf>,
    /// MQTT username: the external broker's login, or the one account the embedded
    /// broker accepts (required for a non-loopback --broker).
    // No `requires = "mqtt"`: the login applies to the embedded broker too. And clap
    // counts an env-sourced value as "present" for `requires`, so on the password it made
    // a bare `tower gateway` a usage error whenever TOWER_MQTT_PASSWORD was exported.
    #[arg(long, env = "TOWER_MQTT_USER")]
    pub mqtt_user: Option<String>,
    /// MQTT password (prefer the TOWER_MQTT_PASSWORD env var; argv is visible in `ps`).
    #[arg(long, env = "TOWER_MQTT_PASSWORD", hide_env_values = true)]
    pub mqtt_password: Option<String>,
    /// MQTT topic prefix.
    #[arg(long, default_value = "tower/")]
    pub prefix: String,
    /// Run on a simulated dongle with a node of each kind instead of a real one: to see the
    /// screen, or to try an MQTT client, without hardware. A FILE is a scenario of your own
    /// (docs/gui/simulate.md).
    #[cfg(feature = "simulate")]
    #[arg(long, value_name = "FILE", conflicts_with = "reset")]
    pub simulate: Option<Option<PathBuf>>,
    /// Run headless (no TUI): log lines to stderr, MQTT as the only interface.
    #[arg(long)]
    pub service: bool,
    /// Reboot the dongle on attach (NRST pulse). Clears its RAM downlink queue.
    #[arg(long)]
    pub reset: bool,
}

impl GatewayOpts {
    /// The library's start configuration from these flags (`port` is the global `-d`).
    fn config(&self, port: Option<String>) -> GatewayConfig {
        let link = match &self.mqtt {
            Some(broker) => Link::External {
                broker: broker.clone(),
                tls: self.mqtt_tls,
                ca: self.mqtt_ca.clone(),
                identity: self.mqtt_client_identity.clone(),
            },
            #[cfg(feature = "embedded-broker")]
            None => Link::Embedded {
                listen: self.broker.flatten(),
                identity: self.broker_tls_identity.clone(),
                identity_password: None,
                allow_plaintext: self.broker_allow_plaintext,
            },
            #[cfg(not(feature = "embedded-broker"))]
            None => Link::Embedded {
                listen: None,
                identity: None,
                identity_password: None,
                allow_plaintext: false,
            },
        };
        GatewayConfig {
            port,
            prefix: self.prefix.clone(),
            user: self.mqtt_user.clone(),
            password: self.mqtt_password.clone(),
            link,
            reset: self.reset,
            client_id: None,
        }
    }

    /// The broker as the TUI's header names it: the address the embedded one listens on, or the
    /// external one's name.
    fn broker_name(&self) -> String {
        if let Some(broker) = &self.mqtt {
            return broker.clone();
        }
        #[cfg(feature = "embedded-broker")]
        if let Some(Some(addr)) = self.broker {
            return addr.to_string();
        }
        #[cfg(feature = "embedded-broker")]
        if self.broker_tls_identity.is_some() {
            return "127.0.0.1:8883".into();
        }
        "127.0.0.1:1883".into()
    }
}

/// Start the bridge: on the dongle at `port` (or the one found), or on a simulated one. The
/// embedded broker it starts goes to `broker`.
fn start(
    port: Option<String>,
    opts: &GatewayOpts,
    broker: &mut Option<EmbeddedBroker>,
) -> Result<Gateway, StartError> {
    let config = opts.config(port);
    #[cfg(feature = "simulate")]
    if let Some(file) = &opts.simulate {
        use tower_hub::{scenario::Scenario, simulate};
        let scenario = match file {
            Some(file) => Scenario::load(file).map_err(|e| StartError::Config(anyhow::anyhow!(e)))?,
            None => Scenario::default(),
        };
        return simulate::gateway(config, &scenario, broker);
    }
    Gateway::start(config, broker)
}

/// The exit code of a refused attach (see the exit-code contract in `main`): a non-gateway
/// role or a refused probe is [`EXIT_WRONG_FIRMWARE`], a lockstep mismatch (the device's frames
/// carry another schema tag) [`EXIT_PROTOCOL_MISMATCH`], a mute device [`EXIT_DEVICE_TIMEOUT`],
/// a dead link a plain error.
fn exit_code(refusal: &Refusal) -> u8 {
    match refusal {
        Refusal::WrongFirmware { .. } | Refusal::ProbeRefused { .. } => EXIT_WRONG_FIRMWARE,
        Refusal::ProtocolMismatch { .. } => EXIT_PROTOCOL_MISMATCH,
        Refusal::DeviceTimeout { .. } => EXIT_DEVICE_TIMEOUT,
        Refusal::LinkFailed { .. } => EXIT_ERROR,
    }
}

pub(crate) fn run(port: Option<String>, opts: GatewayOpts) -> Result<u8> {
    #[cfg(feature = "simulate")]
    let real = opts.simulate.is_none();
    #[cfg(not(feature = "simulate"))]
    let real = true;
    // Two dongles, or boards none of which says it is one: ask, but never from a service.
    let port = if real && !opts.service {
        crate::devices::ask(port, Some(Board::RadioDongle))?
    } else {
        port
    };
    // Alive until this function ends, as long as the front end runs: dropping it would stop the
    // embedded broker's TLS port.
    let mut broker = None;
    let gateway = match start(port, &opts, &mut broker) {
        Ok(gateway) => gateway,
        Err(StartError::Refused(r)) => {
            if let Refusal::ProtocolMismatch { mismatch, .. } = &r {
                warn_mismatch(mismatch);
            }
            eprintln!("[tower] {r}");
            return Ok(exit_code(&r));
        }
        Err(StartError::Config(e) | StartError::Io(e)) => return Err(e),
    };

    // ---- frontend (owns the main thread) ----
    if opts.service {
        service::run(gateway.events);
        // The event stream only ends when the engine thread is gone (it holds the
        // sender): a crash, not a shutdown, so exit non-zero so `Restart=on-failure`
        // brings the bridge back.
        eprintln!("[tower] gateway engine stopped unexpectedly; exiting");
        Ok(EXIT_ERROR)
    } else {
        tui::run(tui::Bridge {
            broker: opts.broker_name(),
            #[cfg(feature = "simulate")]
            simulated: opts.simulate.is_some(),
            #[cfg(not(feature = "simulate"))]
            simulated: false,
            events: gateway.events,
            input: gateway.frontend,
            prefix: gateway.prefix,
            port: gateway.port,
            gw: gateway.gw_params,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_host::session::Mismatch;
    use tower_protocol::mgmt::DeviceRole;

    #[test]
    fn refusals_map_to_the_documented_exit_codes() {
        // Distinct codes so a script can say "flash the gateway firmware" (126), "rebuild from
        // one checkout" (125) or "check the cable" (124).
        let port = || "/dev/ttyTEST".to_string();
        assert_eq!(EXIT_WRONG_FIRMWARE, 126);
        assert_eq!(EXIT_PROTOCOL_MISMATCH, 125);
        assert_eq!(EXIT_DEVICE_TIMEOUT, 124);
        let cases = [
            (
                Refusal::WrongFirmware {
                    port: port(),
                    firmware: "radio_button".into(),
                    role: DeviceRole::Node,
                },
                126,
            ),
            (
                Refusal::ProbeRefused {
                    port: port(),
                    code: 1,
                },
                126,
            ),
            (
                Refusal::ProtocolMismatch {
                    port: port(),
                    mismatch: Mismatch { tag: 0, device: None },
                },
                125,
            ),
            (Refusal::DeviceTimeout { port: port() }, 124),
            (
                Refusal::LinkFailed {
                    port: port(),
                    error: std::io::Error::from(std::io::ErrorKind::BrokenPipe),
                },
                1,
            ),
        ];
        for (refusal, code) in cases {
            assert_eq!(exit_code(&refusal), code, "{refusal}");
        }
    }
}
