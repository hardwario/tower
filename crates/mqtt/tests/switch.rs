//! A gateway that stops and another that starts on the same embedded broker, as TOWER Playground
//! switches Radio Dongles: what a client that stays connected sees, and what one that comes later
//! finds. The dongles are fakes; the broker, the threads and the MQTT clients are real.
#![cfg(feature = "embedded-broker")]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use rumqttc::{Client, Event, Incoming, MqttOptions, QoS};
use tower_host::mgmt::DeviceInfoOwned;
use tower_mqtt::engine::{Input, SerialMsg};
use tower_mqtt::gateway::{Device, Gateway, GatewayConfig, Link};
use tower_mqtt::mqtt::EmbeddedBroker;
use tower_mqtt::serial::Outbound;
use tower_protocol::mgmt::{DeviceRole, MGMT_OK, MgmtOp, NodeEntry};
use tower_protocol::msg::MgmtRequest;
use tower_protocol::radio::{self, NodeMsg};
use tower_protocol::{FrameDecoder, decode_frame, props};

const A: u32 = 0x0A00_0000;
const B: u32 = 0x0B00_0000;
/// How long something that must happen may take on a slow machine.
const WAIT: Duration = Duration::from_secs(10);
/// How long `Gateway::stop` may take here: every thread ends by itself, none by a time limit.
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
    fn answer(&self, frame: &[u8]) -> Option<Input> {
        let mut decoder = FrameDecoder::new();
        let inner = frame.iter().find_map(|&b| decoder.push(b).map(<[u8]>::to_vec))?;
        let (_, _, payload) = decode_frame(&inner).ok()?;
        let request: MgmtRequest = postcard::from_bytes(payload).ok()?;
        let nodes = match request.op {
            MgmtOp::NodeList => self.nodes,
            _ => 0,
        };
        let entry = |n| NodeEntry {
            addr: self.addr + n,
            name: "",
            flags: 0,
            kind: props::kind("thermostat").expect("a standard kind").id,
            last_seen: 0,
            rssi: -60,
            uplinks: 1,
            queued: 0,
            renewing: false,
        };
        Some(Input::SerialFrame(SerialMsg::Mgmt {
            req_id: request.req_id,
            result: MGMT_OK,
            chunk: 0,
            last: true,
            data: (1..=nodes)
                .flat_map(|n| postcard::to_stdvec(&entry(n)).unwrap())
                .collect(),
        }))
    }
}

