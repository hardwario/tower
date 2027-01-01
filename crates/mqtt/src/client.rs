//! The gateway's MQTT **clients**: `tower nodes …` and `tower net …` talk to any
//! running `tower gateway` (local TUI or remote service) through the broker, never
//! the serial port (except `nodes add --port`, which additionally drives the *node's*
//! port for cable provisioning). One RPC = publish `gateway/cmd` with a fresh uuid, wait
//! for the matching id on the session's ONE shared `gateway/rsp/+` subscription (a
//! per-RPC filter cost the embedded broker a never-freed commit log per call).
//! Synchronous rumqttc throughout.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use rumqttc::{Client, Connection, Event as MqttEvent, Incoming, Outgoing, Publish, QoS};

use crate::payload::{Node, RpcRequest, RpcResponse, State, Table};
use crate::topics::{self, Published};
use crate::{mqtt, tls};
use tower_host::term::sanitize_line;

/// Where and how a client connects: the broker a `tower gateway` bridges through, its TLS, the
/// login, the topic prefix (the gateway's) and the RPC timeout. Plain data; the CLI builds it
/// from its flags.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    /// The broker: `HOST[:PORT]` (plain, port 1883) or `mqtts://HOST[:PORT]` (TLS, port 8883).
    pub broker: String,
    /// Connect over TLS (same as mqtts://; default port 8883).
    pub tls: bool,
    /// Also trust this CA (PEM) for the broker's certificate, on top of the OS roots.
    pub ca: Option<PathBuf>,
    /// Present this client certificate (a PKCS#12 file) to the broker.
    pub identity: Option<PathBuf>,
    pub user: Option<String>,
    pub password: Option<String>,
    /// The MQTT topic prefix (must match the gateway's), as given.
    pub prefix: String,
    /// The gateway's response timeout.
    pub timeout: Duration,
}

/// A connected client session.
pub struct Session {
    pub client: Client,
    pub connection: Connection,
    pub prefix: String,
    /// How long an RPC waits for the gateway's answer (a caller may stretch it for one call).
    pub timeout: Duration,
    /// The shared `gateway/rsp/+` subscription is in place (made on the first RPC, kept
    /// for the session's life, never one filter per call).
    rsp_subscribed: bool,
}

/// The gateway didn't answer an RPC in time: exit 124 territory (mirrors the serial
/// device-timeout code so scripts branch the same way on both transports).
#[derive(Debug)]
pub struct RpcTimeout;

impl std::fmt::Display for RpcTimeout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no gateway response (is `tower gateway` running against this broker?)")
    }
}
impl std::error::Error for RpcTimeout {}

pub fn connect(config: &ClientConfig) -> Result<Session> {
    topics::check_prefix(&config.prefix).map_err(anyhow::Error::msg)?;
    let creds = mqtt::credentials(config.user.as_deref(), config.password.as_deref())?;
    let flags = tls::ClientTlsFlags {
        tls: config.tls,
        ca: config.ca.as_deref(),
        identity: config.identity.as_deref(),
    };
    let target = tls::resolve_target(&config.broker, &flags)?;
    if let Some(w) = tls::cleartext_login_warning(&target, creds.is_some()) {
        tracing::warn!("warning: {w}");
    }
    let mo = mqtt::options(
        format!("tower-cli-{}", std::process::id()),
        &target,
        creds.as_ref(),
    );
    let (client, mut connection) = Client::new(mo, 32);
    // Wait for the ConnAck so a refused/unreachable broker (or a refused certificate) fails
    // fast and clean.
    let url = target.url();
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        match connection.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            Ok(Ok(MqttEvent::Incoming(Incoming::ConnAck(_)))) => break,
            Ok(Ok(_)) => continue,
            Ok(Err(e)) => bail!("broker {url}: {e}{}", connect_hint(&e, &target, creds.is_some())),
            // A TLS port can keep a plain client waiting (some TLS stacks wait for a whole
            // record instead of refusing the first byte): say so.
            Err(_) if target.tls.is_none() => {
                bail!(
                    "broker {url}: connect timeout (no MQTT answer: check that the broker is reachable; {})",
                    tls::PLAIN_TO_TLS_HINT
                )
            }
            Err(_) => bail!("broker {url}: connect timeout"),
        }
    }
    Ok(Session {
        client,
        connection,
        prefix: topics::normalize_prefix(&config.prefix),
        timeout: config.timeout,
        rsp_subscribed: false,
    })
}

