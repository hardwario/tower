//! The embedded MQTT broker: rmqtt in this process, so a bare `tower gateway` and TOWER Playground need
//! no infrastructure. It starts and stops with the bridge that hosts it, or runs on its own for one
//! bridge after another ([`Embedded::start`]).
//!
//! **Access policy** ([`access`]): a loopback bind (the default `127.0.0.1:1883`) is anonymous *by
//! design*, with or without TLS: any local user or process can drive the gateway, exactly like the
//! serial port it owns. A non-loopback bind exposes node keys and the remote shell to the network, so it
//! is refused without a login AND TLS; [`Embedded::allow_plaintext`] waives the TLS half explicitly (with
//! a warning).
//!
//! The public port, TLS or plain, is served by our own [`front`]; rmqtt ([`server`]) listens on a loopback
//! port behind it. This is the crate's one piece of async code (the rest is plain threads): one thread
//! with a tokio runtime of its own runs both. Dropping that runtime ends every task in it, which is how
//! the broker stops.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::mpsc;
use std::thread::JoinHandle;

use tokio::net::TcpListener;
use tokio::sync::oneshot;

use crate::bridge::StartError;
use crate::config::{ConfigError, Identity, Server};
use crate::login::Credentials;
use crate::tls::{BrokerIdentity, MQTT_PORT, MQTTS_PORT, Target};

pub mod front;
mod router;
pub(crate) mod server;

/// Where a local client reaches a broker bound to `listen`. An unspecified bind address
/// (`0.0.0.0` / `::`) means "every interface", not a connectable destination (connecting
/// to it is platform-defined at best), so use the matching loopback instead.
pub fn connect_addr(listen: SocketAddr) -> SocketAddr {
    match listen.ip() {
        IpAddr::V4(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), listen.port())
        }
        IpAddr::V6(ip) if ip.is_unspecified() => {
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), listen.port())
        }
        _ => listen,
    }
}

/// What the access policy decided for one configuration.
#[derive(Debug)]
pub struct Access {
    /// The one account; `None` = anonymous.
    pub login: Option<Credentials>,
    /// The login and the node keys cross the network in clear text, as was asked for.
    pub clear_text: bool,
}

/// An embedded broker that would open the network's keys and shells to others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccessRefusal {
    /// Where it was to listen.
    pub listen: SocketAddr,
    /// It has no login.
    pub no_login: bool,
    /// It has no TLS, and nobody said that clear text will do.
    pub no_tls: bool,
}

impl std::fmt::Display for AccessRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (without, why) = match (self.no_login, self.no_tls) {
            (true, true) => ("a login and TLS", ""),
            (true, false) => ("a login", ""),
            (false, _) => (
                "TLS",
                " The login and the node keys would cross it in clear text.",
            ),
        };
        write!(
            f,
            "the embedded MQTT broker does not listen on {} without {without}: any address but a loopback \
             one opens the gateway (node keys, remote shell) to the network.{why}",
            self.listen
        )
    }
}

impl std::error::Error for AccessRefusal {}

/// The embedded broker's access policy (see the module docs), pure so the whole matrix is
/// unit-tested:
///
/// | bind | login | TLS | result |
/// |------|-------|-----|--------|
/// | loopback | none | either | anonymous |
/// | loopback | set | either | login enforced |
/// | other | none | either | refused |
/// | other | set | on | login enforced |
/// | other | set | off | refused, unless `allow_plaintext` (then a warning) |
///
/// Loopback is 127.0.0.0/8 and `::1`, incl. the IPv4-mapped form; "other" includes the
/// wildcards `0.0.0.0` / `::`. A configured login is enforced on any bind.
pub fn access(
    listen: SocketAddr,
    login: Option<&Credentials>,
    tls: bool,
    allow_plaintext: bool,
) -> Result<Access, AccessRefusal> {
    let loopback = listen.ip().to_canonical().is_loopback();
    let refusal = AccessRefusal {
        listen,
        no_login: login.is_none(),
        no_tls: !tls && !allow_plaintext,
    };
    if !loopback && (refusal.no_login || refusal.no_tls) {
        return Err(refusal);
    }
    Ok(Access {
        login: login.cloned(),
        clear_text: !loopback && !tls,
    })
}

/// How the bridge hosts its own broker.
#[derive(Debug, Clone, Default)]
pub struct Embedded {
    /// Where it listens; `None` = 127.0.0.1:1883, or :8883 with an `identity`.
    pub listen: Option<SocketAddr>,
    /// Serve TLS with this server identity.
    pub identity: Option<Identity>,
    /// Let a broker off loopback serve plain MQTT.
    pub allow_plaintext: bool,
}

