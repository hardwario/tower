//! `tower nodes` and `tower net` against a running gateway: `tower gateway --service` on its
//! simulated dongle with the embedded broker on a free loopback port, driven through the compiled
//! binary as a person or a script does. No hardware.

#![cfg(feature = "simulate")]

use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

use assert_cmd::assert::Assert;
use predicates::prelude::*;
use predicates::str::{contains, is_match};

/// The two nodes of the scenario, and the one a pairing window lets join.
const LAMP: &str = "0x51570101";
const HALL: &str = "0x51570102";
const NEW: &str = "0x51570103";

struct Gateway {
    process: Child,
    /// The service's log as it is written, and what of it was read so far.
    log: Receiver<String>,
    seen: Vec<String>,
    broker: String,
    _scenario: tempfile::NamedTempFile,
}

impl Gateway {
    /// Up, with both nodes in its registry. The port it is given was free a moment ago: if another
    /// program took it meanwhile, again with another one.
    fn start() -> Self {
        (0..5)
            .find_map(|_| Self::start_on_a_free_port())
            .expect("a port nobody takes")
    }

    fn start_on_a_free_port() -> Option<Self> {
        let mut scenario = tempfile::Builder::new().suffix(".yaml").tempfile().unwrap();
        std::io::Write::write_all(
            &mut scenario,
            b"pace: fast\nnodes:\n  - {kind: control, name: lamp}\n  - {kind: climate, name: hall, offline: true}\n",
        )
        .unwrap();
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let broker = format!("127.0.0.1:{port}");
        let mut process = tower()
            .args(["gateway", "--service", "--broker", &broker, "--simulate"])
            .arg(scenario.path())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // Read all the time: a full pipe (4 KB on Windows) would stop the gateway.
        let stderr = BufReader::new(process.stderr.take().unwrap());
        let (line, log) = mpsc::channel();
        std::thread::spawn(move || {
            stderr
                .lines()
                .map_while(Result::ok)
                .try_for_each(|text| line.send(text))
        });
        let mut gateway = Self {
            process,
            log,
            seen: Vec::new(),
            broker,
            _scenario: scenario,
        };
        // The dongle and the broker answer in either order.
        if gateway.wait_log_or(
            "registry: 2 node(s) · lamp · hall",
            "cannot host the embedded MQTT broker",
        ) {
            return None;
        }
        gateway.wait_log("mqtt up");
        Some(gateway)
    }

    /// Wait until a line of the service's log, from its start on, holds `text`.
    fn wait_log(&mut self, text: &str) {
        self.wait_log_or(text, text);
    }

    /// The same, or until one holds `other`: whether it was that one.
    fn wait_log_or(&mut self, text: &str, other: &str) -> bool {
        let end = Instant::now() + Duration::from_secs(30);
        loop {
            let seen = |text: &str| self.seen.iter().any(|line| line.contains(text));
            if seen(text) || seen(other) {
                return !seen(text);
            }
            match self
                .log
                .recv_timeout(end.saturating_duration_since(Instant::now()))
            {
                Ok(line) => self.seen.push(line),
                Err(why) => panic!("no \"{text}\" ({why}) in:\n{}", self.seen.join("\n")),
            }
        }
    }

    fn run(&self, group: &str, args: &[&str]) -> Assert {
        assert_cmd::Command::from_std(tower())
            .args([group, "--mqtt", &self.broker])
            .args(args)
            .timeout(Duration::from_secs(30))
            .assert()
    }

    fn nodes(&self, args: &[&str]) -> Assert {
        self.run("nodes", args)
    }

    /// What `tower nodes` prints as JSON comes to hold.
    fn eventually(&self, args: &[&str], holds: impl Fn(&serde_json::Value) -> bool) {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let done = self.nodes(args);
            let printed = serde_json::from_slice(&done.get_output().stdout).unwrap_or_default();
            if holds(&printed) {
                return;
            }
            assert!(Instant::now() < end, "{args:?} still prints {printed}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.process.kill();
        let _ = self.process.wait();
    }
}

/// The binary, deaf to the login an operator's shell may hold.
fn tower() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tower"));
    command
        .env_remove("TOWER_MQTT_USER")
        .env_remove("TOWER_MQTT_PASSWORD");
    command
}

fn json(done: &Assert) -> serde_json::Value {
    serde_json::from_slice(&done.get_output().stdout).expect("JSON on stdout")
}

