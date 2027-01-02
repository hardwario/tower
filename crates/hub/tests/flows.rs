//! Node-RED as the app runs it, on a simulated gateway: who may open it, that its flows reach the broker with
//! the app's login, what becomes of a flow that ends it, and that nothing is left when the service stops.
//!
//! It needs what `just gui flows` builds (the official Node.js and Node-RED), so the plain test run leaves it
//! out: `just gui flows-test`.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tower_hub::flows::{FlowsLevel, FlowsPage, FlowsState};
use tower_hub::scenario::Scenario;
use tower_hub::settings::Language;
use tower_hub::{Error, FlowsConfig, Paths, Service, ServiceConfig, ServiceHandle, Settings, Silent};

const FRAME: &str = "tauri://localhost";

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < Duration::from_secs(60), "no {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn free_port() -> u16 {
    let free = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    free.local_addr().unwrap().port()
}

fn start(dir: &Path) -> Service {
    let paths = Paths::at(dir);
    let mut settings = Settings::default();
    settings.broker.bind = format!("127.0.0.1:{}", free_port());
    settings.broker.username = "classroom".into();
    settings.broker.password = "a \"difficult\" one".into();
    settings.prefix = "school/".into();
    settings.save(&paths.settings()).unwrap();
    Service::start(ServiceConfig {
        paths,
        simulated: Some(Scenario::default()),
        program: "tower-hub-test".into(),
        version: "0".into(),
        firmware_dir: None,
        flows: Some(FlowsConfig {
            files: PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../gui/src-tauri/flows"),
            frames: vec![FRAME.into()],
            system_language: Language::Cs,
        }),
        observer: Arc::new(Silent),
    })
    .unwrap()
}

fn enable(hub: &ServiceHandle, enabled: bool) {
    let mut settings = Settings::clone(&hub.state().settings());
    settings.flows.enabled = enabled;
    hub.save_settings(settings).unwrap();
}