/// An embedded broker that may run: its access policy and its certificate checked.
pub(crate) struct Checked {
    listen: SocketAddr,
    login: Option<Credentials>,
    tls: Option<BrokerIdentity>,
}

impl Embedded {
    /// Run the broker on its own, under the `login` its clients need: for a program whose bridges come and
    /// go while the clients stay connected. A bridge reaches it as an external one, at
    /// [`EmbeddedBroker::server`] with the same login.
    pub fn start(&self, login: Option<&Credentials>) -> Result<EmbeddedBroker, StartError> {
        Ok(start(self.check(login)?, front::Limits::DEFAULT)?)
    }

    pub(crate) fn check(&self, login: Option<&Credentials>) -> Result<Checked, ConfigError> {
        let tls = self.identity.as_ref().map(BrokerIdentity::load).transpose()?;
        let port = if tls.is_some() { MQTTS_PORT } else { MQTT_PORT };
        let listen = self.listen.unwrap_or_else(|| (Ipv4Addr::LOCALHOST, port).into());
        let access = access(listen, login, tls.is_some(), self.allow_plaintext)?;
        if access.clear_text {
            tracing::warn!(
                "warning: the embedded MQTT broker on {listen} serves plain MQTT: the login and node \
                 keys cross the network in clear text"
            );
        }
        Ok(Checked {
            listen,
            login: access.login,
            tls,
        })
    }
}

/// Why the embedded broker does not run.
#[derive(Debug, thiserror::Error)]
pub enum BrokerError {
    /// Its port is not to be had: another broker has it, most likely.
    #[error("cannot host the embedded MQTT broker on {listen}: {error}")]
    Bind {
        listen: SocketAddr,
        error: std::io::Error,
    },
    #[error("the embedded MQTT broker on {listen} did not start: {why}")]
    Start { listen: SocketAddr, why: String },
}

/// Bind `listen` for the broker, failing early if it can't be bound (another broker owns it).
fn bind_port(listen: SocketAddr) -> Result<std::net::TcpListener, BrokerError> {
    std::net::TcpListener::bind(listen).map_err(|error| BrokerError::Bind { listen, error })
}

