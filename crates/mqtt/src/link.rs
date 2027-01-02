//! The bridge's own connection to its broker, over rumqttc's **synchronous** client: its `Connection`
//! drives the whole event loop on a plain thread ([`run`]). The one code path for every broker: to an
//! embedded one it goes over localhost TCP. Also what every MQTT client of ours has in common
//! ([`options`], [`error_text`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use rumqttc::{
    Client, ConnectReturnCode, Connection, ConnectionError, Disconnect, Event as MqttEvent, EventLoop,
    Incoming, LastWill, MqttOptions, MqttState, Outgoing, Publish, QoS, Request, TlsConfiguration, Transport,
};

use crate::engine::Input;
use crate::login::Credentials;
use crate::payload;
use crate::publisher::BACKLOG_CAP;
use crate::tls::{Target, handshake_hint};
use crate::topics;

/// Largest MQTT packet (remaining length: topic + payload) any TOWER link *sends*, and the
/// largest the embedded broker takes; the two must agree, because a broker answers an
/// oversized publish by dropping the publisher's whole connection. The gateway's own
/// traffic is tiny (the biggest message, a full 16-node `node_list` reply, is ~3 KB).
pub const MAX_PAYLOAD: usize = 64 * 1024;

/// Largest packet a TOWER client *accepts*. Deliberately ≥ [`MAX_PAYLOAD`] (everything the
/// embedded broker forwards is receivable) with headroom for external brokers that don't
/// cap payloads: rumqttc answers an oversized inbound packet by dropping the connection, so
/// a 20 KiB publish on a subscribed command topic used to kill the gateway's link (last-will
/// "offline") and, retained, kill it again on every reconnect, forever.
pub const MAX_INCOMING: usize = 1024 * 1024;

/// rumqttc request-channel depth (publishes/subscribes waiting for the event loop).
const REQUEST_CAP: usize = 100;

// Clients must accept everything the embedded broker forwards.
const _: () = assert!(MAX_INCOMING >= MAX_PAYLOAD);

/// Client options shared by the bridge and every client of ours: keep-alive, the
/// packet-size caps (see [`MAX_PAYLOAD`] / [`MAX_INCOMING`]), TLS when the target has a
/// connector, and the login, if any. rumqttc dials `target.host` and hands the same string to
/// the TLS stack as the name the broker's certificate must hold: what the operator typed is
/// what gets verified.
pub fn options(client_id: String, target: &Target, creds: Option<&Credentials>) -> MqttOptions {
    let mut opts = MqttOptions::new(client_id, target.host.clone(), target.port);
    opts.set_keep_alive(Duration::from_secs(15));
    opts.set_max_packet_size(MAX_INCOMING, MAX_PAYLOAD);
    if let Some(connector) = &target.tls {
        opts.set_transport(Transport::tls_with_config(TlsConfiguration::NativeConnector(
            connector.clone(),
        )));
    }
    if let Some(c) = creds {
        opts.set_credentials(c.user.clone(), c.password.clone());
    }
    opts
}

/// The bridge's client. Its last will publishes `gateway/status = offline` (retained), so
/// subscribers see a dead gateway without any timeout logic of their own.
pub(crate) fn client(
    target: &Target,
    login: Option<&Credentials>,
    client_id: String,
    prefix: &str,
) -> (Client, Connection) {
    let mut opts = options(client_id, target, login);
    opts.set_last_will(LastWill::new(
        topics::gateway_status(prefix),
        serde_json::to_vec(&payload::Status::offline()).unwrap_or_default(),
        QoS::AtLeastOnce,
        true,
    ));
    Client::new(opts, REQUEST_CAP)
}

/// What the bridge and the thread of its connection ([`run`]) tell each other.
#[derive(Default)]
pub(crate) struct Shared {
    /// The bridge ends: set before its engine does.
    pub stopping: AtomicBool,
    /// The broker has taken the connection, so the last messages have a way out. Set before `stopping` is
    /// read, as the bridge's end sets `stopping` before it reads this: a connection that comes up just
    /// then is known to one of the two, and is either left at once or waited for.
    pub up: AtomicBool,
}

