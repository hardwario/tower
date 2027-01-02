//! The service end to end, without hardware: the simulated dongle under the real bridge and the
//! embedded broker, the service's link reading the MQTT tree, requests through `gateway/cmd`. Each
//! test has a data folder of its own and a broker port of its own.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tower_hub::devices::{self, LoadedImage};
use tower_hub::scenario::Scenario;
use tower_hub::settings::GatewayMode;
use tower_hub::simulate::Pace;
use tower_hub::state::{BrokerState, EventSample, GatewayState, LinkState};
use tower_hub::{
    Direction, Error, ErrorCode, MqttMessage, NodeCredentials, NodeKey, NotSettable, Observer, Paths,
    Request, Service, ServiceConfig, ServiceHandle, ServiceState, SetOutcome, Settings, ShellAnswer,
    ShellLine, Silent, StartError, payload,
};
use tower_protocol::props;

/// A port nothing listens on right now.
fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("a free port")
}

/// A data folder with settings written beforehand.
fn folder(edit: impl FnOnce(&mut Settings)) -> (tempfile::TempDir, Paths) {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::at(dir.path());
    let mut settings = Settings::default();
    settings.broker.bind = format!("127.0.0.1:{}", free_port());
    edit(&mut settings);
    settings.save(&paths.settings()).unwrap();
    (dir, paths)
}

/// A service on `paths`, simulated on `scenario` or looking for its gateway as the settings say.
fn start(
    paths: &Paths,
    scenario: Option<Scenario>,
    observer: Arc<dyn Observer>,
) -> Result<Service, StartError> {
    Service::start(ServiceConfig {
        paths: paths.clone(),
        simulated: scenario,
        program: "tower-hub-test".into(),
        version: "0".into(),
        firmware_dir: None,
        flows: None,
        observer,
    })
}

/// The gateway publishes that it is there, with its dongle.
fn online(s: &ServiceState) -> bool {
    s.snapshot()
        .status
        .is_some_and(|st| st.state == payload::GatewayState::Online)
}

fn pairing_open(s: &ServiceState) -> bool {
    s.snapshot().pairing.is_some_and(|p| p.is_open())
}

/// The gateway's refusal of a call.
fn refusal<T: std::fmt::Debug>(outcome: Result<T, Error>) -> ErrorCode {
    match outcome {
        Err(Error::Refused(e)) => e.code,
        other => panic!("not a refusal of the gateway: {other:?}"),
    }
}

fn paced(pace: Pace) -> Option<Scenario> {
    let mut scenario = Scenario::default();
    scenario.pace = pace;
    Some(scenario)
}