/// What to check after a failed broker connect. rumqttd drops a refused login without a
/// CONNACK reason (the client only sees the connection close), so anything past the TCP
/// connect may be an authentication failure; say so. Over plain MQTT, the same symptom is what
/// a TLS-only port gives (it closes on the first non-TLS byte), so name that too. A failed TLS
/// handshake gets the certificate checklist ([`tls::handshake_hint`]).
fn connect_hint(e: &rumqttc::ConnectionError, target: &tls::Target, have_login: bool) -> String {
    use rumqttc::ConnectionError as E;
    let tls_port = match target.tls {
        None => format!("; {}", tls::PLAIN_TO_TLS_HINT),
        Some(_) => String::new(),
    };
    match e {
        E::Io(io) if io.kind() == std::io::ErrorKind::ConnectionRefused => {
            "; is a broker (or `tower gateway`) running there?".into()
        }
        E::Tls(_) => tls::handshake_hint(&target.host),
        E::NetworkTimeout if target.tls.is_none() => format!(
            " (no MQTT answer: check that the broker is reachable; {})",
            tls::PLAIN_TO_TLS_HINT
        ),
        E::ConnectionRefused(_) | E::Io(_) | E::MqttState(_) | E::NotConnAck(_) if have_login => {
            format!(" (check the --mqtt-user / TOWER_MQTT_PASSWORD login{tls_port})")
        }
        E::ConnectionRefused(_) | E::Io(_) | E::MqttState(_) | E::NotConnAck(_) => {
            format!(" (if the broker requires a login: --mqtt-user + TOWER_MQTT_PASSWORD{tls_port})")
        }
        _ => String::new(),
    }
}

impl Session {
    /// One RPC round-trip. `Err(RpcTimeout)` is downcastable for the 124 exit path.
    pub fn rpc(&mut self, op: &str, params: serde_json::Value) -> Result<RpcResponse> {
        self.rpc_beside(op, params, |_| {})
    }