/// Drive the rumqttc connection loop, translating broker events into engine inputs.
/// rumqttc reconnects internally; we report link edges and, while the link is down
/// (including *before the first connect*), each distinct connect error once, so a wrong
/// password, an untrusted certificate or an unreachable broker is visible instead of failing
/// silently forever. `host` is what the client dials (named in the TLS handshake hint). Runs
/// until the engine hangs up.
///
/// Once [`Shared::stopping`] is set (the bridge ends, and the broker may live on for another one) it runs until the
/// client's Disconnect is out, whatever became of the engine, or the link is down. It does not dial again
/// then: a new connection would leave its last will behind.
///
/// **What was on its way when the link broke is sent again.** rumqttc keeps the publishes the broker
/// had not acknowledged, and those it had not sent yet, but only for a session the broker resumes;
/// ours start clean, so it throws them away on the next CONNACK: up to half a minute of them when a
/// cut goes unnoticed until the keep-alive. So the ones nobody publishes again ([`send_again`]) are
/// set aside on every error and handed back once the link is up, ahead of what the engine publishes
/// then and one at a time ([`hand_back`]). One that had arrived and only lost its acknowledgement
/// arrives twice, as QoS 1 allows.
pub(crate) fn run(
    mut connection: Connection,
    input: Sender<Input>,
    host: &str,
    prefix: &str,
    Shared { stopping, up }: &Shared,
) {
    let mut was_up = false;
    let mut last_err: Option<String> = None;
    let mut unsent: VecDeque<Publish> = VecDeque::new();
    loop {
        if was_up {
            hand_back(&mut connection.eventloop, &mut unsent);
        }
        let handed_back = !connection.eventloop.pending.is_empty();
        // An error of `recv` itself: every client handle is gone.
        let Ok(event) = connection.recv() else { return };
        if matches!(event, Ok(MqttEvent::Incoming(Incoming::ConnAck(_)))) {
            up.store(true, Ordering::SeqCst);
        }
        let leaving = stopping.load(Ordering::SeqCst);
        let ok = match event {
            Ok(MqttEvent::Outgoing(Outgoing::Disconnect)) => return await_hang_up(connection),
            // Connected only now that the bridge ends: leave at once and in order, ahead of what is
            // queued. By now it may be older than what the next bridge published.
            Ok(MqttEvent::Incoming(Incoming::ConnAck(_))) if leaving => {
                up.store(false, Ordering::SeqCst);
                connection
                    .eventloop
                    .pending
                    .push_front(Request::Disconnect(Disconnect));
                true
            }
            Err(_) if leaving => {
                up.store(false, Ordering::SeqCst);
                return;
            }
            Ok(MqttEvent::Incoming(Incoming::ConnAck(_))) => {
                was_up = true;
                last_err = None;
                input.send(Input::MqttUp).is_ok()
            }
            Ok(MqttEvent::Incoming(Incoming::Publish(p))) => input
                .send(Input::MqttIn {
                    topic: p.topic.clone(),
                    payload: p.payload.to_vec(),
                    // A stored retained message replayed on (re)subscribe: the engine
                    // refuses to run those as commands (live deliveries carry retain=0).
                    retain: p.retain,
                })
                .is_ok(),
            Ok(_) => true,
            Err(e) => {
                up.store(false, Ordering::SeqCst);
                set_aside(&mut connection.eventloop, &mut unsent, handed_back, prefix);
                // A link that breaks again and again must not pile them up.
                let over = unsent.len().saturating_sub(BACKLOG_CAP);
                unsent.drain(..over);
                let error = error_text(&e, host);
                let ok = if was_up || last_err.as_deref() != Some(error.as_str()) {
                    was_up = false;
                    last_err = Some(error.clone());
                    input.send(Input::MqttDown { error }).is_ok()
                } else {
                    true
                };
                // Don't spin on a refused broker: rumqttc retries on the next iteration. (A bridge that
                // ends wakes the thread.)
                std::thread::park_timeout(Duration::from_secs(1));
                ok && !stopping.load(Ordering::SeqCst)
            }
        };
        // The engine ends before its last messages are out.
        if !ok && !leaving {
            return;
        }
    }
}

/// After the Disconnect: read on until the broker hangs up, or (rmqtt leaves that to the client) until it
/// has acknowledged every publish and says nothing more, a second at the most. A command that still
/// arrives is acknowledged, and the broker ignores that. A socket closed on our side with something unread
/// in it would be reset, and the last publishes, or the Disconnect itself, could go with it.
///
/// Nothing may go out behind the Disconnect: a bridge that connected only at its end still has its nodes in
/// the queue, and rmqtt would keep them. rumqttc would send them, unless a publish of its own waits for a
/// packet id: so one does, for an id that no acknowledgement has.
fn await_hang_up(mut connection: Connection) {
    const QUIET: Duration = Duration::from_millis(50);
    connection.eventloop.state.collision = Some(Publish::new("", QoS::AtLeastOnce, ""));
    let end = Instant::now() + Duration::from_secs(1);
    while let Some(left) = end.checked_duration_since(Instant::now()) {
        let acknowledged = connection.eventloop.state.inflight() == 0;
        let wait = if acknowledged { left.min(QUIET) } else { left };
        let Ok(Ok(_)) = connection.recv_timeout(wait) else {
            return;
        };
    }
}