impl Device for Dongle {
    fn run(self: Box<Self>, input: mpsc::Sender<Input>, frames: mpsc::Receiver<Outbound>) {
        // One report per node, so that each has a retained state.
        for n in 1..=self.nodes {
            let mut items = heapless::Vec::new();
            items.push((props::common::TEMPERATURE_SYSTEM, 2150)).unwrap();
            let mut data = [0; radio::MAX_RADIO_PAYLOAD];
            let len = radio::encode_node_msg(&NodeMsg::Report(items), &mut data).unwrap();
            let _ = input.send(Input::SerialFrame(SerialMsg::Uplink {
                src: self.addr + n,
                counter: 1,
                rssi: -60,
                lqi: 30,
                data: data[..len].to_vec(),
            }));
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
                Ok(Outbound::Frame(frame)) if up => {
                    if let Some(answer) = self.answer(&frame) {
                        let _ = input.send(answer);
                    }
                }
                Ok(_) | Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        // A port takes a moment to close; `stop` has to wait for it.
        std::thread::sleep(Duration::from_millis(100));
        self.closed.store(true, Ordering::Relaxed);
    }
}

fn free_addr() -> SocketAddr {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap()
}

fn config(listen: SocketAddr) -> GatewayConfig {
    static STARTS: AtomicU32 = AtomicU32::new(0);
    GatewayConfig {
        port: None,
        prefix: "tower/".into(),
        user: None,
        password: None,
        link: Link::Embedded {
            listen: Some(listen),
            identity: None,
            identity_password: None,
            allow_plaintext: false,
        },
        reset: false,
        // Another one for each start, as `Gateway::stop` asks.
        client_id: Some(format!("gateway-{}", STARTS.fetch_add(1, Ordering::Relaxed))),
    }
}

fn start(config: GatewayConfig, dongle: Dongle, broker: &mut Option<EmbeddedBroker>) -> Gateway {
    let info = DeviceInfoOwned {
        role: DeviceRole::Gateway,
        addr: dongle.addr,
        band: 0,
        channel: 0,
        node_capacity: 16,
        node_count: dongle.nodes as u8,
        provisioned: true,
        gw_addr: dongle.addr,
        firmware_name: "radio_gateway".into(),
        firmware_version: "test".into(),
    };
    Gateway::start_on(config, "fake".into(), Box::new(dongle), info, broker).expect("the gateway starts")
}

/// Stop `gateway`: promptly, and its port is closed once `stop` returned.
fn stop(gateway: Gateway, closed: &AtomicBool) {
    let begun = Instant::now();
    gateway.stop();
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
            } else {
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
        (text("state"), text("gateway"))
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
    let listen = free_addr();
    let mut broker = None;
    let dongle = Dongle::new(A, 2);
    let closed = dongle.closed.clone();
    let mut gateway = start(config(listen), dongle, &mut broker);
    assert_eq!(gateway.broker_addr(), Some(listen));
    let mut watcher = Watcher::new(listen, "watcher", None);
    watcher.until_online(A, 2);

    let mut old = (A, closed);
    // To B and back: A's nodes return with it.
    for (i, next) in [B, A].into_iter().enumerate() {
        stop(gateway, &old.1);
        watcher.until("offline", |w, _, _| w.status().0 == "offline");
        watcher.until_now();
        assert!(watcher.left().is_empty(), "cleared: {:?}", watcher.left());

        let dongle = Dongle::new(next, 2);
        let closed = dongle.closed.clone();
        gateway = start(config(listen), dongle, &mut broker);
        watcher.until_online(next, 2);

        let late = found_later(listen, &format!("late-{i}"));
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
    stop(gateway, &old.1);
}

#[test]
fn a_bridge_stops_while_its_dongle_is_unplugged() {
    let listen = free_addr();
    let mut broker = None;
    let dongle = Dongle::new(A, 1);
    let (closed, down) = (dongle.closed.clone(), dongle.down.clone());
    let gateway = start(config(listen), dongle, &mut broker);
    let mut watcher = Watcher::new(listen, "watcher", None);
    watcher.until_online(A, 1);
    down.store(true, Ordering::Relaxed);
    watcher.until("degraded", |w, _, _| w.status().0 == "degraded");
    stop(gateway, &closed);
    let late = found_later(listen, "late");
    assert_eq!(late.status().0, "offline");
    assert!(late.left().is_empty(), "{:?}", late.left());
}

/// A full registry: clearing it takes several times what the client queue holds.
#[test]
fn a_full_registry_is_cleared() {
    let listen = free_addr();
    let mut broker = None;
    let dongle = Dongle::new(A, 16);
    let closed = dongle.closed.clone();
    let gateway = start(config(listen), dongle, &mut broker);
    let mut watcher = Watcher::new(listen, "watcher", None);
    watcher.until_online(A, 16);
    stop(gateway, &closed);
    let late = found_later(listen, "late");
    assert_eq!(late.status().0, "offline");
    assert!(late.left().is_empty(), "{:?}", late.left());
}

/// Stopped at any moment of its start, a bridge leaves no last will behind for the next one.
#[test]
fn a_bridge_stops_before_it_connected() {
    let listen = free_addr();
    let mut broker = None;
    for wait_ms in [0, 0, 1, 2, 5, 10] {
        let dongle = Dongle::new(A, 1);
        let closed = dongle.closed.clone();
        let gateway = start(config(listen), dongle, &mut broker);
        std::thread::sleep(Duration::from_millis(wait_ms));
        stop(gateway, &closed);
    }
    let mut watcher = Watcher::new(listen, "watcher", None);
    let dongle = Dongle::new(B, 1);
    let closed = dongle.closed.clone();
    let gateway = start(config(listen), dongle, &mut broker);
    watcher.until_online(B, 1);
    std::thread::sleep(Duration::from_millis(300));
    watcher.until_now();
    assert_eq!(watcher.status().0, "online");
    stop(gateway, &closed);
}

#[test]
fn a_bridge_stops_while_its_broker_is_away() {
    let mut broker = None;
    let mut config = config(free_addr());
    config.link = Link::External {
        broker: free_addr().to_string(),
        tls: false,
        ca: None,
        identity: None,
    };
    let dongle = Dongle::new(A, 1);
    let closed = dongle.closed.clone();
    let gateway = start(config, dongle, &mut broker);
    assert!(broker.is_none(), "an external broker leaves the slot alone");
    // Windows takes about two seconds to refuse a connection, so only the limit of `stop` holds.
    let begun = Instant::now();
    gateway.stop();
    assert!(closed.load(Ordering::Relaxed), "the port is closed");
    assert!(
        begun.elapsed() < Duration::from_secs(4),
        "stopped in {:?}",
        begun.elapsed()
    );
}

/// A reused broker takes the login it started with, whatever the next configuration says.
#[test]
fn a_reused_broker_keeps_its_login() {
    let listen = free_addr();
    let mut broker = None;
    for (addr, password) in [(A, "first"), (B, "second")] {
        let mut config = config(listen);
        config.user = Some("ops".into());
        config.password = Some(password.into());
        let dongle = Dongle::new(addr, 1);
        let closed = dongle.closed.clone();
        let gateway = start(config, dongle, &mut broker);
        let mut watcher = Watcher::new(listen, &format!("watcher-{addr}"), Some(("ops", "first")));
        watcher.until_online(addr, 1);
        stop(gateway, &closed);
    }
}
