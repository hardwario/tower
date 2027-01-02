//! `tower gateway`: the radio↔MQTT bridge process. The bridge itself is
//! `tower_mqtt::bridge` (its engine, threads, broker and the fail-fast startup with the role
//! probe); this module turns the flags into its configuration and runs the front end on the main
//! thread: the TUI, or the headless service (`--service`).

pub(crate) mod service;
pub(crate) mod tui;

use std::path::PathBuf;

use anyhow::Result;
use clap::Args;
use tower_host::paths::Paths;
use tower_host::port::Board;
use tower_hub::{scenario::Scenario, simulate};
use tower_mqtt::bridge::{Bridge, BridgeConfig, BrokerChoice};
use tower_mqtt::broker::Embedded;

use crate::args::Device;
use crate::{client, devices, exit};

/// `tower gateway` arguments.
#[derive(Args, Debug)]
pub(crate) struct GatewayOpts {
    #[command(flatten)]
    pub device: Device,
    /// Host the embedded MQTT broker on ADDR:PORT (default 127.0.0.1:1883, or :8883 with
    /// --broker-tls-identity; unless --mqtt picks an external broker instead). A loopback bind
    /// is anonymous (any local user/process can drive the gateway); any other bind requires
    /// --mqtt-user + TOWER_MQTT_PASSWORD and TLS (--broker-tls-identity, or
    /// --broker-allow-plaintext).
    #[arg(long, value_name = "ADDR:PORT", conflicts_with = "mqtt")]
    pub broker: Option<Option<std::net::SocketAddr>>,
    /// Serve the embedded broker over TLS with this server identity: a PKCS#12 file with the
    /// certificate (chain) and its private key, password in TOWER_BROKER_TLS_PASSWORD.
    #[arg(long, value_name = "P12", conflicts_with = "mqtt")]
    pub broker_tls_identity: Option<PathBuf>,
    /// Let a non-loopback embedded broker serve plain MQTT (the login and node keys then cross
    /// the network in clear text).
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
    // No `requires = "mqtt"`: the login applies to the embedded broker too. And clap counts a value
    // from the environment as present for `requires`.
    #[arg(long, env = "TOWER_MQTT_USER", value_name = "USER")]
    pub mqtt_user: Option<String>,
    /// MQTT password; better in TOWER_MQTT_PASSWORD, as `ps` shows this one to everybody.
    #[arg(long, value_name = "PASSWORD")]
    pub mqtt_password: Option<String>,
    /// MQTT topic prefix.
    #[arg(long, env = "TOWER_MQTT_PREFIX", default_value = "tower/")]
    pub prefix: String,
    /// Tell Home Assistant about the nodes, which then adds them by itself (MQTT discovery).
    #[arg(long)]
    pub home_assistant: bool,
    /// Run on a simulated dongle with a node of each kind instead of a real one: to see the
    /// screen, or to try an MQTT client, without hardware. A FILE is a scenario of your own
    /// (docs/gui/simulate.md).
    #[arg(long, value_name = "FILE", conflicts_with_all = ["reset", "device"])]
    pub simulate: Option<Option<PathBuf>>,
    /// Run headless (no TUI): log lines to stderr, MQTT as the only interface.
    #[arg(long)]
    pub service: bool,
    /// Reboot the dongle on attach (NRST pulse). Clears its RAM downlink queue.
    #[arg(long)]
    pub reset: bool,
}

impl GatewayOpts {
    /// The bridge's configuration from these flags, on the dongle at `port`.
    fn config(&self, port: Option<String>) -> Result<BridgeConfig> {
        let broker = match &self.mqtt {
            Some(address) => BrokerChoice::External(client::server(
                address,
                self.mqtt_tls,
                self.mqtt_ca.as_deref(),
                self.mqtt_client_identity.as_deref(),
            )),
            None => BrokerChoice::Embedded(Embedded {
                listen: self.broker.flatten(),
                identity: self
                    .broker_tls_identity
                    .as_deref()
                    .map(|path| client::identity(path, "TOWER_BROKER_TLS_PASSWORD")),
                allow_plaintext: self.broker_allow_plaintext,
            }),
        };
        Ok(BridgeConfig {
            port,
            prefix: self.prefix.clone(),
            login: client::login(self.mqtt_user.as_deref(), self.mqtt_password.as_deref())?,
            broker,
            reset: self.reset,
            client_id: None,
            tables: Paths::resolve(None, false).map(|p| p.tables()),
            home_assistant: self.home_assistant,
        })
    }

    /// The broker as the TUI's header names it: the address the embedded one listens on, or the
    /// external one's name.
    fn broker_name(&self) -> String {
        match (&self.mqtt, self.broker, &self.broker_tls_identity) {
            (Some(broker), ..) => broker.clone(),
            (None, Some(Some(addr)), _) => addr.to_string(),
            (None, _, Some(_)) => "127.0.0.1:8883".into(),
            (None, _, None) => "127.0.0.1:1883".into(),
        }
    }
}

/// Start the bridge: on the dongle that is named or found, or on a simulated one.
fn start(opts: &GatewayOpts) -> Result<Bridge> {
    if let Some(file) = &opts.simulate {
        let scenario = match file {
            Some(file) => Scenario::load(file).map_err(anyhow::Error::msg)?,
            None => Scenario::default(),
        };
        return Ok(simulate::gateway(&opts.config(None)?, &scenario)?);
    }
    // Two dongles, or boards none of which says it is one: ask, but never from a service.
    let port = opts.device.device.clone();
    let port = match opts.service {
        true => port,
        false => Some(devices::pick_board(port, Some(Board::RadioDongle))?),
    };
    Ok(Bridge::start(&opts.config(port)?)?)
}

pub(crate) fn run(opts: GatewayOpts) -> Result<u8> {
    let bridge = start(&opts)?;
    if opts.service {
        return service::run(bridge);
    }
    // The front end owns the main thread; the bridge ends, in order, when it returns.
    tui::run(tui::Bridge {
        broker: opts.broker_name(),
        simulated: opts.simulate.is_some(),
        events: bridge.events,
        input: bridge.frontend,
        prefix: bridge.prefix,
        port: bridge.port,
    })?;
    Ok(exit::OK)
}