/// Give the event loop the oldest publish of a broken link, once it has none to send and the broker
/// has room for one more. rumqttc sends what is in `pending` without looking at that itself: with
/// its window full, or with a publish waiting for its packet id to come free (it keeps a single
/// one, the next takes its place), the publishes after it would be lost.
fn hand_back(eventloop: &mut EventLoop, unsent: &mut VecDeque<Publish>) {
    let room = eventloop.state.inflight() < eventloop.mqtt_options.inflight();
    if room && eventloop.state.collision.is_none() && eventloop.pending.is_empty() {
        eventloop.pending.extend(unsent.pop_front().map(Request::Publish));
    }
}

/// Move what a broken link cut off to `unsent`, in the order it was published: what the broker had
/// not acknowledged, the rest of an earlier cut (its next one `handed_back` to the event loop, or
/// not), and what was not sent yet. The next link starts from nothing: packet ids too, and without
/// the publish that waited for one, which rumqttc would keep and wait for on every later link.
fn set_aside(eventloop: &mut EventLoop, unsent: &mut VecDeque<Publish>, handed_back: bool, prefix: &str) {
    let state = MqttState::new(eventloop.mqtt_options.inflight(), false);
    let state = std::mem::replace(&mut eventloop.state, state);
    eventloop.state.events = state.events;
    let (mut lost, mut new): (VecDeque<Publish>, VecDeque<Publish>) = eventloop
        .pending
        .drain(..)
        .filter_map(|request| match request {
            Request::Publish(publish) => Some(publish),
            _ => None,
        })
        .partition(|publish| publish.pkid != 0);
    lost.extend(state.collision);
    if handed_back && lost.is_empty() {
        lost.extend(new.pop_front());
    }
    lost.append(unsent);
    lost.append(&mut new);
    lost.retain(|publish| send_again(publish, prefix));
    for publish in &mut lost {
        publish.pkid = 0;
    }
    *unsent = lost;
}

/// Whether a publish that a broken link cut off is sent again on the next one: the events and the
/// answers, and the clearing of a retained topic (a removed node's), which are published once. Not
/// the retained topics that are there: the engine publishes them all on every connect, and an older
/// value could come after them. Not the radio diagnostics, worthless by then. (The subscriptions
/// the engine makes again too.)
fn send_again(publish: &Publish, prefix: &str) -> bool {
    if publish.retain {
        publish.payload.is_empty()
    } else {
        !topics::is_diagnostic(prefix, &publish.topic)
    }
}