    /// [`rpc`](Self::rpc) for a session with subscriptions of its own: what they bring while the
    /// answer is awaited goes to `other`.
    pub fn rpc_beside(
        &mut self,
        op: &str,
        params: serde_json::Value,
        mut other: impl FnMut(&Publish),
    ) -> Result<RpcResponse> {
        let id = uuid::Uuid::new_v4().to_string();
        let rsp_topic = topics::gateway_rsp(&self.prefix, &id);
        if !self.rsp_subscribed {
            // Ordered before the request on this connection, so the broker has the
            // filter in place before the gateway can answer.
            self.client
                .subscribe(topics::gateway_rsp_filter(&self.prefix), QoS::AtLeastOnce)
                .context("subscribing to the response topic")?;
            self.rsp_subscribed = true;
        }
        self.client
            .publish(
                topics::gateway_cmd(&self.prefix),
                QoS::AtLeastOnce,
                false,
                serde_json::to_vec(&RpcRequest {
                    id: id.clone(),
                    op: op.into(),
                    params,
                })?,
            )
            .context("publishing the request")?;
        let deadline = Instant::now() + self.timeout;
        let rsp = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(RpcTimeout.into());
            }
            match self.connection.recv_timeout(remaining) {
                // The shared filter also carries other clients' (and stale) responses:
                // correlate on topic AND id.
                Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) if p.topic == rsp_topic => {
                    match serde_json::from_slice::<RpcResponse>(&p.payload) {
                        Ok(r) if r.id == id => break r,
                        _ => continue,
                    }
                }
                Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) => other(&p),
                Ok(Ok(_)) => continue,
                Ok(Err(e)) => bail!("broker connection lost: {e}"),
                Err(_) => return Err(RpcTimeout.into()),
            }
        };
        Ok(rsp)
    }

    /// An RPC that must succeed: `ok:false` becomes an `Err` with the gateway's message.
    pub fn rpc_ok(&mut self, op: &str, params: serde_json::Value) -> Result<serde_json::Value> {
        granted(self.rpc(op, params)?)
    }

    /// Wait until the broker has the message just published (QoS 1) on `client`. Publishing only
    /// hands it to the connection, which moves nothing until it is polled: a command that ends
    /// right after `publish` has sent nothing. (One that goes on to wait for an answer polls.)
    pub fn flush(&mut self) -> Result<()> {
        let deadline = Instant::now() + self.timeout;
        let mut sent = None;
        loop {
            match self
                .connection
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(Ok(MqttEvent::Outgoing(Outgoing::Publish(id)))) => sent = Some(id),
                Ok(Ok(MqttEvent::Incoming(Incoming::PubAck(ack)))) if sent == Some(ack.pkid) => return Ok(()),
                Ok(Ok(_)) if Instant::now() < deadline => {}
                Ok(Err(e)) => bail!("broker connection lost: {e}"),
                Ok(Ok(_)) | Err(_) => bail!("the broker did not confirm the message"),
            }
        }
    }

    /// Read one retained message from `topic` (None = nothing retained there).
    pub fn read_retained(&mut self, topic: &str, window: Duration) -> Result<Option<Vec<u8>>> {
        self.client
            .subscribe(topic, QoS::AtLeastOnce)
            .context("subscribing")?;
        let deadline = Instant::now() + window;
        let got = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break None;
            }
            match self.connection.recv_timeout(remaining) {
                Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) if p.topic == topic => {
                    break Some(p.payload.to_vec());
                }
                Ok(Ok(_)) => continue,
                Ok(Err(e)) => bail!("broker connection lost: {e}"),
                Err(_) => break None,
            }
        };
        let _ = self.client.unsubscribe(topic);
        Ok(got)
    }

    /// Wait up to `window` for a message on `topic` (retained or live) whose payload `accept`s;
    /// `None` when none came.
    pub fn wait_published(
        &mut self,
        topic: &str,
        window: Duration,
        accept: impl Fn(&[u8]) -> bool,
    ) -> Result<Option<Vec<u8>>> {
        self.client
            .subscribe(topic, QoS::AtLeastOnce)
            .context("subscribing")?;
        let deadline = Instant::now() + window;
        let got = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break None;
            }
            match self.connection.recv_timeout(remaining) {
                Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p))))
                    if p.topic == topic && accept(&p.payload) =>
                {
                    break Some(p.payload.to_vec());
                }
                Ok(Ok(_)) => continue,
                Ok(Err(e)) => bail!("broker connection lost: {e}"),
                Err(_) => break None,
            }
        };
        let _ = self.client.unsubscribe(topic);
        Ok(got)
    }

    /// Subscribe to `filters` and hand every message the broker retains there to `take`; the
    /// answer is the gateway's registry, each node with its table known (`Node::known_table`) if the
    /// bridge has it: the tables are gathered too ([`take_table`]). The session stays subscribed: what
    /// comes after this returned is new.
    ///
    /// The retained messages come right after the subscription and nothing says which is the last
    /// one: the registry's answer, asked for after it, marks the end, plus a moment of silence for
    /// a broker that hands the two out side by side.
    ///
    /// QoS 0, as the embedded broker hands out a hundred retained messages at most for QoS 1 (its
    /// `RETAINED_AT_ONCE`); on one TCP connection it loses nothing more than a clean session would.
    pub fn gather(&mut self, filters: &[String], mut take: impl FnMut(&Publish)) -> Result<Vec<Node>> {
        const SILENCE: Duration = Duration::from_millis(150);
        let prefix = self.prefix.clone();
        let mut take = |p: &Publish| {
            if !take_table(&prefix, p) {
                take(p);
            }
        };
        for filter in filters.iter().chain([&topics::table_filter(&prefix)]) {
            self.client
                .subscribe(filter, QoS::AtMostOnce)
                .with_context(|| format!("subscribing to {filter}"))?;
        }
        let nodes = granted(self.rpc_beside("node_list", serde_json::Value::Null, &mut take)?)?;
        // A busy network is never silent.
        let end = Instant::now() + 5 * SILENCE;
        while Instant::now() < end {
            match self.connection.recv_timeout(SILENCE) {
                Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) => take(&p),
                Ok(Ok(_)) => continue,
                Ok(Err(e)) => bail!("broker connection lost: {e}"),
                Err(_) => break,
            }
        }
        Ok(serde_json::from_value(nodes)?)
    }

    /// A node (canonical hex or friendly name) with what the broker retains of it: the last value
    /// of every property it reported, by name. Every report that comes after this returned is a
    /// new one ([`gather`](Self::gather)).
    pub fn read_node(&mut self, arg: &str) -> Result<(Node, BTreeMap<String, State>)> {
        let addr = self.resolve_node(arg)?;
        let base = topics::node_state(&self.prefix, addr, "");
        let mut states = BTreeMap::new();
        let nodes = self.gather(&[format!("{base}#")], |p| {
            if let Some(prop) = p.topic.strip_prefix(&base)
                && let Ok(state) = serde_json::from_slice::<State>(&p.payload)
            {
                states.insert(prop.to_string(), state);
            }
        })?;
        match nodes.into_iter().find(|n| n.addr == topics::node_hex(addr)) {
            Some(node) => Ok((node, states)),
            None => bail!("no node {} on this gateway", topics::node_hex(addr)),
        }
    }

    /// Resolve a `<node>` argument (canonical hex or friendly name) to its id, via
    /// the gateway's authoritative registry.
    pub fn resolve_node(&mut self, arg: &str) -> Result<u32> {
        if let Some(id) = topics::parse_node_hex(arg) {
            return Ok(id);
        }
        let data = self.rpc_ok("node_list", serde_json::Value::Null)?;
        let nodes: Vec<Node> = serde_json::from_value(data)?;
        for n in &nodes {
            if n.name == arg
                && let Some(id) = topics::parse_node_hex(&n.addr)
            {
                return Ok(id);
            }
        }
        bail!(
            "no node named \"{}\" (known: {})",
            sanitize_line(arg),
            nodes
                .iter()
                .map(|n| sanitize_line(if n.name.is_empty() { &n.addr } else { &n.name }).into_owned())
                .collect::<Vec<_>>()
                .join(", ")
        )
    }
}

