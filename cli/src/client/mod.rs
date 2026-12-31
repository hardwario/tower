//! The gateway's MQTT **clients**: `tower nodes …` and `tower net …`, through the broker a
//! `tower gateway` bridges (the session and its RPCs are `tower_mqtt::client`); `nodes add
//! --port` additionally drives the *node's* port for cable provisioning. This module holds the
//! broker flags they share.

pub(crate) mod net;
pub(crate) mod nodes;
pub(crate) mod pair_cable;
mod values;
mod watch;

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use clap::Args;
use tower_host::term::{error_line, sanitize_line};
use tower_mqtt::client::ClientConfig;
pub(crate) use tower_mqtt::client::{RpcTimeout, Session, key_hex, mint_key};

/// How long the gateway may take to answer, unless `--timeout` says otherwise: longer than the 8 s
/// after which the bridge gives up on a silent dongle and says so.
pub(crate) const RESPONSE_TIMEOUT_MS: u64 = 10_000;

/// Why a node's shell line did not run, for a person: the gateway says it in the words of its
/// protocol.
pub(crate) fn shell_error(error: &str) -> &str {
    match error {
        "capacity exhausted" => {
            "not sent: the gateway's queue is full (two commands for one node, four in all)"
        }
        "dequeued" => "taken back",
        "queue TTL expired without a confirmed delivery"
        | "queue TTL elapsed with no delivery report from the gateway" => {
            "the node did not confirm it in time"
        }
        other => other,
    }
}

/// Why a node was not added or changed, for a person.
pub(crate) fn registry_error(error: &str) -> &str {
    match error {
        "capacity exhausted" => "the gateway has no room for another node (it holds 16)",
        other => other,
    }
}

/// Shared broker flags for every client command.
#[derive(Args, Debug, Clone)]
pub(crate) struct MqttOpts {
    /// MQTT broker (where a `tower gateway` is bridging): HOST[:PORT] (plain, port 1883) or
    /// mqtts://HOST[:PORT] (TLS, port 8883).
    #[arg(
        long,
        value_name = "[mqtts://]HOST[:PORT]",
        default_value = "localhost",
        global = true
    )]
    pub mqtt: String,
    /// Connect over TLS (same as mqtts://; default port 8883).
    #[arg(long, global = true)]
    pub mqtt_tls: bool,
    /// Also trust this CA (PEM) for the broker's certificate, on top of the OS roots (for a
    /// private or self-signed broker). The host name is always verified.
    #[arg(long, value_name = "PEM", global = true)]
    pub mqtt_ca: Option<PathBuf>,
    /// Present this client certificate to the broker (mutual TLS): a PKCS#12 file, password in
    /// TOWER_MQTT_CLIENT_IDENTITY_PASSWORD.
    #[arg(long, value_name = "P12", global = true)]
    pub mqtt_client_identity: Option<PathBuf>,
    /// Broker username (required by an embedded broker bound off-loopback).
    #[arg(long, env = "TOWER_MQTT_USER", global = true)]
    pub mqtt_user: Option<String>,
    /// Broker password (prefer the TOWER_MQTT_PASSWORD env var).
    #[arg(long, env = "TOWER_MQTT_PASSWORD", hide_env_values = true, global = true)]
    pub mqtt_password: Option<String>,
    /// MQTT topic prefix (must match the gateway's).
    #[arg(long, default_value = "tower/", global = true)]
    pub prefix: String,
    /// Gateway response timeout in ms.
    #[arg(long, value_name = "MS", default_value_t = RESPONSE_TIMEOUT_MS, global = true)]
    pub timeout: u64,
}

impl MqttOpts {
    /// The library's connection settings from these flags.
    pub(crate) fn config(&self) -> ClientConfig {
        ClientConfig {
            broker: self.mqtt.clone(),
            tls: self.mqtt_tls,
            ca: self.mqtt_ca.clone(),
            identity: self.mqtt_client_identity.clone(),
            user: self.mqtt_user.clone(),
            password: self.mqtt_password.clone(),
            prefix: self.prefix.clone(),
            timeout: Duration::from_millis(self.timeout),
        }
    }
}

/// Say why a command failed and give its exit code: 124 when nobody answered, else 1. The gateway's
/// error texts come over the broker, where anybody may have written them, so they are escaped before
/// they reach the terminal.
pub(crate) fn report(e: &anyhow::Error) -> u8 {
    eprintln!("[tower] error: {}", sanitize_line(&error_line(e)));
    exit_code(e)
}

fn exit_code(e: &anyhow::Error) -> u8 {
    if e.downcast_ref::<RpcTimeout>().is_some() {
        crate::EXIT_DEVICE_TIMEOUT
    } else {
        crate::EXIT_ERROR
    }
}

/// Connect to the broker the flags name (see `tower_mqtt::client::connect`).
pub(crate) fn connect(opts: &MqttOpts) -> Result<Session> {
    tower_mqtt::client::connect(&opts.config())
}