/// Why the connection to the broker at `host` failed, for a person: what a broker answers a refused
/// login with names a return code, and a failed TLS handshake gets its checklist.
pub fn error_text(error: &ConnectionError, host: &str) -> String {
    use ConnectReturnCode as Code;
    match error {
        ConnectionError::Tls(_) => format!("{error}{}", handshake_hint(host)),
        ConnectionError::ConnectionRefused(Code::BadUserNamePassword | Code::NotAuthorized) => {
            "the broker refuses the login (check the user name and the password)".into()
        }
        _ => error.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The bridge's connection to `target`, run on a thread of its own.
    fn bridged(target: &Target) -> (Client, std::sync::mpsc::Receiver<Input>) {
        let (client, connection) = Client::new(options("bridge".into(), target, None), REQUEST_CAP);
        let (input, inputs) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            run(connection, input, "127.0.0.1", "tower/", &Shared::default());
        });
        (client, inputs)
    }

    /// A link that breaks before the broker acknowledged: the event goes out again on the next
    /// one, the value of a retained topic does not (the engine publishes every one then).
    #[test]
    fn a_broken_link_loses_no_event() {
        use std::io::{Read, Write};
        let broker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = broker.local_addr().unwrap().port();
        let target = Target {
            host: "127.0.0.1".into(),
            port,
            tls: None,
        };
        let (client, inputs) = bridged(&target);

        // One session of a broker that acknowledges the CONNECT and nothing more: what came until
        // `last` was in it.
        let session = |last: &[u8], publish: &dyn Fn()| {
            let (mut peer, _) = broker.accept().unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut chunk = [0u8; 1024];
            assert!(peer.read(&mut chunk).unwrap() > 0, "the CONNECT");
            peer.write_all(&[0x20, 2, 0, 0]).unwrap();
            publish();
            let mut got = Vec::new();
            while !got.windows(last.len()).any(|w| w == last) {
                let n = peer.read(&mut chunk).expect("the rest of it");
                assert!(n > 0, "closed: {got:?}");
                got.extend_from_slice(&chunk[..n]);
            }
            got
        };
        let holds = |got: &[u8], what: &[u8]| got.windows(what.len()).any(|w| w == what);
        let event = "tower/nodes/0x0000ab12/event/button";
        let state = "tower/nodes/0x0000ab12/state/led";
        session(b"held", &|| {
            client
                .publish(state, QoS::AtLeastOnce, true, b"older".as_slice())
                .unwrap();
            client
                .publish(event, QoS::AtLeastOnce, false, b"held".as_slice())
                .unwrap();
        });
        let again = session(b"newer", &|| {
            client
                .publish(state, QoS::AtLeastOnce, true, b"newer".as_slice())
                .unwrap();
        });
        assert!(holds(&again, b"held"), "{}", String::from_utf8_lossy(&again));
        assert!(!holds(&again, b"older"), "{}", String::from_utf8_lossy(&again));
        let edges: Vec<_> = inputs
            .try_iter()
            .map(|i| match i {
                Input::MqttUp => "up",
                Input::MqttDown { .. } => "down",
                _ => "other",
            })
            .collect();
        assert!(edges.starts_with(&["up", "down", "up"]), "{edges:?}");
    }

    /// A link that breaks with the broker's window full and more publishes waiting: all of them go
    /// out again on the next one, in their order, though that broker takes its time with every
    /// acknowledgement (rumqttc alone loses some of them there: [`hand_back`]).
    #[test]
    fn a_broken_link_loses_none_of_many_events() {
        use std::io::{ErrorKind, Read, Write};
        const EVENTS: usize = 180;
        let broker = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let target = Target {
            host: "127.0.0.1".into(),
            port: broker.local_addr().unwrap().port(),
            tls: None,
        };
        let (client, _inputs) = bridged(&target);

        // One session: the payloads of the first `count` publishes, each acknowledged after `ack`
        // (`None`: never).
        let session = |count: usize, ack: Option<Duration>| {
            let (mut peer, _) = broker.accept().unwrap();
            let mut chunk = [0u8; 4096];
            assert!(peer.read(&mut chunk).unwrap() > 0, "the CONNECT");
            peer.write_all(&[0x20, 2, 0, 0]).unwrap();
            peer.set_read_timeout(Some(Duration::from_millis(1))).unwrap();
            let end = Instant::now() + Duration::from_secs(20);
            let (mut bytes, mut got, mut acks) = (Vec::new(), Vec::new(), VecDeque::new());
            while got.len() < count {
                assert!(Instant::now() < end, "{} of {count}: {got:?}", got.len());
                match peer.read(&mut chunk) {
                    Ok(0) => panic!("closed after {got:?}"),
                    Ok(n) => bytes.extend_from_slice(&chunk[..n]),
                    Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {}
                    Err(e) => panic!("{e}"),
                }
                // Every packet here is shorter than 128 bytes: one byte of length.
                while bytes.len() >= 2 && bytes.len() >= 2 + usize::from(bytes[1]) {
                    let packet: Vec<u8> = bytes.drain(..2 + usize::from(bytes[1])).collect();
                    if packet[0] >> 4 == 3 {
                        let id = 4 + usize::from(packet[3]);
                        acks.push_back((Instant::now(), [0x40, 2, packet[id], packet[id + 1]]));
                        got.push(String::from_utf8(packet[id + 2..].to_vec()).unwrap());
                    }
                }
                while let Some(ack) = ack
                    && let Some((_, puback)) = acks.pop_front_if(|(at, _)| at.elapsed() >= ack)
                {
                    peer.write_all(&puback).unwrap();
                }
            }
            got
        };
        let events: Vec<String> = (0..EVENTS).map(|i| format!("event {i}")).collect();
        let sent = events.clone();
        let publishing = std::thread::spawn(move || {
            for event in sent {
                client
                    .publish(
                        "tower/nodes/0x0000ab12/event/button",
                        QoS::AtLeastOnce,
                        false,
                        event,
                    )
                    .unwrap();
            }
            client
        });
        // The whole window, and the publisher has handed over the rest too.
        assert_eq!(session(100, None), events[..100]);
        let _client = publishing.join().unwrap();
        assert_eq!(session(EVENTS, Some(Duration::from_millis(250))), events);
    }
}