/// The running embedded broker. Dropping it stops it: every connection closes, and its ports are free once
/// `drop` returns.
#[must_use = "dropping it stops the broker"]
#[derive(Debug)]
pub struct EmbeddedBroker {
    /// Plain MQTT on loopback, behind the public port: where the bridge's own client connects.
    pub local: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl EmbeddedBroker {
    /// How a bridge started apart from it reaches it.
    pub fn server(&self) -> Server {
        Server {
            address: self.local.to_string(),
            ..Server::default()
        }
    }

    /// What the bridge's own client connects to: plain MQTT on loopback, with TLS on the public port
    /// too.
    pub(crate) fn target(&self) -> Target {
        Target {
            host: self.local.ip().to_string(),
            port: self.local.port(),
            tls: None,
        }
    }
}

impl Drop for EmbeddedBroker {
    fn drop(&mut self) {
        // What it serves races a receiver that completes once its sender is gone.
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// Start the checked embedded broker; once this returns, both its ports take connections.
///
/// The gateway's own client goes straight to the loopback port. A TLS hop between two threads of one
/// process would authenticate nothing, and it would fail on
/// exactly the certificates operators make (the client would have to dial a name the certificate
/// holds and trust its CA, while a wildcard bind is only reachable as `127.0.0.1` / `localhost`,
/// which a certificate for the gateway's network name does not cover); and there, the bridge's
/// (re)connects never wait for a slot behind whatever the network sends the public port. The port is a
/// specific loopback bind (it can't be shadowed later) under the same login, and loopback is the trust
/// boundary the policy already draws: a local process that goes around the front end gains no access the
/// public port does not give.
pub(crate) fn start(checked: Checked, limits: front::Limits) -> Result<EmbeddedBroker, BrokerError> {
    let Checked { listen, login, tls } = checked;
    let not_started = |why: String| BrokerError::Start { listen, why };
    // BSD lets a wildcard bind stand next to another process's specific one, and a local client would
    // then reach the other: so the loopback address has to be free as well.
    let public = connect_addr(listen);
    if public != listen {
        bind_port(public)?;
    }
    let listener = bind_port(listen)?;
    let what = format!(
        "{}, {}",
        if tls.is_some() { "TLS" } else { "plain MQTT" },
        if login.is_some() {
            "login required"
        } else {
            "anonymous, loopback only"
        },
    );

    let (stop, stopped) = oneshot::channel::<()>();
    let (started, start) = mpsc::channel::<Result<SocketAddr, String>>();
    let serve = async move {
        let bound = async {
            let (server, local) = server::bind(login).await.map_err(|e| e.to_string())?;
            listener.set_nonblocking(true).map_err(|e| e.to_string())?;
            let listener = TcpListener::from_std(listener).map_err(|e| e.to_string())?;
            Ok((server, local, listener))
        };
        let (server, local, listener) = match bound.await {
            Ok(bound) => bound,
            Err(why) => {
                let _ = started.send(Err(why));
                return;
            }
        };
        let _ = started.send(Ok(local));
        tokio::select! {
            () = front::serve(listener, tls.map(|id| id.acceptor), local, limits) => {}
            ended = server.run() => tracing::warn!("the embedded MQTT broker ended: {ended:?}"),
            _ = stopped => {}
        }
    };
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| not_started(e.to_string()))?;
    let thread = std::thread::Builder::new()
        .name("mqtt-broker".into())
        // The runtime ends with the thread, and with it the connections' tasks and their sockets.
        .spawn(move || runtime.block_on(serve))
        .map_err(|e| not_started(format!("starting its thread: {e}")))?;
    let local = start
        .recv()
        .unwrap_or_else(|_| Err("its thread ended".into()))
        .map_err(not_started)?;
    // Say where the loopback port is, so it is no surprise in `ss -ltn`.
    tracing::info!("embedded MQTT broker on {listen} ({what}); behind it on loopback: {local}");
    Ok(EmbeddedBroker {
        local,
        stop: Some(stop),
        thread: Some(thread),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::time::Duration;

    use rumqttc::{Client, Connection, ConnectionError, Event as MqttEvent, Incoming, MqttOptions, QoS};

    use crate::link::options;
    use crate::tls::{self, test_pki};
    use front::test_peer::closed_within;

    fn creds() -> Credentials {
        Credentials {
            user: "ops".into(),
            password: "s3cret".into(),
        }
    }

    #[test]
    fn connect_addr_maps_unspecified_to_loopback() {
        let a = |s: &str| s.parse::<SocketAddr>().unwrap();
        assert_eq!(connect_addr(a("0.0.0.0:1883")), a("127.0.0.1:1883"));
        assert_eq!(connect_addr(a("[::]:1884")), a("[::1]:1884"));
        assert_eq!(connect_addr(a("192.168.1.5:1883")), a("192.168.1.5:1883"));
        assert_eq!(connect_addr(a("127.0.0.1:1883")), a("127.0.0.1:1883"));
    }

    /// Every cell of the access-policy table (see [`access`]).
    #[test]
    fn broker_access_policy_matrix() {
        let a = |s: &str| s.parse::<SocketAddr>().unwrap();
        let loopback = [
            "127.0.0.1:1883",
            "127.8.9.10:1883",
            "[::1]:1883",
            "[::ffff:127.0.0.1]:1883",
        ];
        let network = ["0.0.0.0:1883", "[::]:1883", "192.168.1.5:1883", "10.0.0.1:2000"];
        let transports = [(false, false), (false, true), (true, false), (true, true)];

        // Loopback: anonymous without a login, the login enforced with one; TLS optional, the
        // plaintext waiver irrelevant, never a warning.
        for l in loopback {
            for (tls, allow) in transports {
                let open = access(a(l), None, tls, allow).unwrap();
                assert!(open.login.is_none() && !open.clear_text, "{l}");
                let closed = access(a(l), Some(&creds()), tls, allow).unwrap();
                assert_eq!(closed.login, Some(creds()), "{l}");
                assert!(!closed.clear_text, "{l}");
            }
        }

        for l in network {
            // No login: refused whatever the transport; without TLS (and no waiver) it wants both.
            for (tls, allow) in transports {
                let refusal = access(a(l), None, tls, allow).err().unwrap();
                assert!(refusal.no_login, "{refusal}");
                assert_eq!(refusal.no_tls, !tls && !allow, "{refusal}");
                assert_eq!(
                    refusal.to_string().contains("a login and TLS"),
                    refusal.no_tls,
                    "{refusal}"
                );
            }
            // Login, no TLS, no waiver: refused.
            let refusal = access(a(l), Some(&creds()), false, false).err().unwrap();
            assert!(!refusal.no_login && refusal.no_tls, "{refusal}");
            assert!(refusal.to_string().contains("clear text"), "{refusal}");
            // Login + TLS: served, no warning.
            let served = access(a(l), Some(&creds()), true, false).unwrap();
            assert_eq!(served.login, Some(creds()));
            assert!(!served.clear_text);
            // Login + explicit waiver: served, with the clear-text warning.
            let served = access(a(l), Some(&creds()), false, true).unwrap();
            assert_eq!(served.login, Some(creds()));
            assert!(served.clear_text, "plain MQTT off loopback is announced");
        }
    }

    /// A retained message from one client to another, through the public port and the loopback one.
    #[test]
    fn embedded_broker_roundtrip() {
        let addr = free_addr();
        let broker = plain_broker(addr, None).expect("broker up");
        assert!(
            broker.local.ip().is_loopback() && broker.local != addr,
            "{} is behind the front end",
            broker.local
        );
        for (i, port) in [addr.port(), broker.local.port()].into_iter().enumerate() {
            let (client, mut conn) = session(&format!("c{i}"), &plain("127.0.0.1", port), None);
            assert!(round_trip(&client, &mut conn, &format!("tower/test/{i}")));
        }
        let (client, mut conn) = session("later", &plain("127.0.0.1", addr.port()), None);
        client.subscribe("tower/test/+", QoS::AtLeastOnce).unwrap();
        assert_eq!(topics(&mut conn, 2), ["tower/test/0", "tower/test/1"]);
    }

    /// A subscriber to the whole tree gets all that is retained, at any QoS: more than the topics of a full
    /// network, and more than the window of unacknowledged messages. A cleared topic is gone.
    #[test]
    fn embedded_broker_hands_out_every_retained_topic() {
        const TOPICS: usize = 1000;
        let addr = free_addr();
        let _broker = plain_broker(addr, None).unwrap();
        let target = plain("127.0.0.1", addr.port());
        let (writer, mut conn) = session("writer", &target, None);
        // Beside the connection: its request channel is shorter than this.
        let filling = std::thread::spawn(move || {
            for i in 0..TOPICS {
                let topic = format!("tower/nodes/n{}/state/p{}", i / 25, i % 25);
                writer
                    .publish(topic, QoS::AtLeastOnce, true, b"1".as_slice())
                    .unwrap();
            }
            writer
                .publish("tower/nodes/n0/state/p0", QoS::AtLeastOnce, true, b"".as_slice())
                .unwrap();
            writer
        });
        let mut acks = 0;
        while acks <= TOPICS {
            match conn.recv_timeout(WAIT).expect("the broker takes them all") {
                Ok(MqttEvent::Incoming(Incoming::PubAck(_))) => acks += 1,
                Ok(_) => {}
                Err(e) => panic!("{e}"),
            }
        }
        let _writer = filling.join().unwrap();

        for qos in [QoS::AtMostOnce, QoS::AtLeastOnce] {
            let (reader, mut conn) = session(&format!("reader-{qos:?}"), &target, None);
            reader.subscribe("tower/nodes/#", qos).unwrap();
            let mut got = std::collections::BTreeSet::new();
            while got.len() < TOPICS - 1 {
                match conn.recv_timeout(WAIT) {
                    Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) => {
                        assert!(p.retain, "{}", p.topic);
                        got.insert(p.topic);
                    }
                    Ok(Ok(_)) => {}
                    other => panic!("{} of {TOPICS} at {qos:?}, then {other:?}", got.len()),
                }
            }
            assert!(!got.contains("tower/nodes/n0/state/p0"), "it was cleared");
        }
    }

    /// However many subscriptions of a client match, it gets one copy, with the highest QoS of them, and so
    /// does every other client. With one subscription less it still does.
    #[test]
    fn embedded_broker_sends_a_client_one_copy() {
        let addr = free_addr();
        let _broker = plain_broker(addr, None).unwrap();
        let target = plain("127.0.0.1", addr.port());
        let (writer, mut acks) = session("writer", &target, None);
        std::thread::spawn(move || while acks.recv().is_ok_and(|e| e.is_ok()) {});
        let click = "tower/nodes/0x0000ab10/event/button";
        let mut readers = ["one", "other"].map(|id| session(id, &target, None));
        for (reader, conn) in &mut readers {
            for (filter, qos) in [
                ("tower/#", QoS::AtMostOnce),
                ("tower/nodes/+/event/button", QoS::AtLeastOnce),
                ("tower/nodes/+/event/#", QoS::AtMostOnce),
            ] {
                reader.subscribe(filter, qos).unwrap();
            }
            for _ in 0..3 {
                until(conn, |p| matches!(p, Incoming::SubAck(_)));
            }
        }
        let click_then_end = || {
            for (topic, payload) in [(click, "1"), (click, "2"), ("tower/end", "")] {
                writer.publish(topic, QoS::AtLeastOnce, false, payload).unwrap();
            }
        };
        click_then_end();
        for (reader, conn) in &mut readers {
            assert_eq!(
                to_the_end(conn),
                [1, 2].map(|n| (n.to_string(), QoS::AtLeastOnce))
            );
            reader.unsubscribe("tower/nodes/+/event/button").unwrap();
            until(conn, |p| matches!(p, Incoming::UnsubAck(_)));
        }
        click_then_end();
        for (_, conn) in &mut readers {
            assert_eq!(to_the_end(conn), [1, 2].map(|n| (n.to_string(), QoS::AtMostOnce)));
        }
    }

    /// The bind-conflict path: a port someone else owns must fail startup loudly instead of
    /// announcing a broker and silently connecting to the squatter.
    #[test]
    fn embedded_broker_refuses_an_occupied_port() {
        let squatter = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = squatter.local_addr().unwrap();
        let e = plain_broker(addr, None).expect_err("an occupied port fails startup");
        assert!(
            matches!(e, BrokerError::Bind { listen, .. } if listen == addr),
            "{e}"
        );
    }

    /// Auth end-to-end: an auth-enabled embedded broker admits the configured login and
    /// drops an anonymous client.
    #[test]
    fn embedded_broker_enforces_credentials() {
        let addr = free_addr();
        let _broker = plain_broker(addr, Some(&creds())).expect("broker up");

        let connack = |c: Option<&Credentials>, id: &str| -> bool {
            connect_once(options(id.into(), &plain("127.0.0.1", addr.port()), c), WAIT).is_ok()
        };
        assert!(connack(Some(&creds()), "authed"), "the configured login connects");
        assert!(!connack(None, "anon"), "anonymous is refused");
        for (user, password) in [
            ("ops", "nope"),
            ("ops", ""),
            ("nobody", "s3cret"),
            ("ops", "s3cret2"),
        ] {
            let wrong = Credentials {
                user: user.into(),
                password: password.into(),
            };
            assert!(!connack(Some(&wrong), "wrong"), "{user}, {password}: refused");
        }
    }

    /// A login given to a broker that asks for none (a loopback one) does no harm.
    #[test]
    fn embedded_broker_without_a_login_takes_any() {
        let addr = free_addr();
        let _broker = plain_broker(addr, None).expect("broker up");
        session("c", &plain("127.0.0.1", addr.port()), Some(&creds()));
    }

    /// The last will of a client that is gone without a word.
    #[test]
    fn embedded_broker_publishes_a_last_will() {
        let addr = free_addr();
        let _broker = plain_broker(addr, None).expect("broker up");
        let target = plain("127.0.0.1", addr.port());
        let (other, mut others) = session("other", &target, None);
        other.subscribe("tower/gateway/+", QoS::AtLeastOnce).unwrap();
        // Served: so the subscription is in place.
        assert!(round_trip(&other, &mut others, "tower/here"));

        let mut opts = options("dying".into(), &target, None);
        let will = ("tower/gateway/status", b"offline".as_slice());
        opts.set_last_will(rumqttc::LastWill::new(will.0, will.1, QoS::AtLeastOnce, true));
        drop(connect_once(opts, WAIT).expect("a client"));
        assert_eq!(next_publish(&mut others, will.0), will.1);
    }

    fn plain(host: &str, port: u16) -> Target {
        Target {
            host: host.into(),
            port,
            tls: None,
        }
    }

    /// A free port on loopback (a fixed one would collide across parallel CI runs).
    fn free_addr() -> SocketAddr {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.local_addr().unwrap()
    }

    /// How long a test client waits for a CONNACK that should come (generous for slow CI).
    const WAIT: Duration = Duration::from_secs(10);

    /// Connect one client and wait up to `wait` for its CONNACK: the live session, or the first
    /// connection error (`None`: no answer in time).
    ///
    /// Every wait here runs to the deadline in one `recv_timeout`: a timeout drops rumqttc's
    /// poll future, and with it a connect still in progress, so short slices restart the connect
    /// forever once it takes longer than a slice (Windows spends about 2 s on the refused `::1`
    /// before it tries `127.0.0.1` for `localhost`).
    fn connect_once(
        opts: MqttOptions,
        wait: Duration,
    ) -> Result<(Client, Connection), Option<Box<ConnectionError>>> {
        let (client, mut conn) = Client::new(opts, 10);
        let deadline = std::time::Instant::now() + wait;
        while std::time::Instant::now() < deadline {
            match conn.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())) {
                Ok(Ok(MqttEvent::Incoming(Incoming::ConnAck(_)))) => return Ok((client, conn)),
                Ok(Err(e)) => return Err(Some(Box::new(e))),
                _ => {}
            }
        }
        Err(None)
    }