/// The port once it runs (`safe`: without its flows).
fn running(hub: &ServiceHandle, safe: bool) -> u16 {
    let start = Instant::now();
    loop {
        match hub.state().snapshot().flows {
            FlowsState::Running { port, safe: now } if now == safe => return port,
            FlowsState::Failed { error, .. } => panic!("{error}: {:#?}", hub.state().flows_log(None)),
            state if start.elapsed() > Duration::from_secs(40) => {
                panic!("{state:?} after 40 s: {:#?}", hub.state().flows_log(None))
            }
            _ => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// One request; `headers` come after a right `Host` unless they bring their own. The head of the answer, then
/// its body.
fn ask(port: u16, request: &str, headers: &[&str], body: &str) -> (String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
    let mut head = format!("{request} HTTP/1.1\r\n");
    if !headers.iter().any(|h| h.starts_with("Host:")) {
        head += &format!("Host: 127.0.0.1:{port}\r\n");
    }
    for header in headers {
        head += &format!("{header}\r\n");
    }
    if !headers.iter().any(|h| h.starts_with("Connection:")) {
        head += "Connection: close\r\n";
    }
    if !body.is_empty() {
        head += &format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        );
    }
    stream.write_all(format!("{head}\r\n{body}").as_bytes()).unwrap();
    let mut answer = Vec::new();
    let _ = stream.read_to_end(&mut answer);
    let answer = String::from_utf8_lossy(&answer).into_owned();
    let (head, body) = answer.split_once("\r\n\r\n").unwrap_or((&answer, ""));
    (head.to_string(), body.to_string())
}

fn status(port: u16, request: &str, headers: &[&str]) -> u16 {
    let (head, _) = ask(port, request, headers, "");
    head.split(' ').nth(1).and_then(|s| s.parse().ok()).unwrap_or(0)
}

/// The JSON of an answer, chunked or not.
fn json(body: &str) -> serde_json::Value {
    let is_size = |l: &str| !l.is_empty() && l.len() < 8 && l.chars().all(|c| c.is_ascii_hexdigit());
    let text: String = body.split("\r\n").filter(|l| !is_size(l)).collect();
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}: {text}"))
}

/// Deploy `nodes` beside the ones that are there, as the editor does with what was imported: a node that is
/// there already is not added again.
fn deploy(port: u16, token: &str, nodes: &str) {
    let (head, body) = ask(port, "GET /flows", &[token, "Node-RED-API-Version: v1"], "");
    assert!(head.contains("200"), "{head}");
    let serde_json::Value::Array(mut flows) = json(&body) else {
        panic!("{body}")
    };
    for node in serde_json::from_str::<Vec<serde_json::Value>>(nodes).unwrap() {
        match flows.iter().find(|f| f["id"] == node["id"]) {
            // The starter's page of the dashboard has its name in the user's language.
            Some(there) if there["type"] == "ui-page" => assert_eq!(there["path"], node["path"]),
            Some(there) => assert_eq!(*there, node, "another node of this name"),
            None => flows.push(node),
        }
    }
    let all = serde_json::to_string(&flows).unwrap();
    let (head, body) = ask(port, "POST /flows", &[token], &all);
    assert!(head.contains("204"), "{head}\n{body}\n{all}");
}

#[test]
#[ignore = "needs Node-RED: `just gui flows-test`"]
fn node_red_runs_behind_the_flows_page() {
    let dir = tempfile::tempdir().unwrap();
    let service = start(dir.path());
    let hub = service.handle();
    assert_eq!(hub.state().snapshot().flows, FlowsState::Off);
    assert_eq!(hub.flows_address(), Err(Error::FlowsNotRunning));
    assert_eq!(hub.open_flows(FlowsPage::Editor), Err(Error::FlowsNotRunning));

    enable(&hub, true);
    let port = running(&hub, false);
    let address = hub.flows_address().unwrap();
    let token = format!(
        "Authorization: Bearer {}",
        address.split_once("access_token=").unwrap().1
    );
    only_the_app_and_this_computer_may_ask(port, &token);
    the_browser_gets_in_once(&hub, port);
    the_flows_use_the_app_s_broker(&hub, port, &token);
    the_examples_work(&hub, port, &token);
    a_flow_that_ends_it_is_shown_and_not_run(&hub, port, &token);

    // Nothing is left of it, and the user's flows are.
    let port = running(&hub, true);
    assert!(service.shutdown(Duration::from_secs(20)));
    assert!(TcpStream::connect(("127.0.0.1", port)).is_err(), "it still runs");
    let flows = std::fs::read_to_string(dir.path().join("flows/flows.json")).unwrap();
    assert!(
        flows.contains("První kroky") && flows.contains("the bomb"),
        "{flows}"
    );
    let logins = std::fs::read_to_string(dir.path().join("flows/flows_cred.json")).unwrap();
    assert!(
        !logins.contains("difficult"),
        "the password is in a file: {logins}"
    );
}

fn only_the_app_and_this_computer_may_ask(port: u16, token: &str) {
    // The page itself, for the app's window and the browser; in nobody else's frame.
    let (head, _) = ask(
        port,
        "GET /",
        &["Sec-Fetch-Site: cross-site", "Sec-Fetch-Mode: navigate"],
        "",
    );
    assert!(head.starts_with("HTTP/1.1 200"), "{head}");
    assert!(
        head.contains(&format!("frame-ancestors 'self' {FRAME}")),
        "{head}"
    );

    // The flows only with the token, in whatever way they are asked for.
    assert_eq!(status(port, "GET /flows", &[]), 401);
    assert_eq!(status(port, "GET /flows", &["Authorization: Bearer 0000"]), 401);
    assert_eq!(status(port, "GET /settings/user", &[]), 401);
    assert_eq!(status(port, "POST /nodes", &[]), 401);
    assert_eq!(status(port, "GET /flows", &[token]), 200);
    let (_, login) = ask(port, "GET /auth/login", &[], "");
    assert!(
        login.contains("strategy"),
        "no name and password to guess: {login}"
    );

    // No page of another site, token or not.
    let here = format!("Origin: http://127.0.0.1:{port}");
    assert_eq!(status(port, "GET /flows", &[token, &here]), 200);
    for foreign in [
        "Origin: https://example.com",
        "Origin: null",
        "Origin: http://127.0.0.1:8080",
        "Host: example.com",
        "Sec-Fetch-Site: cross-site",
        "Sec-Fetch-Site: same-site",
    ] {
        assert_eq!(status(port, "GET /flows", &[token, foreign]), 403, "{foreign}");
    }
    let socket = [
        "Connection: Upgrade",
        "Upgrade: websocket",
        "Sec-WebSocket-Version: 13",
        "Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==",
        "Origin: https://example.com",
    ];
    for path in [
        "GET /comms",
        "GET /dashboard/socket.io/?EIO=4&transport=websocket",
    ] {
        assert_eq!(status(port, path, &socket), 403, "{path}");
    }
}

fn the_browser_gets_in_once(hub: &ServiceHandle, port: u16) {
    let address = hub.open_flows(FlowsPage::Editor).unwrap();
    let path = address.strip_prefix(&format!("http://127.0.0.1:{port}")).unwrap();
    let request = format!("GET {path}");
    let (head, _) = ask(port, &request, &[], "");
    assert!(head.contains("303") && head.contains("access_token="), "{head}");
    assert_eq!(status(port, &request, &[]), 403, "a second time");
    let dashboard = hub.open_flows(FlowsPage::Dashboard).unwrap();
    assert_eq!(dashboard, format!("http://127.0.0.1:{port}/dashboard"));
}

fn the_flows_use_the_app_s_broker(hub: &ServiceHandle, port: u16, token: &str) {
    wait_for("gateway", || hub.state().snapshot().status.is_some());
    deploy(
        port,
        token,
        r#"[{"id":"hello-in","type":"inject","z":"tower-first-steps","once":true,"onceDelay":0.1,"repeat":"1",
             "props":[{"p":"payload"}],"payload":"hello","payloadType":"str","x":100,"y":500,"wires":[["hello-out"]]},
            {"id":"hello-out","type":"mqtt out","z":"tower-first-steps","topic":"from/the/flows","qos":"1",
             "broker":"tower-broker","x":300,"y":500,"wires":[]}]"#,
    );
    wait_for("message from the flow", || {
        let messages = hub.state().mqtt_log(None);
        (messages.iter()).any(|m| m.topic == "from/the/flows" && m.payload.as_deref() == Some("hello"))
    });
}

