//! The gateway's MQTT **clients**: `tower nodes …` and `tower gateway status|reboot`, through the broker a
//! `tower gateway` bridges to (the session and its requests are `tower_mqtt::client`); `nodes add
//! --cable` additionally drives the *node's* port. This module holds the broker flags they share.

pub(crate) mod gateway;
pub(crate) mod nodes;
mod queue;
mod shell;
mod transfer;
mod values;
mod watch;

use std::path::{Path, PathBuf};

use anyhow::Result;
use clap::Args;
use tower_host::term::sanitize_line;
use tower_mqtt::api::request::ANSWER_WITHIN;
use tower_mqtt::client::{ClientConfig, Session};
use tower_mqtt::config::{ConfigError, Identity, Server};
use tower_mqtt::login::Credentials;
use tower_mqtt::payload::Node;

use crate::ui;

/// Where the running gateway is, for every client command.
#[derive(Args, Debug, Clone)]
#[command(next_help_heading = "The running gateway")]
pub(crate) struct MqttOpts {
    /// MQTT broker (where a `tower gateway` is bridging): HOST[:PORT] (plain, port 1883) or
    /// mqtts://HOST[:PORT] (TLS, port 8883).
    #[arg(
        long,
        env = "TOWER_MQTT",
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
    #[arg(long, env = "TOWER_MQTT_CA", value_name = "PEM", global = true)]
    pub mqtt_ca: Option<PathBuf>,
    /// Present this client certificate to the broker (mutual TLS): a PKCS#12 file, its password in
    /// TOWER_MQTT_CLIENT_IDENTITY_PASSWORD.
    #[arg(long, value_name = "P12", global = true)]
    pub mqtt_client_identity: Option<PathBuf>,
    /// Broker username (required by an embedded broker bound off-loopback).
    #[arg(long, env = "TOWER_MQTT_USER", value_name = "USER", global = true)]
    pub mqtt_user: Option<String>,
    /// Broker password; better in TOWER_MQTT_PASSWORD, as `ps` shows this one to everybody.
    #[arg(long, value_name = "PASSWORD", global = true)]
    pub mqtt_password: Option<String>,
    /// MQTT topic prefix (must match the gateway's).
    #[arg(long, env = "TOWER_MQTT_PREFIX", default_value = "tower/", global = true)]
    pub prefix: String,
}

/// Connect to the broker that the flags name.
fn connect(opts: &MqttOpts) -> Result<Session> {
    let config = ClientConfig {
        server: server(
            &opts.mqtt,
            opts.mqtt_tls,
            opts.mqtt_ca.as_deref(),
            opts.mqtt_client_identity.as_deref(),
        ),
        login: login(opts.mqtt_user.as_deref(), opts.mqtt_password.as_deref())?,
        prefix: opts.prefix.clone(),
        timeout: ANSWER_WITHIN,
    };
    Ok(Session::connect(&config)?)
}

/// The external broker that `--mqtt` and its TLS flags name.
pub(crate) fn server(address: &str, tls: bool, ca: Option<&Path>, identity: Option<&Path>) -> Server {
    Server {
        address: address.into(),
        tls,
        ca: ca.map(Into::into),
        identity: identity.map(|path| self::identity(path, "TOWER_MQTT_CLIENT_IDENTITY_PASSWORD")),
    }
}

/// A PKCS#12 file with its password, which is taken from the environment only: every user of the
/// computer sees a command line.
pub(crate) fn identity(path: &Path, password: &str) -> Identity {
    Identity {
        path: path.into(),
        password: std::env::var(password).unwrap_or_default(),
    }
}

/// The login of `--mqtt-user` and its password, which is best given in `TOWER_MQTT_PASSWORD`. Exported
/// for a whole shell, that one asks for nothing by itself: without a user it is not looked at.
pub(crate) fn login(user: Option<&str>, password: Option<&str>) -> Result<Option<Credentials>, ConfigError> {
    let ambient = user.and_then(|_| std::env::var("TOWER_MQTT_PASSWORD").ok());
    Ok(Credentials::pair(user, password.or(ambient.as_deref()))?)
}

/// The node as its owner calls it, for the terminal: what came over the broker is escaped.
fn called(node: &Node) -> String {
    let name = if node.name.is_empty() {
        &node.addr
    } else {
        &node.name
    };
    sanitize_line(name).into_owned()
}

/// A `name: value` line, as a board's own shell prints one. What came over the broker is text that
/// anybody with access to it can plant: it is escaped.
fn line(name: &str, value: &str) -> String {
    format!("{:<11}{}", format!("{name}:"), sanitize_line(value))
}

/// Rows under each other in columns as wide as they need to be, two blanks apart; `right` says which
/// are flush right (numbers). Every cell is escaped.
fn columns<const N: usize>(rows: &[[String; N]], right: [bool; N]) -> Vec<String> {
    let cells: Vec<[String; N]> = rows
        .iter()
        .map(|row| row.each_ref().map(|cell| sanitize_line(cell).into_owned()))
        .collect();
    let widths: [usize; N] =
        std::array::from_fn(|i| cells.iter().map(|row| row[i].chars().count()).max().unwrap_or(0));
    let aligned = |row: &[String; N]| {
        let row: [String; N] = std::array::from_fn(|i| match right[i] {
            true => format!("{:>1$}", row[i], widths[i]),
            false => format!("{:<1$}", row[i], widths[i]),
        });
        row.join("  ").trim_end().to_string()
    };
    cells.iter().map(aligned).collect()
}

/// How long ago the Unix time `ts` was.
fn since(ts: u64) -> String {
    ui::ago(ui::unix_now().saturating_sub(ts))
}