#[test]
fn nodes_are_listed_shown_renamed_and_removed() {
    let gateway = Gateway::start();
    gateway.nodes(&["list"]).success().stdout(
        contains(LAMP)
            .and(contains("lamp"))
            .and(contains("control"))
            .and(contains(HALL)),
    );
    let list = json(&gateway.nodes(&["list", "--json"]).success());
    assert_eq!(list.as_array().unwrap().len(), 2);
    assert_eq!(list[0]["sleeping"], false, "a control node listens");

    // By name or by address; the key only for who asks for it.
    let shown = json(&gateway.nodes(&["show", "lamp", "--json"]).success());
    assert_eq!((&shown["addr"], shown.get("key")), (&LAMP.into(), None));
    let shown = json(&gateway.nodes(&["show", LAMP, "--json", "--keys"]).success());
    assert_eq!(shown["key"].as_str().map(str::len), Some(32), "AES-128 in hex");
    assert!(shown["tx_floor"].is_u64() && shown["rx_floor"].is_u64());

    gateway.nodes(&["rename", "lamp", "Desk lamp"]).success();
    gateway
        .nodes(&["show", "Desk lamp"])
        .success()
        .stdout(contains(LAMP));
    gateway
        .nodes(&["show", "lamp"])
        .code(1)
        .stderr(contains("no node named \"lamp\" (known: Desk lamp, hall)"));

    gateway
        .nodes(&["remove", "hall"])
        .success()
        .stdout(contains(HALL));
    gateway.nodes(&["list"]).success().stdout(contains("hall").not());
}

