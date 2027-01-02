//! The rules on a simulated network: what the nodes say starts them, what they set reaches the nodes, and
//! they are there again after a restart. What a rule means is tested in `tower-rules`.

use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tower_hub::rules::Rule;
use tower_hub::scenario::Scenario;
use tower_hub::{Error, Paths, Service, ServiceConfig, ServiceHandle, Settings, Silent};
use tower_mqtt::payload::State;

const BUTTON: &str = "0x51570401";
const HALL: &str = "0x51570301";

struct Rig {
    dir: tempfile::TempDir,
    service: Service,
    hub: ServiceHandle,
}

impl Rig {
    fn start(dir: tempfile::TempDir) -> Self {
        let begun = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let port = (std::net::TcpListener::bind("127.0.0.1:0").and_then(|l| l.local_addr())).unwrap();
        let paths = Paths::at(dir.path());
        let mut settings = Settings::default();
        settings.broker.bind = port.to_string();
        settings.save(&paths.settings()).unwrap();
        let file = dir.path().join("network.json");
        let nodes = json!({"pace": "fast", "nodes": [
            {"kind": "button", "name": "Button", "addr": BUTTON},
            {"kind": "actuator", "name": "Hall", "addr": HALL},
        ]});
        std::fs::write(&file, nodes.to_string()).unwrap();
        let service = Service::start(ServiceConfig {
            paths,
            simulated: Some(Scenario::load(&file).unwrap()),
            program: "tower-hub-test".into(),
            version: "0".into(),
            firmware_dir: None,
            flows: None,
            observer: Arc::new(Silent),
        })
        .unwrap();
        let hub = service.handle();
        let rig = Self { dir, service, hub };
        // What they said in an earlier run is there from the start.
        for (node, prop) in [(HALL, "power-relay"), (BUTTON, "heartbeat")] {
            rig.wait(prop, || {
                rig.said(node, prop).is_some_and(|state| state.ts >= begun)
            });
        }
        rig
    }

