//! A gateway that stops and another that starts on the same embedded broker, as TOWER Playground
//! switches Radio Dongles: what a client that stays connected sees, and what one that comes later
//! finds. The dongles are fakes; the broker, the threads and the MQTT clients are real.

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use rumqttc::{Client, Event, Incoming, MqttOptions, QoS};
use tower_host::mgmt::DeviceInfoOwned;
use tower_mqtt::bridge::{Bridge, BridgeConfig, BrokerChoice, Device};
use tower_mqtt::broker::{Embedded, EmbeddedBroker};
use tower_mqtt::config::Server;
use tower_mqtt::engine::{Input, SerialMsg, Uplink};
use tower_mqtt::login::Credentials;
use tower_mqtt::serial::Outbound;
use tower_mqtt::topics::is_diagnostic;
use tower_protocol::mgmt::{Band, DeviceRole, MgmtOp, MgmtResult, NodeEntry};
use tower_protocol::props::Class;
use tower_protocol::radio::{self, NodeMsg};
use tower_protocol::table::{Table, table_mark};
use tower_protocol::{FrameDecoder, Msg, decode_msg, props};

const A: u32 = 0x0A00_0000;
const B: u32 = 0x0B00_0000;
/// How long something that must happen may take on a slow machine.
const WAIT: Duration = Duration::from_secs(10);
/// How long a stop may take here: every thread ends by itself, none by a time limit.
const PROMPT: Duration = Duration::from_millis(2500);

/// A Radio Dongle with thermostats at `addr` + 1, + 2, ...
struct Dongle {
    addr: u32,
    nodes: u32,
    /// Its cable is pulled out (it says so, then looks for the dongle now and then).
    down: Arc<AtomicBool>,
    /// Its port is closed: `run` has returned.
    closed: Arc<AtomicBool>,
}

/// The fingerprint of the thermostat's property table, which every bridge knows.
fn thermostat() -> u32 {
    Table::standard_named("thermostat")
        .expect("a standard one")
        .fingerprint
}

impl Dongle {
    fn new(addr: u32, nodes: u32) -> Self {
        Self {
            addr,
            nodes,
            down: Arc::default(),
            closed: Arc::default(),
        }
    }

    /// The registry, or an empty answer to anything else.
    fn answer(&self, frame: &[u8], input: &mpsc::Sender<Input>) {
        let mut decoder = FrameDecoder::new();
        let inner = frame.iter().find_map(|&b| decoder.push(b).map(<[u8]>::to_vec));
        let Some(Ok((_, Msg::MgmtRequest(request)))) = inner.as_deref().map(decode_msg) else {
            return;
        };
        let nodes = match request.op {
            MgmtOp::NodeList => self.nodes,
            _ => 0,
        };
        // A record a frame, and the end.
        for chunk in 0..=nodes {
            let entry = NodeEntry {
                addr: self.addr + chunk + 1,
                name: "",
                class: Class::Listening,
                table: thermostat(),
                seen_s_ago: None,
                rssi: Some(-60),
                uplinks: 1,
                queued: 0,
                renewing: false,
            };
            let end = (chunk == nodes).then_some(MgmtResult::Ok);
            let _ = input.send(Input::SerialFrame(SerialMsg::Mgmt {
                req_id: request.req_id,
                chunk: chunk as u16,
                end,
                data: match end {
                    Some(_) => Vec::new(),
                    None => postcard::to_stdvec(&entry).unwrap(),
                },
            }));
        }
    }
}