/// Learn the property table if `p` is one; whether it was. One that cannot be read leaves its nodes
/// without, which their reader says.
pub fn take_table(prefix: &str, p: &Publish) -> bool {
    let Published::Table(fingerprint) = topics::classify_published(prefix, &p.topic) else {
        return false;
    };
    if p.payload.is_empty() {
        return true; // cleared: no node names it any more
    }
    let learned = serde_json::from_slice::<Table>(&p.payload)
        .map_err(|e| e.to_string())
        .and_then(|t| t.learn(fingerprint));
    if let Err(why) = learned {
        tracing::warn!("cannot read the property table {}: {why}", p.topic);
    }
    true
}

/// The data of an answer that says yes; the gateway's own words for one that says no.
fn granted(rsp: RpcResponse) -> Result<serde_json::Value> {
    if rsp.ok {
        Ok(rsp.data)
    } else {
        bail!("{}", rsp.error.unwrap_or_else(|| "gateway refused".into()))
    }
}

/// Format an id/hex-key pair for terminal display.
pub fn key_hex(key: &[u8; 16]) -> String {
    key.iter().map(|b| format!("{b:02x}")).collect()
}

/// Mint a fresh AES-128 node key: host-side CSPRNG, the only legitimate key source
/// in the ecosystem (the device PRNGs are deterministic).
pub fn mint_key() -> Result<[u8; 16]> {
    let mut key = [0u8; 16];
    getrandom::fill(&mut key).context("no entropy source for the node key")?;
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refusal_is_told_in_the_gateways_words() {
        let answer = |text: &str| granted(serde_json::from_str::<RpcResponse>(text).unwrap());
        assert_eq!(answer(r#"{"id":"u","ok":true,"data":[1]}"#).unwrap()[0], 1);
        let refused = answer(r#"{"id":"u","ok":false,"error":"gateway serial link is down"}"#);
        assert_eq!(refused.unwrap_err().to_string(), "gateway serial link is down");
        assert!(answer(r#"{"id":"u","ok":false}"#).is_err());
    }
}
