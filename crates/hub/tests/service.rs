//! The service end to end, without hardware: the simulated dongle under the real bridge and the
//! embedded broker, the service's link reading the MQTT tree, RPCs through `gateway/cmd`. Each
//! test has a data folder of its own and a broker port of its own.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tower_hub::settings::GatewayMode;
use tower_hub::simulate::Pace;
use tower_hub::state::{EventSample, GatewayState, LinkState};
use tower_hub::{
    Direction, GatewayOp, MqttMessage, Observer, PairingWindow, Paths, PublishError, RpcError, Service,
    ServiceConfig, ServiceState, Settings, Silent, StartError,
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

/// A service on `paths`, simulated at `pace` or looking for its gateway as the settings say.
fn start(paths: &Paths, pace: Option<Pace>, observer: Arc<dyn Observer>) -> Result<Service, StartError> {
    Service::start(ServiceConfig {
        paths: paths.clone(),
        simulated: pace,
        program: "tower-hub-test".into(),
        version: "0".into(),
        observer,
    })
}

/// Wait up to `secs` for `done` to hold of the service's state.
fn wait_for(service: &Service, secs: u64, what: &str, done: impl Fn(&ServiceState) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done(service.state()) {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; the state: {:#?}",
            service.state().snapshot()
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
    let service = start(&paths, Some(Pace::FAST), events.clone()).unwrap();

    wait_for(&service, 10, "the gateway to run", |s| {
        matches!(s.gateway(), GatewayState::Running { .. })
    });
    wait_for(&service, 10, "the link", |s| {
        matches!(s.link(), LinkState::Connected { .. })
    });
    // The retained topics follow the connect.
    wait_for(&service, 10, "the gateway online", |s| {
        s.snapshot().status.is_some_and(|st| st.state == "online")
    });
    let status = service.state().snapshot().status.unwrap();
    assert_eq!(status.serial_port, tower_hub::simulate::PORT);

    // Every node introduces itself: the bridge learns its kind, names it and publishes its states.
    let all_kinds: BTreeSet<&str> = props::KINDS.iter().map(|k| k.name).collect();
    wait_for(&service, 15, "a named node of every kind with its states", |s| {
        let nodes = s.nodes();
        let kinds: BTreeSet<&str> = nodes.iter().map(|n| n.node.kind.as_str()).collect();
        kinds == all_kinds && nodes.iter().all(|n| !n.node.unnamed && !n.states.is_empty())
    });

    // A button or motion node reports an event now and then.
    wait_for(&service, 20, "an event", |_| !events.0.lock().unwrap().is_empty());

    // RPCs through gateway/cmd.
    let listed = service
        .rpc("node_list", json!({}), Duration::from_secs(5))
        .unwrap();
    assert_eq!(
        listed.as_array().map(Vec::len),
        Some(props::KINDS.len()),
        "{listed}"
    );
    match service.rpc("frobnicate", json!({}), Duration::from_secs(5)) {
        Err(RpcError::Failed(error)) => assert_eq!(error, "unknown op \"frobnicate\""),
        other => panic!("an unknown op is the gateway's error: {other:?}"),
    }

    // Pairing over the air: the window's answer is delayed until a node joins.
    let joined = service
        .gateway(GatewayOp::OpenPairing(PairingWindow::from_secs(10)))
        .unwrap();
    assert!(joined["joined"].is_string(), "{joined}");
    assert_eq!(joined["sas"].as_str().map(str::len), Some(6), "{joined}");
    wait_for(&service, 10, "the joined node in the registry", |s| {
        s.nodes().len() == props::KINDS.len() + 1
    });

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
    let service = start(&paths, Some(NO_JOIN), Arc::new(Silent)).unwrap();
    wait_for(&service, 15, "a named node of every kind", |s| {
        let nodes = s.nodes();
        nodes.len() == props::KINDS.len() && nodes.iter().all(|n| !n.node.unnamed)
    });
    let nodes = service.state().nodes();
    let (renamed, removed) = (nodes[0].node.addr.clone(), nodes[1].node.addr.clone());

    // A rename, sent trimmed.
    let rename = GatewayOp::Rename {
        addr: renamed.clone(),
        name: "  kitchen ".into(),
    };
    assert_eq!(service.gateway(rename), Ok(Value::Null));
    wait_for(&service, 10, "the new name", |s| {
        s.nodes()
            .iter()
            .any(|n| n.node.addr == renamed && n.node.name == "kitchen")
    });

    let remove = GatewayOp::Remove {
        addr: removed.clone(),
    };
    assert_eq!(service.gateway(remove), Ok(Value::Null));
    wait_for(&service, 10, "the removed node gone", |s| {
        s.nodes().iter().all(|n| n.node.addr != removed)
    });

    // A cancel: the window's own request, waiting on a thread with a handle of its own, answers
    // that no node joined.
    let handle = service.handle();
    let pairing =
        std::thread::spawn(move || handle.gateway(GatewayOp::OpenPairing(PairingWindow::from_secs(60))));
    wait_for(&service, 10, "the window open", |s| {
        s.snapshot().pairing.is_some_and(|p| p.state == "open")
    });
    assert_eq!(service.gateway(GatewayOp::CancelPairing), Ok(Value::Null));
    assert_eq!(pairing.join().unwrap(), Ok(json!({ "joined": null })));

    // A reboot answers at once; the gateway comes back in a new session.
    let session = service.state().snapshot().status.unwrap().session_id;
    assert_eq!(service.gateway(GatewayOp::Reboot), Ok(Value::Null));
    wait_for(&service, 10, "the gateway's new session", |s| {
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
    let service = start(&paths, Some(Pace::FAST), feed.clone()).unwrap();
    wait_for(&service, 15, "the gateway online", |s| {
        s.snapshot().status.is_some_and(|st| st.state == "online")
    });
    let log = |topic: &str| -> Vec<MqttMessage> {
        service
            .state()
            .mqtt_log(None)
            .into_iter()
            .filter(|m| m.topic == topic)
            .collect()
    };

    // The gateway's status (live here: the link subscribes before the bridge publishes it, so
    // the broker does not flag it as a retained replay).
    wait_for(&service, 5, "the status in the feed", |s| {
        s.mqtt_log(None).iter().any(|m| m.topic == "tower/gateway/status")
    });
    let status = &log("tower/gateway/status")[0];
    assert!(!status.ours, "{status:?}");
    assert_eq!(status.direction, Direction::FromGateway);

    // An RPC: our request once (the broker's echo is not a second entry), the gateway's answer.
    service
        .rpc("node_list", json!({}), Duration::from_secs(5))
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let cmds = log("tower/gateway/cmd");
    assert_eq!(cmds.len(), 1, "{cmds:?}");
    assert!(
        cmds[0].ours && cmds[0].direction == Direction::ToGateway,
        "{cmds:?}"
    );
    let answers = service
        .state()
        .mqtt_log(None)
        .into_iter()
        .filter(|m| m.topic.starts_with("tower/gateway/rsp/"))
        .count();
    assert_eq!(answers, 1);

    // The publish form: anything on the embedded broker (it reads `#`), once.
    service
        .publish("elsewhere/test", b"hello".to_vec(), 0, false)
        .unwrap();
    std::thread::sleep(Duration::from_millis(300));
    let mine = log("elsewhere/test");
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert_eq!((mine[0].ours, mine[0].direction), (true, Direction::Other));
    assert_eq!(mine[0].payload.as_deref(), Some("hello"));

    // What the bridge would refuse, and what MQTT cannot publish.
    assert_eq!(
        service.publish("tower/gateway/cmd", b"{}".to_vec(), 1, true),
        Err(PublishError::RetainForbidden)
    );
    assert!(matches!(
        service.publish("tower/nodes/+/x", Vec::new(), 0, false),
        Err(PublishError::Invalid(_))
    ));
    assert!(*feed.0.lock().unwrap() > 0, "the observer hears the feed");

    // Cleared, it keeps counting.
    let last = service.state().mqtt_log(None).last().map(|m| m.seq).unwrap();
    service.clear_mqtt_log();
    wait_for(&service, 5, "the feed cleared", |s| {
        s.mqtt_log(None).iter().all(|m| m.seq > last)
    });
    service
        .publish("elsewhere/test", b"again".to_vec(), 0, false)
        .unwrap();
    assert!(
        service
            .state()
            .mqtt_log(Some(last))
            .iter()
            .any(|m| m.payload.as_deref() == Some("again"))
    );

    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn a_second_service_on_the_folder_is_refused() {
    // Remote mode at a closed port: no gateway, no broker; the lock is what is tested.
    let port = free_port();
    let (_dir, paths) = folder(|s| {
        s.gateway.mode = GatewayMode::Remote;
        s.remote.host = "127.0.0.1".into();
        s.remote.port = port;
    });
    let first = start(&paths, None, Arc::new(Silent)).unwrap();
    match start(&paths, None, Arc::new(Silent)) {
        Err(StartError::AlreadyRunning(holder)) => {
            assert_eq!(holder.program.as_deref(), Some("tower-hub-test"));
            assert_eq!(holder.pid, Some(std::process::id()));
        }
        other => panic!("the folder is in use: {:?}", other.err()),
    }
    assert!(first.shutdown(Duration::from_secs(5)));
    // Released with the first one.
    drop(first);
    let again = start(&paths, None, Arc::new(Silent)).unwrap();
    assert!(again.shutdown(Duration::from_secs(5)));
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
    let token = first.state().settings().api.token.clone();
    assert_eq!(token.len(), 48);
    assert!(first.shutdown(Duration::from_secs(5)));
    drop(first);
    assert_eq!(
        Settings::load(&paths.settings()).settings.api.token,
        token,
        "saved"
    );
    let again = start(&paths, None, Arc::new(Silent)).unwrap();
    assert_eq!(
        again.state().settings().api.token,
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
    wait_for(&service, 10, "the link's connect error", |s| {
        matches!(s.link(), LinkState::Connecting { error: Some(_), .. })
    });
    assert_eq!(service.state().gateway(), GatewayState::Off);
    // Nothing is sent while the link is down: the answer is at once.
    let asked = Instant::now();
    assert_eq!(
        service.rpc("node_list", json!({}), Duration::from_secs(5)),
        Err(RpcError::LinkDown)
    );
    assert!(asked.elapsed() < Duration::from_secs(1));
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn settings_are_saved_and_say_when_they_apply() {
    let port = free_port();
    let (_dir, paths) = folder(|s| {
        s.gateway.mode = GatewayMode::Remote;
        s.remote.host = "127.0.0.1".into();
        s.remote.port = port;
    });
    let service = start(&paths, None, Arc::new(Silent)).unwrap();
    let mut settings = (*service.state().settings()).clone();

    settings.retention_days = 30;
    assert_eq!(
        service.save_settings(settings.clone()),
        Ok(tower_hub::Applied::Now)
    );
    assert_eq!(Settings::load(&paths.settings()).settings.retention_days, 30);

    settings.gateway.mode = GatewayMode::Local;
    assert_eq!(
        service.save_settings(settings.clone()),
        Ok(tower_hub::Applied::AtNextStart)
    );

    settings.prefix = "bad#prefix/".into();
    assert!(service.save_settings(settings).is_err());
    assert_eq!(
        service.state().settings().prefix,
        "tower/",
        "a refused change is not taken on"
    );
    assert!(service.shutdown(Duration::from_secs(5)));
}