impl Device for Dongle {
    fn run(self: Box<Self>, input: mpsc::Sender<Input>, frames: mpsc::Receiver<Outbound>) {
        // One report per node, so that each has a retained state.
        for n in 1..=self.nodes {
            let mut values = heapless::Vec::new();
            values.push((props::common::TEMPERATURE_SYSTEM, 2150)).unwrap();
            let report = NodeMsg::Report {
                table_mark: table_mark(thermostat()),
                values,
            };
            let mut data = [0; radio::MAX_RADIO_PAYLOAD];
            let len = radio::encode_node_msg(&report, &mut data).unwrap();
            let _ = input.send(Input::SerialFrame(SerialMsg::Uplink(Uplink {
                node_addr: self.addr + n,
                counter: 1,
                rssi: -60,
                lqi: 30,
                data: data[..len].to_vec(),
            })));
        }
        let mut up = true;
        loop {
            if up && self.down.load(Ordering::Relaxed) {
                up = false;
                let _ = input.send(Input::SerialDown {
                    error: "unplugged".into(),
                });
            }
            if !up {
                // The real one looks for its port every 800 ms and hears nothing meanwhile.
                std::thread::sleep(Duration::from_millis(800));
            }
            match frames.recv_timeout(Duration::from_millis(10)) {
                Ok(Outbound::Frame(frame)) if up => self.answer(&frame, &input),
                Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        // A port takes a moment to close; the stop has to wait for it.
        std::thread::sleep(Duration::from_millis(100));
        self.closed.store(true, Ordering::Relaxed);
    }
}

fn embedded() -> EmbeddedBroker {
    let anywhere = Embedded {
        listen: Some("127.0.0.1:0".parse().unwrap()),
        ..Embedded::default()
    };
    anywhere.start(None).expect("a broker")
}

fn start(server: Server, login: Option<Credentials>, dongle: Dongle) -> Bridge {
    let config = BridgeConfig {
        port: None,
        prefix: "tower/".into(),
        login,
        broker: BrokerChoice::External(server),
        reset: false,
        client_id: None,
        tables: None,
        home_assistant: false,
    };
    let info = DeviceInfoOwned {
        role: DeviceRole::Gateway {
            capacity: 16,
            nodes: dongle.nodes as u8,
        },
        addr: dongle.addr,
        band: Band::Eu868,
        channel: 0,
        firmware_name: "radio_gateway".into(),
        firmware_version: "test".into(),
    };
    Bridge::start_on(&config, "fake".into(), Box::new(dongle), info).expect("the gateway starts")
}

/// Stop `bridge` for another one: promptly, and its port is closed once it is stopped.
fn stop(bridge: Bridge, closed: &AtomicBool) {
    let begun = Instant::now();
    bridge.stop_and_clear();
    assert!(closed.load(Ordering::Relaxed), "the port is closed");
    assert!(begun.elapsed() < PROMPT, "stopped in {:?}", begun.elapsed());
}

/// An MQTT client of its own on the broker, subscribed to everything.
struct Watcher {
    client: Client,
    messages: mpsc::Receiver<(String, Vec<u8>)>,
    /// The retained topics as this client knows them.
    retained: BTreeMap<String, Vec<u8>>,
}

impl Watcher {
    /// Subscribed when it returns.
    fn new(broker: SocketAddr, name: &str, login: Option<(&str, &str)>) -> Self {
        let mut options = MqttOptions::new(name, broker.ip().to_string(), broker.port());
        if let Some((user, password)) = login {
            options.set_credentials(user, password);
        }
        let (client, mut connection) = Client::new(options, 10);
        client.subscribe("#", QoS::AtLeastOnce).unwrap();
        let (tx, messages) = mpsc::channel();
        let (subscribed_tx, subscribed) = mpsc::channel();
        std::thread::spawn(move || {
            for event in connection.iter() {
                match event {
                    Ok(Event::Incoming(Incoming::SubAck(_))) => drop(subscribed_tx.send(())),
                    Ok(Event::Incoming(Incoming::Publish(p))) => {
                        if tx.send((p.topic, p.payload.to_vec())).is_err() {
                            return;
                        }
                    }
                    Ok(_) => {}
                    // The outside client is connected all the time.
                    Err(_) => return,
                }
            }
        });
        subscribed.recv_timeout(WAIT).expect("subscribed");
        Self {
            client,
            messages,
            retained: BTreeMap::new(),
        }
    }

    /// Read until `done` holds for a message.
    fn until(&mut self, what: &str, done: impl Fn(&Self, &str, &[u8]) -> bool) {
        let deadline = Instant::now() + WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Ok((topic, payload)) = self.messages.recv_timeout(left) else {
                panic!("{what} did not come; known: {:?}", self.retained.keys());
            };
            if payload.is_empty() {
                self.retained.remove(&topic);
            } else if !is_diagnostic("tower/", &topic) {
                // The raw uplinks are never retained: whether one comes by depends on who was first, the
                // dongle or the watcher.
                self.retained.insert(topic.clone(), payload.clone());
            }
            if done(self, &topic, &payload) {
                return;
            }
        }
    }

    fn status(&self) -> (String, String) {
        let status = self.retained.get("tower/gateway/status").map(Vec::as_slice);
        let v: serde_json::Value = serde_json::from_slice(status.unwrap_or(b"{}")).unwrap();
        let text = |key: &str| v[key].as_str().unwrap_or_default().to_string();
        (text("state"), text("addr"))
    }

    /// Until `gateway` is online and each of its nodes is there with its state (a new subscriber
    /// gets them in any order).
    fn until_online(&mut self, gateway: u32, nodes: u32) {
        let node = |n| format!("tower/nodes/0x{:08x}", gateway + n);
        let topics: Vec<String> = (1..=nodes)
            .flat_map(|n| [node(n), format!("{}/state/temperature/system", node(n))])
            .collect();
        let online = ("online".to_string(), format!("0x{gateway:08x}"));
        self.until(&format!("0x{gateway:08x} online"), |w, _, _| {
            w.status() == online && topics.iter().all(|t| w.retained.contains_key(t))
        });
    }

    /// Until everything published so far has arrived: a message of its own comes after it.
    fn until_now(&mut self) {
        self.client
            .publish("probe", QoS::AtLeastOnce, false, "x")
            .unwrap();
        self.until("the probe", |_, topic, _| topic == "probe");
        self.retained.remove("probe");
    }

    /// The node topics and the gateway's own, without the status.
    fn left(&self) -> Vec<&String> {
        self.retained
            .keys()
            .filter(|t| t.starts_with("tower/nodes/") || t.ends_with("/stats") || t.ends_with("/pairing"))
            .collect()
    }
}

/// The retained topics a client that subscribes only now finds.
fn found_later(broker: SocketAddr, name: &str) -> Watcher {
    let mut late = Watcher::new(broker, name, None);
    late.until("the retained status", |_, topic, _| {
        topic == "tower/gateway/status"
    });
    late.until_now();
    late
}

#[test]
fn another_dongle_takes_over_on_the_same_broker() {
    let broker = embedded();
    let dongle = Dongle::new(A, 2);
    let closed = dongle.closed.clone();
    let mut bridge = start(broker.server(), None, dongle);
    let mut watcher = Watcher::new(broker.local, "watcher", None);
    watcher.until_online(A, 2);

    let mut old = (A, closed);
    // To B and back: A's nodes return with it.
    for (i, next) in [B, A].into_iter().enumerate() {
        stop(bridge, &old.1);
        watcher.until("offline", |w, _, _| w.status().0 == "offline");
        // It is the last message: whoever reads it finds the rest gone.
        assert!(watcher.left().is_empty(), "cleared: {:?}", watcher.left());

        let dongle = Dongle::new(next, 2);
        let closed = dongle.closed.clone();
        bridge = start(broker.server(), None, dongle);
        watcher.until_online(next, 2);

        let late = found_later(broker.local, &format!("late-{i}"));
        let of_old = format!("/0x{:02x}", old.0 >> 24);
        assert!(
            !late.left().iter().any(|t| t.contains(&of_old)),
            "{:?}",
            late.left()
        );
        assert_eq!(late.status(), ("online".into(), format!("0x{next:08x}")));
        old = (next, closed);
    }

    // A smoke check: the old bridge's last will would come right after its connection ended.
    std::thread::sleep(Duration::from_millis(300));
    watcher.until_now();
    assert_eq!(watcher.status().0, "online", "no last will after the new status");
    stop(bridge, &old.1);
}

#[test]
fn a_bridge_stops_while_its_dongle_is_unplugged() {
    let broker = embedded();
    let dongle = Dongle::new(A, 1);
    let (closed, down) = (dongle.closed.clone(), dongle.down.clone());
    let bridge = start(broker.server(), None, dongle);
    let mut watcher = Watcher::new(broker.local, "watcher", None);
    watcher.until_online(A, 1);
    down.store(true, Ordering::Relaxed);
    watcher.until("degraded", |w, _, _| w.status().0 == "degraded");
    stop(bridge, &closed);
    let late = found_later(broker.local, "late");
    assert_eq!(late.status().0, "offline");
    assert!(late.left().is_empty(), "{:?}", late.left());
}

/// A full registry: clearing it takes several times what the client queue holds.
#[test]
fn a_full_registry_is_cleared() {
    let broker = embedded();
    let dongle = Dongle::new(A, 16);
    let closed = dongle.closed.clone();
    let bridge = start(broker.server(), None, dongle);
    let mut watcher = Watcher::new(broker.local, "watcher", None);
    watcher.until_online(A, 16);
    stop(bridge, &closed);
    let late = found_later(broker.local, "late");
    assert_eq!(late.status().0, "offline");
    assert!(late.left().is_empty(), "{:?}", late.left());
}

/// Stopped at any moment of its start, a bridge leaves nothing behind for the next one: no last will, and
/// no topic of its own. (The same dongle each time, so the same client id too.)
#[test]
fn a_bridge_stops_before_it_connected() {
    let broker = embedded();
    // It connects within the first two milliseconds or so.
    for wait_us in (0..2_400).step_by(100).chain([5_000, 10_000, 20_000, 40_000]) {
        let dongle = Dongle::new(A, 16);
        let closed = dongle.closed.clone();
        let bridge = start(broker.server(), None, dongle);
        std::thread::sleep(Duration::from_micros(wait_us));
        stop(bridge, &closed);
        let mut later = Watcher::new(broker.local, &format!("after-{wait_us}"), None);
        later.until_now();
        assert!(later.left().is_empty(), "{wait_us} us: {:?}", later.left());
    }
    let mut watcher = Watcher::new(broker.local, "watcher", None);
    let dongle = Dongle::new(A, 1);
    let closed = dongle.closed.clone();
    let bridge = start(broker.server(), None, dongle);
    watcher.until_online(A, 1);
    std::thread::sleep(Duration::from_millis(300));
    watcher.until_now();
    assert_eq!(watcher.status().0, "online");
    stop(bridge, &closed);
}

#[test]
fn a_bridge_stops_while_its_broker_is_away() {
    let nobody = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr();
    let away = Server {
        address: nobody.unwrap().to_string(),
        ..Server::default()
    };
    let dongle = Dongle::new(A, 1);
    let closed = dongle.closed.clone();
    let bridge = start(away, None, dongle);
    // Windows takes about two seconds to refuse a connection, so only the limit of a stop holds.
    let begun = Instant::now();
    bridge.stop_and_clear();
    assert!(closed.load(Ordering::Relaxed), "the port is closed");
    assert!(
        begun.elapsed() < Duration::from_secs(4),
        "stopped in {:?}",
        begun.elapsed()
    );
}

/// A broker with a login, run on its own: its bridges need it like everybody else.
#[test]
fn a_bridge_logs_in_to_the_broker_it_is_given() {
    let login = |password: &str| Credentials {
        user: "ops".into(),
        password: password.into(),
    };
    let anywhere = Embedded {
        listen: Some("127.0.0.1:0".parse().unwrap()),
        ..Embedded::default()
    };
    let broker = anywhere.start(Some(&login("s3cret"))).expect("a broker");
    for addr in [A, B] {
        let dongle = Dongle::new(addr, 1);
        let closed = dongle.closed.clone();
        let bridge = start(broker.server(), Some(login("s3cret")), dongle);
        let mut watcher = Watcher::new(broker.local, &format!("watcher-{addr}"), Some(("ops", "s3cret")));
        watcher.until_online(addr, 1);
        stop(bridge, &closed);
    }
}