#[test]
fn a_node_gets_a_new_key() {
    let gateway = Gateway::start();
    let key = |node: &str| {
        let shown = json(&gateway.nodes(&["show", node, "--json", "--keys"]).success());
        shown["key"].as_str().expect("the key").to_string()
    };
    let old = key("lamp");
    gateway
        .nodes(&["renew-key", "lamp"])
        .success()
        .stdout(contains(format!("{LAMP} has a new key")));
    assert_ne!(key("lamp"), old);

    // Out of range: the gateway goes on asking, and tells no key meanwhile.
    gateway
        .nodes(&["renew-key", "hall", "--timeout", "300"])
        .code(124)
        .stderr(contains("has no new key yet"));
    let shown = json(&gateway.nodes(&["show", "hall", "--json"]).success());
    assert_eq!(shown["renewing"], true);
    gateway
        .nodes(&["show", "hall", "--keys"])
        .code(1)
        .stderr(contains("busy"));

    // A restart of the gateway loses the request, which whoever waits for it is told.
    let mut waits = tower()
        .args(["nodes", "--mqtt", &gateway.broker, "renew-key", "hall"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    std::thread::sleep(Duration::from_secs(1));
    gateway.run("net", &["reboot"]).success();
    let mut told = String::new();
    std::io::Read::read_to_string(&mut waits.stderr.take().unwrap(), &mut told).unwrap();
    assert_eq!(waits.wait().unwrap().code(), Some(1), "{told}");
    assert!(told.contains("forgot the request"), "{told}");

    // Not waiting for it still asks for it.
    gateway
        .nodes(&["renew-key", "hall", "--no-wait"])
        .success()
        .stdout(contains(HALL));
    gateway.eventually(&["show", "hall", "--json"], |hall| hall["renewing"] == true);
    gateway.nodes(&["renew-key", "attic"]).code(1);
}

#[test]
fn a_node_answers_its_shell_and_a_sleeping_one_keeps_its_commands() {
    let gateway = Gateway::start();
    gateway
        .nodes(&["shell", "lamp", "system resource print"])
        .success()
        .stdout(contains("ok (simulated)"));

    // Out of range: the command waits on the gateway, and can be taken back.
    gateway
        .nodes(&["shell", "hall", "system resource print", "--timeout", "300"])
        .code(124)
        .stderr(contains("still pending on the gateway"));
    let pending = json(&gateway.nodes(&["pending", "hall", "--json"]).success());
    assert_eq!(pending[0]["line"], "system resource print");
    let command = pending[0]["ref"].to_string();
    gateway.nodes(&["dequeue", "hall", &command]).success();
    gateway
        .nodes(&["pending", "hall"])
        .success()
        .stdout(contains("no queued commands"));
    gateway.nodes(&["dequeue", "hall", &command]).code(1);

    // Not waiting for the reply still sends the command.
    gateway
        .nodes(&["shell", "hall", "node status", "--no-wait"])
        .success()
        .stdout(contains("sent for").and(contains(HALL)));
    gateway.eventually(&["pending", "hall", "--json"], |pending| {
        pending[0]["line"] == "node status"
    });
}

#[test]
fn a_nodes_values_are_read_and_set() {
    let gateway = Gateway::start();
    // What the node reported, in words; what it takes is listed with it.
    gateway.eventually(&["values", "lamp", "--json"], |values| {
        values["power-relay"]["value"] == false && values["heartbeat"]["ts"].is_u64()
    });
    gateway.nodes(&["values", "lamp"]).success().stdout(
        contains("PROPERTY")
            .and(is_match("(?m)^power-relay +off +.* on or off$").unwrap())
            .and(is_match("(?m)^heartbeat +900 s .* s, whole$").unwrap()),
    );

    // A set is done when the node reports it.
    gateway
        .nodes(&["set", "lamp", "power-relay", "on"])
        .success()
        .stdout("power-relay on\n");
    gateway
        .nodes(&["values", "lamp", "power-relay"])
        .success()
        .stdout("on\n");
    // Setting what it is already is reported all the same.
    gateway
        .nodes(&["set", LAMP, "power-relay", "true"])
        .success()
        .stdout("power-relay on\n");
    gateway
        .nodes(&["set", "lamp", "power-relay", "off", "--no-wait"])
        .success()
        .stdout("sent to lamp\n");
    gateway.eventually(&["values", "lamp", "power-relay", "--json"], |state| {
        state["value"] == false
    });

    // What the bridge would refuse in its own log is said here.
    for (args, why) in [
        (
            ["lamp", "power-relay", "maybe"],
            "power-relay takes on or off, not \"maybe\"",
        ),
        (["lamp", "heartbeat", "-1"], "heartbeat takes "),
        (
            ["lamp", "relay", "on"],
            "has no property \"relay\" (it takes: power-relay",
        ),
        (["lamp", "band", "us915"], "USB cable only"),
        (["lamp", "temperature/system", "20"], "what the node reports"),
        ([NEW, "power-relay", "on"], "no node 0x51570103"),
    ] {
        let mut line = vec!["set"];
        line.extend(args);
        gateway.nodes(&line).code(1).stderr(contains(why));
    }
    gateway
        .nodes(&["values", "lamp", "co2"])
        .code(1)
        .stderr(contains("has no value \"co2\" (it reports: "));

    // Nobody confirms in no time.
    gateway
        .nodes(&["set", "lamp", "heartbeat", "600", "--timeout", "0"])
        .code(124)
        .stderr(contains("has not reported it within the wait window"));

    // Never heard: no values, and the gateway can't tell what it takes.
    gateway
        .nodes(&["values", "hall"])
        .success()
        .stdout(contains("has not reported anything yet"));
    gateway
        .nodes(&["values", "hall", "heartbeat"])
        .code(1)
        .stderr(contains("hall has not reported heartbeat yet"));
    gateway
        .nodes(&["set", "hall", "heartbeat", "60"])
        .code(1)
        .stderr(contains("does not know yet what hall is"));
}

#[test]
fn reports_are_followed_as_they_come() {
    let gateway = Gateway::start();
    gateway.eventually(&["values", "lamp", "--json"], |values| {
        values["power-relay"]["value"] == false
    });
    let mut watch = tower()
        .args(["nodes", "--mqtt", &gateway.broker, "watch", "lamp", "--csv"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(watch.stdout.take().unwrap()).lines();
    assert_eq!(
        lines.next().unwrap().unwrap(),
        "time,address,name,type,property,value,unit"
    );
    let mut said = String::new();
    BufReader::new(watch.stderr.take().unwrap())
        .read_line(&mut said)
        .unwrap();
    assert!(said.contains("watching"), "{said}");
    gateway.nodes(&["set", "lamp", "power-relay", "on"]).success();
    let line = lines
        .map(Result::unwrap)
        .find(|line| line.contains(",power-relay,"))
        .unwrap();
    assert!(
        line.ends_with(&format!(",{LAMP},lamp,state,power-relay,on,")),
        "{line}: what was before is not told"
    );
    watch.kill().unwrap();
    watch.wait().unwrap();

    gateway
        .nodes(&["watch", NEW])
        .code(1)
        .stderr(contains("no node 0x51570103"));
}

#[test]
fn a_node_pairs_over_the_air_and_gets_its_name() {
    let gateway = Gateway::start();
    gateway
        .nodes(&["add"])
        .code(1)
        .stderr(contains("--ota or --port"));
    gateway
        .nodes(&["add", "--ota", "--window", "20", "--name", "porch"])
        .success()
        .stdout(contains(format!("paired {NEW}")).and(contains("named \"porch\"")));
    gateway.nodes(&["show", "porch"]).success().stdout(contains(NEW));
}

#[test]
fn the_network_says_how_it_is_and_reboots() {
    let mut gateway = Gateway::start();
    gateway
        .run("net", &["status"])
        .success()
        .stdout(contains("online").and(contains("2 node(s)")));
    let before = json(&gateway.run("net", &["status", "--json"]).success());
    assert_eq!(
        (&before["state"], &before["serial_up"]),
        (&"online".into(), &true.into())
    );
    gateway
        .run("net", &["reboot"])
        .success()
        .stdout(contains("gateway back, session"));
    let after = json(&gateway.run("net", &["status", "--json"]).success());
    assert_ne!(before["session_id"], after["session_id"]);
    gateway.wait_log("gateway rebooted");

    // Another prefix is another network, and there is none.
    let begin = Instant::now();
    gateway
        .run("net", &["--prefix", "elsewhere/", "status"])
        .code(1)
        .stderr(contains("no gateway has ever bridged"));
    assert!(begin.elapsed() < Duration::from_secs(10));
    // How long to wait for a node is not how long to wait for a gateway.
    gateway
        .nodes(&[
            "--prefix",
            "elsewhere/",
            "shell",
            "lamp",
            "?",
            "--timeout",
            "60000",
        ])
        .code(124)
        .stderr(contains("no gateway response"));
}