    fn wait(&self, what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(15);
        while !done() {
            assert!(Instant::now() < deadline, "no {what}: {:#?}", self.log());
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn said(&self, node: &str, prop: &str) -> Option<State> {
        let nodes = self.hub.state().nodes();
        nodes
            .iter()
            .find(|n| n.node.addr == node)?
            .states
            .get(prop)
            .cloned()
    }

    fn hall(&self, prop: &str) -> Option<Value> {
        Some(self.said(HALL, prop)?.value)
    }

    fn simulate(&self, cmd: Value) {
        self.hub.simulate(serde_json::from_value(cmd).unwrap()).unwrap();
    }

    fn save(&self, rule: Value) -> Result<Rule, Error> {
        self.hub.save_rule(serde_json::from_value(rule).unwrap())
    }

    /// What the rules did, as the window gets it, without numbers and times.
    fn log(&self) -> Vec<Value> {
        let lines = self.hub.state().rule_log(None).into_iter();
        let said = lines.map(|l| {
            let mut said = serde_json::to_value(l.what).unwrap();
            said["rule"] = said["rule"]["id"].take();
            said
        });
        said.collect()
    }

    /// The next run begins in another second: then what a node says in it is told from what it said before.
    fn stop(self) -> tempfile::TempDir {
        assert!(self.service.shutdown(Duration::from_secs(5)));
        std::thread::sleep(Duration::from_secs(1));
        self.dir
    }
}

#[test]
fn rules_hear_the_nodes_and_set_them() {
    let rig = Rig::start(tempfile::tempdir().unwrap());
    let before = rig.hall("power-relay").unwrap().as_bool().unwrap();
    let held = rig
        .save(json!({
            "name": "The hall light", "enabled": true,
            "when": { "kind": "event", "addr": BUTTON, "prop": "button", "value": "hold" },
            "then": [
                { "kind": "set", "addr": HALL, "prop": "power-relay", "to": "toggle" },
                // Past the end of the scale it is the end.
                { "kind": "set", "addr": HALL, "prop": "strip-brightness", "to": { "add": 1000 } },
                { "kind": "notify" },
            ],
        }))
        .unwrap();
    rig.simulate(json!({ "do": "set", "node": BUTTON, "prop": "button", "value": "hold" }));
    rig.wait("the relay switched", || {
        rig.hall("power-relay") == Some(json!(!before))
    });
    rig.wait("the brightness", || {
        rig.hall("strip-brightness") == Some(json!(100))
    });
    let did = rig.log();
    assert_eq!(
        did[0],
        json!({ "rule": held.id, "what": "started", "ended": "done" })
    );
    assert_eq!(
        did[1],
        json!({ "rule": held.id, "what": "set", "addr": HALL, "prop": "power-relay", "value": !before })
    );
    assert_eq!(did[3], json!({ "rule": held.id, "what": "notify", "text": "" }));

    // A rule is checked before it is kept.
    let wrong = |change: fn(&mut Value)| {
        let mut rule = serde_json::to_value(&held).unwrap();
        change(&mut rule);
        rig.save(rule).unwrap_err().code()
    };
    assert_eq!(wrong(|r| r["when"]["addr"] = json!("0x00000001")), "unknown_node");
    assert_eq!(wrong(|r| r["when"]["prop"] = json!("motion")), "no_such_property");
    assert_eq!(wrong(|r| r["when"]["value"] = json!("wink")), "bad_value");
    assert_eq!(
        wrong(|r| r["then"][0]["prop"] = json!("temperature/system")),
        "not_settable"
    );
    assert_eq!(wrong(|r| r["then"][0]["to"] = json!({ "add": 1 })), "invalid");
    assert_eq!(
        wrong(|r| r["then"] = json!([{ "kind": "wait", "ms": 5 }])),
        "invalid"
    );
    assert_eq!(wrong(|r| r["id"] = json!("r-00000000")), "no_rule");
    assert_eq!(
        wrong(|r| r["when"] = json!({ "kind": "changes", "addr": HALL, "prop": "power-relay" })),
        "rule_starts_itself"
    );
    assert_eq!(
        wrong(
            |r| r["only_if"] = json!([{ "kind": "time", "from": { "hour": 8, "minute": 0 }, "to": { "hour": 9, "minute": 0 }, "days": 0 }])
        ),
        "invalid"
    );

    // It runs when asked to, turned off or on, and after a restart.
    let off = rig.save(
        json!({ "enabled": false, "id": held.id, "name": held.name, "when": held.when, "then": held.then }),
    );
    off.unwrap();
    rig.hub.run_rule(&held.id).unwrap();
    rig.wait("the relay back", || {
        rig.hall("power-relay") == Some(json!(before))
    });
    rig.hub.save_rule(held.clone()).unwrap();
    let rig = Rig::start(rig.stop());
    assert_eq!(rig.hub.state().snapshot().rules, std::slice::from_ref(&held));
    let before = rig.hall("power-relay").unwrap().as_bool().unwrap();
    rig.simulate(json!({ "do": "set", "node": BUTTON, "prop": "button", "value": "hold" }));
    rig.wait("the relay after the restart", || {
        rig.hall("power-relay") == Some(json!(!before))
    });

    rig.hub.delete_rule(&held.id).unwrap();
    assert_eq!(rig.hub.run_rule(&held.id), Err(Error::NoRule));

    // Of a file with something wrong in it, the rest is kept, and the file beside it.
    let paths = Paths::at(rig.dir.path());
    let dir = rig.stop();
    let file = json!({ "version": 1, "rules": [{ "when": "always" }, held] });
    std::fs::write(paths.rules(), file.to_string()).unwrap();
    let rig = Rig::start(dir);
    assert_eq!(rig.hub.state().snapshot().rules, std::slice::from_ref(&held));
    // Once: what is left is the file now.
    let rig = Rig::start(rig.stop());
    assert_eq!(rig.hub.state().snapshot().rules, [held]);
    let kept = std::fs::read_dir(rig.dir.path()).unwrap().flatten();
    assert_eq!(
        kept.filter(|f| f.file_name().to_string_lossy().starts_with("rules.json.bak"))
            .count(),
        1
    );
    rig.stop();
}