    /// [`connect_once`] for a client that has to get in.
    fn session(id: &str, target: &Target, login: Option<&Credentials>) -> (Client, Connection) {
        connect_once(options(id.into(), target, login), WAIT).unwrap_or_else(|e| panic!("{id}: {e:?}"))
    }

    /// The topics of the next messages until `count` different ones came, in order. One may come twice: a
    /// message that is retained while its topic is subscribed to is both a new one and a kept one.
    fn topics(conn: &mut Connection, count: usize) -> Vec<String> {
        let mut topics = std::collections::BTreeSet::new();
        while topics.len() < count {
            match conn.recv_timeout(WAIT) {
                Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) => {
                    topics.insert(p.topic);
                }
                Ok(Ok(_)) => {}
                other => panic!("{topics:?}, then {other:?}"),
            }
        }
        topics.into_iter().collect()
    }

    /// Reads until `done` says that a packet is the one.
    fn until(conn: &mut Connection, done: impl Fn(&Incoming) -> bool) {
        loop {
            match conn.recv_timeout(WAIT) {
                Ok(Ok(MqttEvent::Incoming(packet))) if done(&packet) => return,
                Ok(Ok(_)) => {}
                other => panic!("{other:?}"),
            }
        }
    }

    /// The messages before the one on `tower/end`.
    fn to_the_end(conn: &mut Connection) -> Vec<(String, QoS)> {
        let mut got = Vec::new();
        loop {
            match conn.recv_timeout(WAIT) {
                Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) if p.topic == "tower/end" => return got,
                Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) => {
                    got.push((String::from_utf8(p.payload.to_vec()).unwrap(), p.qos));
                }
                Ok(Ok(_)) => {}
                other => panic!("{got:?}, then {other:?}"),
            }
        }
    }

    /// The payload of the next message on `topic`.
    fn next_publish(conn: &mut Connection, topic: &str) -> Vec<u8> {
        loop {
            match conn.recv_timeout(WAIT) {
                Ok(Ok(MqttEvent::Incoming(Incoming::Publish(p)))) if p.topic == topic => {
                    return p.payload.to_vec();
                }
                Ok(Ok(_)) => {}
                other => panic!("no message on {topic}: {other:?}"),
            }
        }
    }

    /// A retained publish comes back through a subscription on the same session.
    fn round_trip(client: &Client, conn: &mut Connection, topic: &str) -> bool {
        client.subscribe(topic, QoS::AtLeastOnce).unwrap();
        client
            .publish(topic, QoS::AtLeastOnce, true, b"hi".as_slice())
            .unwrap();
        next_publish(conn, topic) == b"hi"
    }

    /// A client [`Target`] for a broker with the test PKI's server identity: `ca` trusts the test
    /// CA, `identity` presents the client certificate.
    fn tls_target(pki: &test_pki::Pki, spec: &str, ca: bool, identity: bool) -> Target {
        tls::resolve(&Server {
            address: spec.into(),
            tls: false,
            ca: ca.then(|| pki.ca_pem.clone()),
            identity: identity.then(|| test_pki::identity(&pki.client_p12)),
        })
        .unwrap()
    }

    /// An embedded broker on `listen`, without TLS.
    fn plain_broker(listen: SocketAddr, login: Option<&Credentials>) -> Result<EmbeddedBroker, BrokerError> {
        let embedded = Embedded {
            listen: Some(listen),
            ..Embedded::default()
        };
        start(embedded.check(login).unwrap(), front::Limits::DEFAULT)
    }

    /// An embedded TLS broker on a free loopback port, serving the identity in `p12` (the test PKI's
    /// `server_p12` is for `localhost` and `127.0.0.1`), and its address.
    fn tls_broker(
        p12: &Path,
        login: Option<&Credentials>,
        limits: front::Limits,
    ) -> (EmbeddedBroker, SocketAddr) {
        let addr = free_addr();
        let embedded = Embedded {
            listen: Some(addr),
            identity: Some(test_pki::identity(p12)),
            allow_plaintext: false,
        };
        let broker = start(embedded.check(login).unwrap(), limits).expect("TLS broker confirmed listening");
        (broker, addr)
    }

    /// `mqtts://127.0.0.1:PORT`: the address a TLS test client dials when the name does not
    /// matter (by IP, so Windows does not first spend 2 s on a refused `::1` for `localhost`).
    fn mqtts(addr: SocketAddr) -> String {
        format!("mqtts://127.0.0.1:{}", addr.port())
    }

    /// Topics in any alphabet, and with parts a broker looks at twice. One that is no topic at all (a
    /// wildcard, nothing) closes nobody's connection but its publisher's.
    #[test]
    fn embedded_broker_takes_any_topic() {
        let addr = free_addr();
        let _broker = plain_broker(addr, None).expect("broker up");
        let target = plain("127.0.0.1", addr.port());
        let (other, mut others) = session("other", &target, None);
        for topic in [
            "čidlo/teplota",
            "ñ",
            "🙂/x",
            "tower//a/",
            "/tower?x=1",
            "$tower/x",
        ] {
            assert!(round_trip(&other, &mut others, topic), "{topic}");
        }
        for topic in ["tower/+/x", "#", ""] {
            let (client, mut conn) = session("odd", &target, None);
            // rumqttc checks a topic of its own publishes, not that of a last will.
            let _ = client.try_publish(topic, QoS::AtLeastOnce, true, b"1".as_slice());
            while let Ok(Ok(_)) = conn.recv_timeout(Duration::from_millis(200)) {}
            let mut will = options("will".into(), &target, None);
            will.set_last_will(rumqttc::LastWill::new(
                topic,
                b"gone".as_slice(),
                QoS::AtMostOnce,
                true,
            ));
            drop(connect_once(will, WAIT));
        }
        assert!(
            round_trip(&other, &mut others, "tower/still/here"),
            "the others are served"
        );
        // Nothing was kept under a name that is a filter.
        let (late, mut conn) = session("late", &target, None);
        late.subscribe("#", QoS::AtLeastOnce).unwrap();
        assert_eq!(
            topics(&mut conn, 6),
            [
                "/tower?x=1",
                "tower//a/",
                "tower/still/here",
                "ñ",
                "čidlo/teplota",
                "🙂/x"
            ],
            "`#` is everything but the topics under `$`"
        );
    }

    /// MQTT over TLS end to end through the real embedded broker and its front end, against
    /// a throwaway CA and a server identity for `localhost` + `127.0.0.1` minted for this test
    /// (`tls::test_pki`), on ephemeral loopback ports. Covers what an operator can get wrong: a
    /// trusted CA connects (by name and by IP) and carries data; no CA (OS roots only) is an
    /// untrusted certificate; a certificate for another name is a hostname mismatch. Also: the
    /// gateway's own client has plain MQTT behind the public port.
    #[test]
    fn embedded_broker_tls_round_trip() {
        let pki = test_pki::make();
        let (broker, addr) = tls_broker(&pki.server_p12, None, front::Limits::DEFAULT);
        let port = addr.port();
        let own = broker.local;

        // Trusted CA: by DNS name and by IP address (both are in the certificate), with and
        // without a client identity (the front end's native-tls acceptor never asks for one, so
        // this proves the identity loads and the handshake still completes).
        for (i, (host, identity)) in [("localhost", false), ("127.0.0.1", false), ("localhost", true)]
            .into_iter()
            .enumerate()
        {
            let spec = format!("mqtts://{host}:{port}");
            let (client, mut conn) = connect_once(
                options("tls-ok".into(), &tls_target(&pki, &spec, true, identity), None),
                WAIT,
            )
            .unwrap_or_else(|e| panic!("{spec} (identity {identity}): {e:?}"));
            assert!(
                round_trip(&client, &mut conn, &format!("tower/tls/{i}")),
                "{spec}: data over TLS"
            );
        }

        // No CA given: the OS roots don't know the test CA.
        let spec = format!("mqtts://localhost:{port}");
        match connect_once(
            options(
                "tls-untrusted".into(),
                &tls_target(&pki, &spec, false, false),
                None,
            ),
            WAIT,
        ) {
            Err(Some(e)) if matches!(*e, ConnectionError::Tls(_)) => eprintln!("untrusted, as expected: {e}"),
            Ok(_) => panic!("a certificate from an unknown CA must be refused"),
            Err(e) => panic!("expected a TLS error for an untrusted certificate, got {e:?}"),
        }

        // The gateway's own way in: plain MQTT on its loopback listener.
        let (client, mut conn) =
            connect_once(options("own".into(), &plain("127.0.0.1", own.port()), None), WAIT)
                .expect("the loopback port takes plain MQTT");
        assert!(round_trip(&client, &mut conn, "tower/own"));

        // A trusted CA but a certificate for another name: the hostname check stays on.
        let (_other, addr2) = tls_broker(&pki.other_p12, None, front::Limits::DEFAULT);
        let port2 = addr2.port();
        let spec = format!("mqtts://localhost:{port2}");
        match connect_once(
            options("tls-mismatch".into(), &tls_target(&pki, &spec, true, false), None),
            WAIT,
        ) {
            Err(Some(e)) if matches!(*e, ConnectionError::Tls(_)) => {
                eprintln!("name mismatch, as expected: {e}")
            }
            Ok(_) => panic!("a certificate for tower.invalid must not pass for localhost"),
            Err(e) => panic!("expected a TLS error for a hostname mismatch, got {e:?}"),
        }
    }

    /// A TLS embedded broker keeps its login on both ways in: the TLS port and the plain loopback one
    /// behind it refuse an anonymous client and admit the login (no anonymous side door).
    #[test]
    fn embedded_broker_tls_enforces_the_login_on_every_listener() {
        let pki = test_pki::make();
        let (broker, addr) = tls_broker(&pki.server_p12, Some(&creds()), front::Limits::DEFAULT);
        let targets = [
            tls_target(&pki, &mqtts(addr), true, false),
            plain("127.0.0.1", broker.local.port()),
        ];
        for (i, target) in targets.iter().enumerate() {
            let url = target.url();
            let anon = connect_once(options(format!("anon-{i}"), target, None), WAIT);
            assert!(anon.is_err(), "{url}: anonymous is refused");
            let authed = connect_once(options(format!("authed-{i}"), target, Some(&creds())), WAIT);
            assert!(authed.is_ok(), "{url}: the login connects");
        }
    }

    /// A peer that connects and never starts its handshake keeps nobody else out:
    /// another client completes a TLS session and a round trip while the staller still holds its
    /// handshake: the deadline is far beyond the test, so the staller was not just reaped first.
    #[test]
    fn embedded_broker_tls_serves_others_while_a_handshake_stalls() {
        let pki = test_pki::make();
        let limits = front::Limits {
            opening: Duration::from_secs(3600),
            ..front::Limits::DEFAULT
        };
        let (_broker, addr) = tls_broker(&pki.server_p12, Some(&creds()), limits);
        let mut staller = std::net::TcpStream::connect(addr).unwrap();
        let target = tls_target(&pki, &mqtts(addr), true, false);
        let (client, mut conn) = connect_once(options("tls-next".into(), &target, Some(&creds())), WAIT)
            .expect("a TLS client gets in past the stalled handshake");
        assert!(round_trip(&client, &mut conn, "tower/stall"), "data over TLS");
        assert!(
            closed_within(&mut staller, Duration::from_millis(100)).is_none(),
            "the staller still holds its handshake"
        );
    }

    /// Plain MQTT on the TLS port gets no session: the front end forwards nothing before a
    /// finished handshake. OpenSSL and SChannel reject the first byte; Security.framework reads
    /// it as the header of a record it then waits for, so the (shortened) deadline closes it.
    #[test]
    fn embedded_broker_tls_refuses_plain_mqtt() {
        use std::io::Write;

        // CONNECT, MQTT 3.1.1, clean session, keep-alive 60 s, client id "x": anonymous, which
        // this broker (loopback, no login) would answer with a CONNACK if it ever saw it.
        const CONNECT: [u8; 15] = [0x10, 13, 0, 4, b'M', b'Q', b'T', b'T', 4, 0x02, 0, 60, 0, 1, b'x'];
        const CONNACK: u8 = 0x20;

        let pki = test_pki::make();
        let limits = front::Limits {
            opening: Duration::from_secs(1),
            ..front::Limits::DEFAULT
        };
        let (_broker, addr) = tls_broker(&pki.server_p12, None, limits);
        let mut peer = std::net::TcpStream::connect(addr).unwrap();
        peer.write_all(&CONNECT).unwrap();
        let got = closed_within(&mut peer, WAIT).expect("the front end closes a plain MQTT connection");
        assert_ne!(got.first(), Some(&CONNACK), "no CONNACK: {got:02x?}");
    }

    /// The broker stops with its handle: both ports close, and so does every connection (a stalled
    /// handshake, a live session), so nothing outlives the gateway.
    #[test]
    fn embedded_broker_stops_on_drop() {
        let pki = test_pki::make();
        let (broker, addr) = tls_broker(&pki.server_p12, None, front::Limits::DEFAULT);
        let mut staller = std::net::TcpStream::connect(addr).unwrap();
        let target = tls_target(&pki, &mqtts(addr), true, false);
        let (_client, mut conn) =
            connect_once(options("tls-live".into(), &target, None), WAIT).expect("a TLS session");
        let local = broker.local;
        drop(broker);
        assert!(
            closed_within(&mut staller, WAIT).is_some(),
            "the stalled handshake is closed"
        );
        assert!(
            matches!(conn.recv_timeout(WAIT), Ok(Err(_))),
            "the TLS session is closed"
        );
        for port in [addr, local] {
            assert!(
                std::net::TcpStream::connect_timeout(&port, WAIT).is_err(),
                "nothing listens on {port} any more"
            );
        }
    }
}