fn the_examples_work(hub: &ServiceHandle, port: u16, token: &str) {
    wait_for("dashboard of the starter flow", || {
        status(port, "GET /dashboard/", &[]) == 200
    });
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../gui/node-red/tower/examples");
    let (_, offered) = ask(
        port,
        "GET /library/examples/flows/tower-playground/",
        &[token],
        "",
    );
    let mut names = Vec::new();
    for file in std::fs::read_dir(examples).unwrap() {
        let path = file.unwrap().path();
        names.push(path.file_stem().unwrap().to_str().unwrap().to_string());
        assert!(
            offered.contains(names.last().unwrap()),
            "{names:?} is not in {offered}"
        );
        deploy(port, token, &std::fs::read_to_string(path).unwrap());
    }
    assert!(names.len() >= 3, "{names:?}");
    // A deploy is answered before its flows have started.
    wait_for("dashboard after the deploy", || {
        status(port, "GET /dashboard/_setup", &[]) == 200
    });
    let (head, body) = ask(port, "GET /dashboard/_setup", &[], "");
    assert!(
        head.contains("200") && body.contains("socketio"),
        "{head}\n{body}"
    );
    let motion = || ask(port, "POST /motion", &[], r#"{"node":"0x0000ab10","motions":1}"#);
    wait_for("address of the motion flow", || !motion().0.contains("404"));
    let (head, body) = motion();
    assert!(
        head.contains("200") && body.contains("0x0000ab10 noted"),
        "{head}\n{body}"
    );
    let log = hub.state().flows_log(None);
    let bad: Vec<_> = (log.iter())
        .filter(|l| l.what.level == FlowsLevel::Error || l.what.text.contains("missing types"))
        .collect();
    assert!(bad.is_empty(), "{bad:?}");

    // An address that is none is the caller's mistake, and the log tells it.
    assert_eq!(status(port, "GET /dashboard/%ff", &[]), 400);
    wait_for("line of it in the log", || {
        let log = hub.state().flows_log(None);
        log.iter().any(|l| l.what.text.contains("GET /dashboard/%ff"))
    });
}

fn a_flow_that_ends_it_is_shown_and_not_run(hub: &ServiceHandle, port: u16, token: &str) {
    // An error nobody catches, half a second after the flow began.
    deploy(
        port,
        token,
        r#"[{"id":"bomb-in","type":"inject","z":"tower-first-steps","once":true,"onceDelay":0.1,
             "props":[{"p":"payload"}],"payload":"","payloadType":"date","x":100,"y":600,"wires":[["bomb"]]},
            {"id":"bomb","type":"function","z":"tower-first-steps","name":"the bomb","outputs":1,
             "func":"setTimeout(() => { Promise.reject(new Error('bang')) }, 500)","x":300,"y":600,"wires":[[]]}]"#,
    );
    let port = running(hub, true);
    let log = hub.state().flows_log(None);
    let said = |what: &str| log.iter().any(|l| l.what.text.contains(what));
    assert!(said("Node-RED ended: Error: bang"), "{log:?}");
    // The editor is there to repair it with; deploying runs the flows again.
    assert_eq!(status(port, "GET /flows", &[token]), 200);
    // No flow runs, so none makes the dashboard: the page says how to get one.
    let (head, body) = ask(port, "GET /dashboard", &[], "");
    assert!(
        head.contains("404") && body.contains("Zatím tu není"),
        "{head}\n{body}"
    );
}