/// Wait up to `secs` for `done` to hold of the service's state.
fn wait_for(hub: &ServiceHandle, secs: u64, what: &str, done: impl Fn(&ServiceState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done(hub.state()) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; the state: {:#?}",
            hub.state().snapshot()
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Remembers the events it hears.
#[derive(Default)]
struct Events(Mutex<Vec<EventSample>>);

impl Observer for Events {
    fn node_event(&self, _state: &ServiceState, event: &EventSample) {
        self.0.lock().unwrap().push(event.clone());
    }
}

#[test]
fn a_simulated_network_shows_up_and_answers() {
    let (_dir, paths) = folder(|_| {});
    let events = Arc::new(Events::default());
    let service = start(&paths, paced(Pace::FAST), events.clone()).unwrap();
    let hub = service.handle();

    wait_for(&hub, 10, "the gateway to run", |s| {
        matches!(s.gateway(), GatewayState::Running { .. })
    });
    wait_for(&hub, 10, "the link", |s| {
        matches!(s.link(), LinkState::Connected { .. })
    });
    // The retained topics follow the connect.
    wait_for(&hub, 10, "the gateway online", online);
    let status = hub.state().snapshot().status.unwrap();
    assert_eq!(status.serial_port, tower_hub::simulate::PORT);

    // Every node introduces itself: the bridge learns its kind, names it and publishes its states.
    let all_kinds: BTreeSet<&str> = props::KINDS.iter().map(|k| k.name).collect();
    wait_for(&hub, 15, "a named node of every kind with its states", |s| {
        let nodes = s.nodes();
        let kinds: BTreeSet<&str> = nodes.iter().map(|n| n.node.kind.as_str()).collect();
        kinds == all_kinds
            && nodes
                .iter()
                .all(|n| !n.node.name.is_empty() && !n.states.is_empty())
    });

    // A button or motion node reports an event now and then.
    wait_for(&hub, 20, "an event", |_| !events.0.lock().unwrap().is_empty());

    // The gateway's requests go through gateway/cmd: an answer with a result, and a refusal with the
    // gateway's code.
    let network = hub.ask_gateway(Request::Describe).unwrap();
    let GatewayState::Running { addr, .. } = hub.state().gateway() else {
        panic!("the gateway runs");
    };
    assert_eq!(
        network,
        json!({ "addr": addr, "band": "eu868", "channel": 0 }),
        "{network}"
    );
    let nobody = Request::NodeRemove {
        addr: "nobody".into(),
    };
    assert_eq!(refusal(hub.ask_gateway(nobody)), ErrorCode::UnknownNode);

    // A shell line on a listening node: its output, joined from its chunks. A line for a node the
    // gateway does not know is refused.
    let listening = hub
        .state()
        .nodes()
        .into_iter()
        .find(|n| n.node.class == payload::Class::Listening)
        .unwrap();
    assert_eq!(
        hub.node_shell(listening.addr_num, "node status", Duration::from_secs(10)),
        Ok(ShellLine::Answered(ShellAnswer {
            text: "node status: ok (simulated)".into(),
            error: None,
            truncated: false,
        }))
    );
    // The feed keeps it, joined, for a caller that stopped waiting.
    let recent = hub.recent_shell(listening.addr_num, 5);
    let last = recent.last().expect("the line just answered");
    assert_eq!(last.line.as_deref(), Some("node status"));
    assert_eq!(
        last.answer.as_ref().map(|a| a.text.as_str()),
        Some("node status: ok (simulated)")
    );
    let nobody = hub.node_shell(0x0badc0de, "node status", Duration::from_secs(10));
    assert_eq!(refusal(nobody), ErrorCode::UnknownNode);

    // Pairing over the air: the window's answer is delayed until a node joins.
    let joined = hub
        .ask_gateway(Request::PairingOpen { window: Some(10) })
        .unwrap();
    assert!(joined["joined"].is_string(), "{joined}");
    wait_for(&hub, 10, "the joined node in the registry", |s| {
        s.nodes().len() == props::KINDS.len() + 1
    });

    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn a_scenario_file_sets_the_network() {
    let (dir, paths) = folder(|_| {});
    let file = dir.path().join("two.yaml");
    std::fs::write(
        &file,
        "pace: fast\n\
         nodes:\n\
         - {kind: climate, name: Kitchen, addr: \"0x51570201\"}\n\
         - {kind: actuator, name: Hall, addr: \"0x51570301\"}\n",
    )
    .unwrap();
    let scenario = Scenario::load(&file).unwrap();
    let service = start(&paths, Some(scenario), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    let expected = [
        ("0x51570201", "Kitchen", "climate"),
        ("0x51570301", "Hall", "actuator"),
    ];
    wait_for(&hub, 15, "the scenario's two nodes, named and introduced", |s| {
        let nodes = s.nodes();
        let seen: Vec<_> = nodes
            .iter()
            .map(|n| (n.node.addr.as_str(), n.node.name.as_str(), n.node.kind.as_str()))
            .collect();
        seen == expected
    });
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn simulation_commands_change_the_app_state() {
    let (dir, paths) = folder(|_| {});
    let file = dir.path().join("two.json");
    let nodes = json!({"pace": "fast", "nodes": [
        {"kind": "thermostat", "name": "Living room", "addr": "0x51570201"},
        {"kind": "actuator", "name": "Hall", "addr": "0x51570301"},
    ]});
    std::fs::write(&file, nodes.to_string()).unwrap();
    let service = start(&paths, Some(Scenario::load(&file).unwrap()), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    let sim = |cmd: Value| hub.simulate(serde_json::from_value(cmd).unwrap());
    let state_of = |s: &ServiceState, addr: &str, prop: &str| {
        let nodes = s.nodes();
        let node = nodes.iter().find(|n| n.node.addr == addr)?;
        node.states.get(prop).and_then(|st| st.value.as_f64())
    };
    wait_for(&hub, 15, "both nodes with their states", |s| {
        state_of(s, "0x51570201", "setpoint").is_some()
            && state_of(s, "0x51570301", "strip-brightness").is_some()
    });

    sim(json!({"do": "set", "node": "0x51570301", "prop": "strip-brightness", "value": 40})).unwrap();
    wait_for(&hub, 5, "the new brightness", |s| {
        state_of(s, "0x51570301", "strip-brightness") == Some(40.0)
    });

    sim(json!({"do": "disconnect"})).unwrap();
    wait_for(
        &hub,
        5,
        "the dongle unplugged",
        |s| matches!(s.gateway(), GatewayState::Asking { dongles } if dongles.is_empty()),
    );
    assert_eq!(hub.state().nodes().len(), 2, "its nodes stay in sight");
    sim(json!({"do": "reconnect"})).unwrap();
    wait_for(&hub, 5, "the gateway resumed", |s| {
        matches!(s.gateway(), GatewayState::Running { .. })
    });

    // The gateway's queue for an offline node fills; the host holds the newest set until it is back.
    // A newer set of a property replaces the queued one, so two more properties (led, hysteresis)
    // go beside the setpoint: three of them pass a node's two places on the gateway whatever else
    // is queued for it (the time sync may already be gone).
    sim(json!({"do": "offline", "node": "0x51570201"})).unwrap();
    let full = |s: &ServiceState| {
        s.nodes()
            .iter()
            .flat_map(|n| &n.queue)
            .any(|command| command.state == payload::QueueState::Waiting)
    };
    let mut setpoint = 15;
    while !full(hub.state()) {
        assert!(
            setpoint < 25,
            "the gateway's queue never filled: {:#?}",
            hub.state().gateway_log(200)
        );
        setpoint += 1;
        for (prop, value) in [
            ("setpoint", setpoint.to_string()),
            ("led", (setpoint % 2 == 0).to_string()),
            ("hysteresis", "0.5".to_string()),
        ] {
            hub.publish(
                &format!("tower/nodes/0x51570201/set/{prop}"),
                value.into_bytes(),
                1,
                false,
            )
            .unwrap();
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    sim(json!({"do": "online", "node": "0x51570201"})).unwrap();
    wait_for(&hub, 15, "the held setpoint", |s| {
        state_of(s, "0x51570201", "setpoint") == Some(f64::from(setpoint))
    });

    let added = sim(json!({"do": "add_node", "kind": "climate", "count": 2})).unwrap();
    assert_eq!(added, json!({"nodes": ["0x51570101", "0x51570102"]}));
    sim(json!({"do": "remove_node", "node": "0x51570301"})).unwrap();
    wait_for(&hub, 10, "the registry after the change", |s| {
        let addrs: BTreeSet<String> = s.nodes().into_iter().map(|n| n.node.addr).collect();
        addrs == BTreeSet::from(["0x51570101", "0x51570102", "0x51570201"].map(String::from))
    });
    assert!(matches!(
        sim(json!({"do": "rssi", "node": "0x51570301", "rssi": -90})),
        Err(Error::Invalid(_))
    ));
    assert!(service.shutdown(Duration::from_secs(5)));

    let (_dir, paths) = offline_folder();
    let service = start(&paths, None, Arc::new(Silent)).unwrap();
    assert!(matches!(
        service
            .handle()
            .simulate(serde_json::from_value(json!({"do": "reconnect"})).unwrap()),
        Err(Error::Invalid(_))
    ));
    assert!(service.shutdown(Duration::from_secs(5)));
}

/// The tests' pace, but a pairing window never joins: it ends by its time or a cancel.
const NO_JOIN: Pace = Pace {
    join_after: Duration::from_secs(3600),
    ..Pace::FAST
};

#[test]
fn the_gateway_ops_act_on_the_simulated_network() {
    let (_dir, paths) = folder(|_| {});
    let service = start(&paths, paced(NO_JOIN), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    wait_for(&hub, 15, "a named node of every kind", |s| {
        let nodes = s.nodes();
        nodes.len() == props::KINDS.len() && nodes.iter().all(|n| !n.node.name.is_empty())
    });
    let nodes = hub.state().nodes();
    let (renamed, removed) = (nodes[0].node.addr.clone(), nodes[1].node.addr.clone());

    // The simulated mode leaves the boards on USB alone: a real board paired to the simulated
    // gateway would lose its real pairing.
    let simulated = Some(Error::Device(devices::DeviceError::Simulated));
    assert_eq!(hub.list_devices().err(), simulated);
    assert_eq!(hub.describe_device("/dev/tower-none").err(), simulated);
    assert_eq!(hub.reset_device("/dev/tower-none").err(), simulated);
    assert_eq!(
        hub.flash_device("/dev/tower-none", &image(), &mut |_| {}).err(),
        simulated
    );
    assert_eq!(hub.pair_by_cable("/dev/tower-none", "real").err(), simulated);

    // A rename, which the gateway trims.
    let rename = Request::NodeRename {
        addr: renamed.clone(),
        name: "  kitchen ".into(),
    };
    assert_eq!(hub.ask_gateway(rename), Ok(Value::Null));
    wait_for(&hub, 10, "the new name", |s| {
        s.nodes()
            .iter()
            .any(|n| n.node.addr == renamed && n.node.name == "kitchen")
    });

    // A node registered with a key, as cable pairing does it: its name trimmed too.
    let add = Request::NodeAdd(NodeCredentials {
        addr: "0x0badc0de".into(),
        key: NodeKey([7; 16]),
        name: Some(" cabled ".into()),
        class: None,
        tx_floor: 0,
        rx_floor: 0,
    });
    assert_eq!(hub.ask_gateway(add), Ok(json!({ "replaced": false })));
    wait_for(&hub, 10, "the added node", |s| {
        s.nodes()
            .iter()
            .any(|n| n.node.addr == "0x0badc0de" && n.node.name == "cabled")
    });

    let remove = Request::NodeRemove {
        addr: removed.clone(),
    };
    assert_eq!(hub.ask_gateway(remove), Ok(Value::Null));
    wait_for(&hub, 10, "the removed node gone", |s| {
        s.nodes().iter().all(|n| n.node.addr != removed)
    });

    // A cancel: the window's own request, waiting on a thread with a handle of its own, answers
    // that no node joined.
    let theirs = hub.clone();
    let pairing = std::thread::spawn(move || theirs.ask_gateway(Request::PairingOpen { window: Some(60) }));
    wait_for(&hub, 10, "the window open", pairing_open);
    assert_eq!(hub.ask_gateway(Request::PairingCancel), Ok(Value::Null));
    assert_eq!(pairing.join().unwrap(), Ok(json!({ "joined": null })));

    // A reboot answers at once; the gateway comes back in a new session.
    let session = hub.state().snapshot().status.unwrap().session_id;
    assert_eq!(hub.ask_gateway(Request::Reboot), Ok(Value::Null));
    wait_for(&hub, 10, "the gateway's new session", |s| {
        s.snapshot().status.is_some_and(|st| st.session_id != session)
    });

    assert!(service.shutdown(Duration::from_secs(5)));
}

/// Counts the MQTT explorer's messages it hears.
#[derive(Default)]
struct Feed(Mutex<usize>);

impl Observer for Feed {
    fn mqtt_message(&self, _state: &ServiceState, _message: &MqttMessage) {
        *self.0.lock().unwrap() += 1;
    }
}

#[test]
fn the_mqtt_feed_holds_both_directions_once() {
    let (_dir, paths) = folder(|_| {});
    let feed = Arc::new(Feed::default());
    let service = start(&paths, paced(Pace::FAST), feed.clone()).unwrap();
    let hub = service.handle();
    wait_for(&hub, 15, "the gateway online", online);
    let log = |topic: &str| -> Vec<MqttMessage> {
        hub.state()
            .mqtt_log(None)
            .into_iter()
            .filter(|m| m.topic == topic)
            .collect()
    };

    // The gateway's status (live here: the link subscribes before the bridge publishes it, so
    // the broker does not flag it as a retained replay).
    wait_for(&hub, 5, "the status in the feed", |s| {
        s.mqtt_log(None).iter().any(|m| m.topic == "tower/gateway/status")
    });
    let status = &log("tower/gateway/status")[0];
    assert!(!status.ours, "{status:?}");
    assert_eq!(status.direction, Direction::FromGateway);

    // A request: ours once (the broker's echo is not a second entry), the gateway's answer.
    hub.ask_gateway(Request::Describe).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let cmds = log("tower/gateway/cmd");
    assert_eq!(cmds.len(), 1, "{cmds:?}");
    assert!(
        cmds[0].ours && cmds[0].direction == Direction::ToGateway,
        "{cmds:?}"
    );
    let answers = hub
        .state()
        .mqtt_log(None)
        .into_iter()
        .filter(|m| m.topic.starts_with("tower/gateway/rsp/"))
        .count();
    assert_eq!(answers, 1);

    // The publish form: anything on the embedded broker (it reads `#`), once.
    hub.publish("elsewhere/test", b"hello".to_vec(), 0, false)
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let mine = log("elsewhere/test");
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!((mine[0].ours, mine[0].direction), (true, Direction::Other));
    assert_eq!(mine[0].payload.as_deref(), Some("hello"));

    // What the bridge would refuse, and what MQTT cannot publish.
    assert_eq!(
        hub.publish("tower/gateway/cmd", b"{}".to_vec(), 1, true),
        Err(Error::RetainForbidden)
    );
    assert!(matches!(
        hub.publish("tower/nodes/+/x", Vec::new(), 0, false),
        Err(Error::Invalid(_))
    ));
    assert!(*feed.0.lock().unwrap() > 0, "the observer hears the feed");

    // Cleared, it keeps counting.
    let last = hub.state().mqtt_log(None).last().map(|m| m.seq).unwrap();
    // It answers when the feed is empty: what is there now came after.
    hub.clear_mqtt_log().unwrap();
    assert!(hub.state().mqtt_log(None).iter().all(|m| m.seq > last));
    hub.publish("elsewhere/test", b"again".to_vec(), 0, false)
        .unwrap();
    assert!(
        hub.state()
            .mqtt_log(Some(last))
            .iter()
            .any(|m| m.payload.as_deref() == Some("again"))
    );

    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn a_property_set_is_confirmed_by_the_nodes_report() {
    let (_dir, paths) = folder(|_| {});
    let service = start(&paths, paced(Pace::FAST), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    wait_for(&hub, 15, "the relay of the control node and a button", |s| {
        let nodes = s.nodes();
        nodes
            .iter()
            .any(|n| n.node.kind == "actuator" && n.states.contains_key("power-relay"))
            && nodes.iter().any(|n| n.node.kind == "button")
    });
    let of_kind = |kind: &str| {
        hub.state()
            .nodes()
            .into_iter()
            .find(|n| n.node.kind == kind)
            .unwrap()
            .addr_num
    };
    let control = of_kind("actuator");
    let relay = |value: Value| hub.set_property(control, "power-relay", value, Some(Duration::from_secs(10)));
    let reported = || {
        hub.state().snapshot().nodes[&control].states["power-relay"]
            .value
            .clone()
    };

    // A wait of any length: the handle bounds it (an unbounded deadline would overflow).
    assert_eq!(
        hub.set_property(control, "power-relay", json!(true), Some(Duration::MAX)),
        Ok(SetOutcome {
            value: json!(true),
            confirmed: true
        })
    );
    assert_eq!(
        hub.set_property(
            control,
            "strip-color",
            json!("#00FF00"),
            Some(Duration::from_secs(10))
        ),
        Ok(SetOutcome {
            value: json!("#00ff00"),
            confirmed: true
        })
    );

    // A listening node takes the set at once; its report confirms it, and the state has it.
    for on in [true, false] {
        let outcome = relay(json!(on));
        assert_eq!(
            outcome,
            Ok(SetOutcome {
                value: json!(on),
                confirmed: true
            })
        );
        assert_eq!(reported(), json!(on));
    }
    // The value it already has, given as text: confirmed by the report this set brings (the
    // node reports a set it took even when the value did not change), not by the one before.
    assert_eq!(
        relay(json!("off")),
        Ok(SetOutcome {
            value: json!(false),
            confirmed: true
        })
    );

    // What the property table refuses never leaves.
    let sets = || {
        hub.state()
            .mqtt_log(None)
            .iter()
            .filter(|m| m.topic.contains("/set/"))
            .count()
    };
    let sent = sets();
    assert!(matches!(relay(json!("maybe")), Err(Error::BadValue(_))));
    assert_eq!(
        hub.set_property(control, "temperature/system", json!(20), None),
        Err(Error::NotSettable {
            property: "temperature/system",
            why: NotSettable::Measured
        })
    );
    assert_eq!(
        hub.set_property(control, "colour", json!(1), None),
        Err(Error::NoSuchProperty {
            kind: "actuator",
            property: "colour".into()
        })
    );
    assert_eq!(
        hub.set_property(0x0badc0de, "led", json!(true), None),
        Err(Error::UnknownNode(0x0badc0de))
    );
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(sets(), sent);

    // A sleeping node takes it after its next uplink: sent, and answered at once unconfirmed.
    let asked = Instant::now();
    assert_eq!(
        hub.set_property(of_kind("button"), "heartbeat", json!(600), None),
        Ok(SetOutcome {
            value: json!(600),
            confirmed: false
        })
    );
    assert!(asked.elapsed() < Duration::from_secs(1));
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(sets(), sent + 1);

    assert!(service.shutdown(Duration::from_secs(5)));
}

/// A data folder for a service in remote mode at a closed port: no gateway, no broker, no link.
/// For the tests of the service's own life.
fn offline_folder() -> (tempfile::TempDir, Paths) {
    let port = free_port();
    folder(|s| {
        s.gateway.mode = GatewayMode::Remote;
        s.remote.host = "127.0.0.1".into();
        s.remote.port = port;
    })
}

/// A raw image (an initial stack pointer in RAM, a Thumb reset vector in flash), loaded as the
/// app loads one of its set.
fn image() -> LoadedImage {
    let dir = tempfile::tempdir().unwrap();
    let mut image = vec![0u8; 64];
    image[..4].copy_from_slice(&0x2000_5000u32.to_le_bytes());
    image[4..8].copy_from_slice(&0x0800_0021u32.to_le_bytes());
    std::fs::write(dir.path().join("blinky.bin"), &image).unwrap();
    devices::load_image(dir.path(), "blinky").unwrap()
}

/// Every kind of call of a handle whose service stopped answers `Stopped`, at once: the requests
/// to the hub thread and the device actions (which would otherwise open a port).
fn assert_stopped(hub: &ServiceHandle) {
    let asked = Instant::now();
    assert!(hub.state().stopped());
    assert_eq!(hub.ask_gateway(Request::Describe), Err(Error::Stopped));
    assert_eq!(
        hub.node_shell(1, "node status", Duration::from_secs(10)),
        Err(Error::Stopped)
    );
    assert_eq!(hub.set_property(1, "led", json!(true), None), Err(Error::Stopped));
    assert_eq!(
        hub.publish("elsewhere/test", b"late".to_vec(), 0, false),
        Err(Error::Stopped)
    );
    assert_eq!(hub.save_settings(Settings::default()), Err(Error::Stopped));
    assert_eq!(hub.clear_mqtt_log(), Err(Error::Stopped));
    assert_eq!(hub.list_devices(), Err(Error::Stopped));
    assert_eq!(hub.describe_device("/dev/tower-none"), Err(Error::Stopped));
    assert_eq!(hub.reset_device("/dev/tower-none"), Err(Error::Stopped));
    assert_eq!(
        hub.flash_device("/dev/tower-none", &image(), &mut |_| {}),
        Err(Error::Stopped)
    );
    assert_eq!(hub.pair_by_cable("/dev/tower-none", "late"), Err(Error::Stopped));
    assert!(asked.elapsed() < Duration::from_secs(1), "nothing waits");
}

#[test]
fn a_second_service_on_the_folder_is_refused_until_the_first_has_stopped() {
    let (_dir, paths) = offline_folder();
    let first = start(&paths, None, Arc::new(Silent)).unwrap();
    let kept = first.handle();
    match start(&paths, None, Arc::new(Silent)) {
        Err(StartError::AlreadyRunning(holder)) => {
            assert_eq!(holder.program.as_deref(), Some("tower-hub-test"));
            assert_eq!(holder.pid, Some(std::process::id()));
        }
        other => panic!("the folder is in use: {:?}", other.err()),
    }
    // The hub thread holds the folder: once the shutdown saw it end, the folder is free, while
    // the first service is not dropped yet and a handle of it is still held.
    assert!(first.shutdown(Duration::from_secs(5)));
    let again = start(&paths, None, Arc::new(Silent)).unwrap();
    assert_eq!(kept.clear_mqtt_log(), Err(Error::Stopped));
    assert_eq!(again.handle().clear_mqtt_log(), Ok(()));
    assert!(again.shutdown(Duration::from_secs(5)));
    // A second shutdown has nothing left to wait for.
    assert!(first.shutdown(Duration::ZERO));
    drop(first);
}

#[test]
fn a_handle_outlives_its_service() {
    let (_dir, paths) = offline_folder();
    let service = start(&paths, None, Arc::new(Silent)).unwrap();
    let hub = service.handle();
    assert!(!hub.state().stopped());
    assert_eq!(hub.clear_mqtt_log(), Ok(()));

    // A clone on a thread of its own (a server's), held past the shutdown and past the drop:
    // each time it is told to, it tries every kind of call.
    let (go, told) = mpsc::channel::<()>();
    let (tried, done) = mpsc::channel::<()>();
    let theirs = hub.clone();
    let server = std::thread::spawn(move || {
        for () in told {
            assert_stopped(&theirs);
            // The state still reads: what the service knew last.
            assert_eq!(theirs.state().settings().prefix, "tower/");
            assert_eq!(theirs.state().gateway(), GatewayState::Off);
            assert!(theirs.state().snapshot().nodes.is_empty());
            assert!(theirs.state().mqtt_log(None).is_empty());
            tried.send(()).unwrap();
        }
    });
    let try_all = || {
        go.send(()).unwrap();
        done.recv_timeout(Duration::from_secs(10))
            .expect("the calls of a stopped service's handle return")
    };

    assert!(service.shutdown(Duration::from_secs(5)));
    try_all();
    assert_stopped(&hub);
    drop(service);
    try_all();
    assert_stopped(&hub);

    drop(go);
    server.join().unwrap();
}

#[test]
fn a_stop_answers_the_request_that_waits_for_the_gateway() {
    let (_dir, paths) = folder(|_| {});
    let service = start(&paths, paced(NO_JOIN), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    wait_for(&hub, 15, "the gateway online", online);
    // A pairing window nothing joins: its request waits for a minute.
    let theirs = hub.clone();
    let pairing = std::thread::spawn(move || theirs.ask_gateway(Request::PairingOpen { window: Some(60) }));
    wait_for(&hub, 10, "the window open", pairing_open);
    assert!(service.shutdown(Duration::from_secs(5)));
    assert_eq!(pairing.join().unwrap(), Err(Error::Stopped));
}

/// Holds the hub thread in `settings_changed` until it is released.
struct Hold {
    entered: mpsc::Sender<()>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl Observer for Hold {
    fn settings_changed(&self, _state: &ServiceState, _old: &Settings, _new: &Settings) {
        self.entered.send(()).unwrap();
        self.release.lock().unwrap().recv().unwrap();
    }
}

#[test]
fn a_request_still_queued_when_the_hub_thread_ends_is_answered() {
    let (_dir, paths) = offline_folder();
    let (entered, inside) = mpsc::channel();
    let (release, held) = mpsc::channel();
    let hold = Arc::new(Hold {
        entered,
        release: Mutex::new(held),
    });
    let service = start(&paths, None, hold).unwrap();
    let hub = service.handle();

    // The hub thread is busy with one request (held in the observer's callback)...
    let settings = (*hub.state().settings()).clone();
    let saving = {
        let hub = hub.clone();
        std::thread::spawn(move || hub.save_settings(settings))
    };
    inside
        .recv_timeout(Duration::from_secs(5))
        .expect("the hub thread in the callback");
    // ...the stop is queued behind it (a drop does not wait), and one more request behind the
    // stop, which the hub thread will never take.
    drop(service);
    let late = {
        let hub = hub.clone();
        std::thread::spawn(move || hub.clear_mqtt_log())
    };
    std::thread::sleep(Duration::from_millis(200));
    // The drop did not wait: the hub thread lives, so the folder is still held.
    assert!(matches!(
        start(&paths, None, Arc::new(Silent)),
        Err(StartError::AlreadyRunning(_))
    ));
    release.send(()).unwrap();

    // The request it was busy with is finished, the queued one answered by the stop.
    assert_eq!(saving.join().unwrap(), Ok(()));
    assert_eq!(late.join().unwrap(), Err(Error::Stopped));
}

/// Panics on the hub thread when the settings change.
struct Panics;

impl Observer for Panics {
    fn settings_changed(&self, _state: &ServiceState, _old: &Settings, _new: &Settings) {
        panic!("an observer that panics (this test's)");
    }
}

#[test]
fn a_hub_thread_that_panicked_counts_as_stopped() {
    let (_dir, paths) = offline_folder();
    let service = start(&paths, None, Arc::new(Panics)).unwrap();
    let hub = service.handle();
    let settings = (*hub.state().settings()).clone();
    // The request the thread died on does not wait forever.
    assert_eq!(hub.save_settings(settings), Err(Error::Stopped));
    // The thread ended: the stop flag is set, every call says so, the folder is free.
    assert!(service.shutdown(Duration::from_secs(5)));
    assert_stopped(&hub);
    let again = start(&paths, None, Arc::new(Silent)).unwrap();
    assert!(again.shutdown(Duration::from_secs(5)));
}

/// Calls a request of the handle from a callback, which the observer's contract forbids.
#[cfg(debug_assertions)]
#[derive(Default)]
struct CallsBack(std::sync::OnceLock<ServiceHandle>);

#[cfg(debug_assertions)]
impl Observer for CallsBack {
    fn settings_changed(&self, _state: &ServiceState, _old: &Settings, _new: &Settings) {
        let _ = self.0.get().expect("the handle").clear_mqtt_log();
    }
}

/// A debug build refuses the call that would wait for its own thread (a release build hangs,
/// so the test is a debug build's).
#[cfg(debug_assertions)]
#[test]
fn a_request_from_an_observers_callback_is_refused_in_a_debug_build() {
    let (_dir, paths) = offline_folder();
    let observer = Arc::new(CallsBack::default());
    let service = start(&paths, None, observer.clone()).unwrap();
    let hub = service.handle();
    assert!(observer.0.set(hub.clone()).is_ok());
    let settings = (*hub.state().settings()).clone();
    // The assertion fails on the hub thread, which ends: a stop, not a hang.
    assert_eq!(hub.save_settings(settings), Err(Error::Stopped));
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn a_generated_api_token_survives_a_restart() {
    // `folder` writes the defaults, which have no token (issue #34).
    let port = free_port();
    let (_dir, paths) = folder(|s| {
        s.gateway.mode = GatewayMode::Remote;
        s.remote.host = "127.0.0.1".into();
        s.remote.port = port;
    });
    let first = start(&paths, None, Arc::new(Silent)).unwrap();
    let token = first.handle().state().settings().api.token.clone();
    assert_eq!(token.len(), 48);
    assert!(first.shutdown(Duration::from_secs(5)));
    assert_eq!(
        Settings::load(&paths.settings()).settings.api.token,
        token,
        "saved"
    );
    let again = start(&paths, None, Arc::new(Silent)).unwrap();
    assert_eq!(
        again.handle().state().settings().api.token,
        token,
        "the same after a restart"
    );
    assert!(again.shutdown(Duration::from_secs(5)));
}

#[test]
fn remote_mode_without_a_broker_says_so() {
    let port = free_port();
    let (_dir, paths) = folder(|s| {
        s.gateway.mode = GatewayMode::Remote;
        s.remote.host = "127.0.0.1".into();
        s.remote.port = port;
    });
    let service = start(&paths, None, Arc::new(Silent)).unwrap();
    let hub = service.handle();
    wait_for(&hub, 10, "the link's connect error", |s| {
        matches!(s.link(), LinkState::Connecting { error: Some(_), .. })
    });
    assert_eq!(hub.state().gateway(), GatewayState::Off);
    // Nothing is sent while the link is down: the answer is at once.
    let asked = Instant::now();
    assert_eq!(hub.ask_gateway(Request::Describe), Err(Error::LinkDown));
    assert!(asked.elapsed() < Duration::from_secs(1));
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn settings_are_checked_and_saved() {
    let port = free_port();
    let (_dir, paths) = folder(|s| {
        s.gateway.mode = GatewayMode::Remote;
        s.remote.host = "127.0.0.1".into();
        s.remote.port = port;
    });
    let service = start(&paths, None, Arc::new(Silent)).unwrap();
    let hub = service.handle();
    let mut settings = (*hub.state().settings()).clone();

    settings.retention_days = 30;
    assert_eq!(hub.save_settings(settings.clone()), Ok(()));
    assert_eq!(Settings::load(&paths.settings()).settings.retention_days, 30);

    // Settings made from a base that changed meanwhile are refused, so the change is kept.
    let base = hub.state().settings();
    let mut theirs = (*base).clone();
    theirs.retention_days = 40;
    assert_eq!(hub.save_settings_over(&base, theirs.clone()), Ok(()));
    theirs.retention_days = 50;
    assert_eq!(hub.save_settings_over(&base, theirs), Err(Error::SettingsChanged));
    assert_eq!(hub.state().settings().retention_days, 40);

    settings.prefix = "bad#prefix/".into();
    assert!(matches!(hub.save_settings(settings), Err(Error::Invalid(_))));
    assert_eq!(
        hub.state().settings().prefix,
        "tower/",
        "a refused change is not taken on"
    );
    assert!(service.shutdown(Duration::from_secs(5)));
}

/// Wait until the gateway runs and its network is shown, under `prefix`.
fn wait_online(hub: &ServiceHandle, prefix: &str) {
    wait_for(hub, 15, "the gateway online with its nodes", |s| {
        matches!(s.gateway(), GatewayState::Running { .. })
            && s.snapshot().prefix == prefix
            && online(s)
            && s.nodes().len() == props::KINDS.len()
    });
}

#[test]
fn a_changed_prefix_restarts_the_gateway_at_once() {
    let (_dir, paths) = folder(|_| {});
    let service = start(&paths, paced(Pace::FAST), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    wait_online(&hub, "tower/");
    // The nodes are there before the link has all that the broker kept.
    let replayed = || hub.state().mqtt_log(None).iter().filter(|m| m.retained).count();
    let mut seen = None;
    while seen != Some(replayed()) {
        seen = Some(replayed());
        std::thread::sleep(Duration::from_millis(200));
    }
    let mut settings = (*hub.state().settings()).clone();
    settings.prefix = "home/".into();
    let before = hub.state().mqtt_log(None).last().map_or(0, |m| m.seq);
    assert_eq!(hub.save_settings(settings), Ok(()));
    wait_online(&hub, "home/");
    assert!(hub.ask_gateway(Request::Describe).is_ok());
    // The new link's replay of the retained topics: of the old prefix only the offline status.
    let old: Vec<(String, bool)> = (hub.state().mqtt_log(Some(before)).into_iter())
        .filter(|m| m.retained && m.topic.starts_with("tower/"))
        .map(|m| (m.topic, m.payload.is_some_and(|p| p.contains("offline"))))
        .collect();
    assert_eq!(old, [("tower/gateway/status".to_string(), true)]);
    assert!(service.shutdown(Duration::from_secs(5)));
}

/// A node that says nothing for now, as a sleeping one does between two reports: its last values are from the
/// history, and a gateway that starts again, which takes its nodes out of the broker first, keeps them.
#[test]
fn what_a_node_said_outlasts_the_gateway() {
    let (_dir, paths) = folder(|_| {});
    let network = "{past_hours: 1, nodes: [{kind: climate, offline: true, values: {co2: 700}}]}";
    let service = start(&paths, Some(network.parse().unwrap()), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    let co2 = |s: &ServiceState| {
        (s.nodes().first()).and_then(|n| Some((n.states.get("co2").cloned()?, n.heard_ts?)))
    };
    wait_for(&hub, 10, "the value from before", |s| {
        online(s) && co2(s).is_some()
    });
    let before = co2(hub.state());

    let mut settings = (*hub.state().settings()).clone();
    settings.gateway.reset_on_attach = !settings.gateway.reset_on_attach;
    assert_eq!(hub.save_settings(settings), Ok(()));
    wait_for(&hub, 10, "the gateway's stop", |s| s.nodes().is_empty());
    wait_for(&hub, 10, "the node again", |s| !s.nodes().is_empty());
    assert_eq!(co2(hub.state()), before);
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn the_mode_changes_to_remote_and_back_at_once() {
    let (_dir, paths) = folder(|_| {});
    let service = start(&paths, paced(Pace::FAST), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    wait_online(&hub, "tower/");

    // Remote: the link goes to the remote broker, the local gateway is off and says nothing more.
    let remote = free_port();
    let mut settings = (*hub.state().settings()).clone();
    settings.gateway.mode = GatewayMode::Remote;
    settings.remote.host = "127.0.0.1".into();
    settings.remote.port = remote;
    assert_eq!(hub.save_settings(settings.clone()), Ok(()));
    assert_eq!(hub.state().gateway(), GatewayState::Off);
    assert!(hub.state().nodes().is_empty());
    wait_for(
        &hub,
        10,
        "the link to the remote broker",
        |s| matches!(s.link(), LinkState::Connecting { target, error: Some(_) } if target.contains(&remote.to_string())),
    );
    std::thread::sleep(Duration::from_secs(1));
    assert_eq!(hub.state().gateway(), GatewayState::Off);

    assert_eq!(hub.state().snapshot().broker, BrokerState::Off, "nobody needs it");

    // And back, on a broker of the app's again.
    settings.gateway.mode = GatewayMode::Local;
    assert_eq!(hub.save_settings(settings), Ok(()));
    wait_online(&hub, "tower/");
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn a_changed_broker_starts_again_at_once() {
    let (_dir, paths) = folder(|_| {});
    let service = start(&paths, paced(Pace::FAST), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    wait_online(&hub, "tower/");
    let broker = |hub: &ServiceHandle| hub.state().snapshot().broker;
    let first = hub.state().settings().broker.bind.clone();
    assert!(
        matches!(broker(&hub), BrokerState::Listening { addr, login: false, .. } if addr == first),
        "{:?}",
        broker(&hub)
    );

    // Another address and a login: the gateway and the app are on it, and the old port is free.
    let mut settings = (*hub.state().settings()).clone();
    settings.broker.bind = format!("127.0.0.1:{}", free_port());
    settings.broker.username = "tower".into();
    settings.broker.password = "secret".into();
    let second = settings.broker.bind.clone();
    assert_eq!(hub.save_settings(settings.clone()), Ok(()));
    wait_for(
        &hub,
        10,
        "the broker on its new address",
        |s| matches!(s.snapshot().broker, BrokerState::Listening { addr, login: true, .. } if addr == second),
    );
    wait_online(&hub, "tower/");
    assert!(std::net::TcpListener::bind(&first).is_ok());

    // One that cannot start says why, and the next correction is taken at once.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    settings.broker.bind = taken.local_addr().unwrap().to_string();
    assert_eq!(hub.save_settings(settings.clone()), Ok(()));
    wait_for(&hub, 10, "the broker's error", |s| {
        matches!(s.snapshot().broker, BrokerState::Error { .. })
            && matches!(s.gateway(), GatewayState::Lost { .. })
    });
    settings.broker.bind = second;
    assert_eq!(hub.save_settings(settings), Ok(()));
    wait_online(&hub, "tower/");
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn a_broker_that_did_not_start_starts_once_its_port_is_free() {
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let (_dir, paths) = folder(|s| s.broker.bind = taken.local_addr().unwrap().to_string());
    let service = start(&paths, paced(Pace::FAST), Arc::new(Silent)).unwrap();
    let hub = service.handle();
    wait_for(&hub, 10, "the broker's error", |s| {
        matches!(s.gateway(), GatewayState::Lost { .. })
    });
    drop(taken);
    wait_online(&hub, "tower/");
    assert!(service.shutdown(Duration::from_secs(5)));
}
