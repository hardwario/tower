//! The MCP endpoint end to end, over HTTP, against the simulated network (the simulated dongle
//! under the real bridge and the embedded broker): the access policy, the handshake of both
//! protocol eras, the read tools, a person's work with the control tools (pair a node, read its
//! temperature, switch a relay, run a shell line, rename the node, remove it), the control switch,
//! the settings a client may change, the simulation driven and its faults, and the server following
//! the settings and the service's stop. Each test has a data folder and ports of its own.

use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tower_hub::scenario::Scenario;
use tower_hub::simulate::Pace;
use tower_hub::state::{ApiState, GatewayState};
use tower_hub::{Paths, Service, ServiceConfig, Settings, Silent};
use tower_protocol::props;

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .map(|a| a.port())
        .expect("a free port")
}

/// The API token of every service here (long enough to be kept as it is).
const TOKEN: &str = "a-token-of-the-mcp-tests";

/// A simulated service with the API on, at a port of its own, its firmware set an empty folder.
struct Running {
    service: Service,
    port: u16,
    _dir: tempfile::TempDir,
}

fn start(edit: impl FnOnce(&mut Settings)) -> Running {
    start_paced(Pace::FAST, edit)
}

/// The simulation at `pace`, for the service's config.
fn paced(pace: Pace) -> Option<Scenario> {
    let mut scenario = Scenario::default();
    scenario.pace = pace;
    Some(scenario)
}

fn start_paced(pace: Pace, edit: impl FnOnce(&mut Settings)) -> Running {
    start_on(paced(pace), edit)
}

/// A service on this scenario, or one that does not simulate.
fn start_on(simulated: Option<Scenario>, edit: impl FnOnce(&mut Settings)) -> Running {
    let dir = tempfile::tempdir().unwrap();
    let paths = Paths::at(dir.path().join("data"));
    let firmware = dir.path().join("firmware");
    std::fs::create_dir_all(&firmware).unwrap();
    let port = free_port();
    let mut settings = Settings::default();
    settings.broker.bind = format!("127.0.0.1:{}", free_port());
    settings.api.enabled = true;
    settings.api.port = port;
    settings.api.token = TOKEN.into();
    edit(&mut settings);
    std::fs::create_dir_all(paths.root()).unwrap();
    settings.save(&paths.settings()).unwrap();
    let service = Service::start(ServiceConfig {
        paths,
        simulated,
        program: "tower-hub-test".into(),
        version: "0".into(),
        firmware_dir: Some(firmware),
        observer: Arc::new(Silent),
    })
    .unwrap();
    wait_for(10, "the API server", || {
        matches!(
            service.handle().state().snapshot().api,
            ApiState::Listening { .. }
        )
    });
    Running {
        service,
        port,
        _dir: dir,
    }
}

fn wait_for(secs: u64, what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One HTTP request with the API token, unless `headers` name an `Authorization` of their own;
/// the status and the JSON body (`Null` when there is none).
fn http(port: u16, method: &str, body: &str, headers: &[(&str, &str)]) -> (u16, Value) {
    let (status, _, body) = match headers
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
    {
        true => exchange(port, method, body, headers),
        false => {
            let bearer = format!("Bearer {TOKEN}");
            let mut with_token = headers.to_vec();
            with_token.push(("Authorization", &bearer));
            exchange(port, method, body, &with_token)
        }
    };
    (status, body)
}

/// One HTTP request with these headers and no other (but a `Host`); the status, the response's
/// head and the JSON body.
fn exchange(port: u16, method: &str, body: &str, headers: &[(&str, &str)]) -> (u16, String, Value) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
    let mut request = format!(
        "{method} /mcp HTTP/1.1\r\nContent-Type: application/json\r\nAccept: application/json, \
         text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        request.push_str(&format!("Host: 127.0.0.1:{port}\r\n"));
    }
    for (k, v) in headers {
        request.push_str(&format!("{k}: {v}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(body);
    stream.write_all(request.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status: u16 = response
        .split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("a status line");
    let (head, body) = response.split_once("\r\n\r\n").unwrap_or((&response, ""));
    (
        status,
        head.to_ascii_lowercase(),
        serde_json::from_str(body).unwrap_or(Value::Null),
    )
}

fn rpc(port: u16, method: &str, params: Value) -> Value {
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
    let (status, reply) = http(port, "POST", &body.to_string(), &[]);
    assert_eq!(status, 200, "{reply}");
    reply
}

/// A tool's result, its error too.
fn try_call(port: u16, tool: &str, args: Value) -> Value {
    rpc(port, "tools/call", json!({ "name": tool, "arguments": args }))["result"].clone()
}

/// A tool's data; panics on a tool error.
fn call(port: u16, tool: &str, args: Value) -> Value {
    let result = try_call(port, tool, args);
    assert_eq!(result["isError"], false, "{tool}: {result}");
    result["structuredContent"].clone()
}

/// A tool's error text; panics when it succeeds.
fn call_fails(port: u16, tool: &str, args: Value) -> String {
    let result = try_call(port, tool, args);
    assert_eq!(result["isError"], true, "{tool}: {result}");
    result["content"][0]["text"].as_str().unwrap().to_string()
}

/// The names of the tools `tools/list` gives.
fn tool_names(port: u16) -> Vec<String> {
    rpc(port, "tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

/// The address of the first node of `kind`.
fn node_of_kind(port: u16, kind: &str) -> String {
    let nodes = call(port, "list_nodes", json!({}));
    nodes["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|n| n["kind"] == kind)
        .and_then(|n| n["addr"].as_str())
        .unwrap_or_else(|| panic!("no {kind} node: {nodes}"))
        .to_string()
}

/// Every simulated node listed, with its values.
fn wait_for_the_network(port: u16) {
    let kinds = props::KINDS.len();
    wait_for(20, "a node of every kind with its values", || {
        let nodes = call(port, "list_nodes", json!({}));
        nodes["count"] == json!(kinds)
            && nodes["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|n| n["values"].as_object().is_some_and(|v| !v.is_empty()))
    });
}

#[test]
fn the_handshake_of_both_eras() {
    let Running { service, port, .. } = start(|_| {});

    // The older versions: `initialize`, the instructions with the kinds.
    let init = rpc(
        port,
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["title"], "tower-hub-test");
    assert!(
        init["result"]["instructions"]
            .as_str()
            .unwrap()
            .contains("power-relay")
    );

    // The stateless one: the version, the method and a tool's name repeated in headers.
    let meta = json!({
        "io.modelcontextprotocol/protocolVersion": "2026-07-28",
        "io.modelcontextprotocol/clientCapabilities": {},
    });
    let discover =
        json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": { "_meta": meta } });
    let headers = [
        ("MCP-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", "server/discover"),
    ];
    let (status, reply) = http(port, "POST", &discover.to_string(), &headers);
    assert_eq!(status, 200, "{reply}");
    assert!(
        reply["result"]["supportedVersions"]
            .as_array()
            .unwrap()
            .contains(&json!("2026-07-28"))
    );
    let list = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": "list_nodes", "arguments": {}, "_meta": meta } });
    let mut headers = vec![
        ("MCP-Protocol-Version", "2026-07-28"),
        ("Mcp-Method", "tools/call"),
    ];
    let (status, reply) = http(port, "POST", &list.to_string(), &headers);
    assert_eq!(
        (status, &reply["error"]["code"]),
        (400, &json!(-32020)),
        "no Mcp-Name: {reply}"
    );
    headers.push(("Mcp-Name", "list_nodes"));
    let (status, reply) = http(port, "POST", &list.to_string(), &headers);
    assert_eq!(status, 200, "{reply}");
    assert_eq!(reply["result"]["resultType"], "complete");
    assert_eq!(reply["result"]["isError"], false);

    // A batch (the older versions) answers each of its requests.
    let batch = json!([
        { "jsonrpc": "2.0", "id": 1, "method": "ping" },
        { "jsonrpc": "2.0", "method": "notifications/initialized" },
        { "jsonrpc": "2.0", "id": 2, "method": "tools/list" },
    ]);
    let (status, reply) = http(port, "POST", &batch.to_string(), &[]);
    assert_eq!(status, 200, "{reply}");
    assert_eq!(reply.as_array().map(Vec::len), Some(2), "{reply}");
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn the_read_tools() {
    let Running { service, port, .. } = start(|_| {});
    let tools = rpc(port, "tools/list", json!({}))["result"]["tools"].clone();
    let names: Vec<&str> = tools
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "get_app_status",
            "get_gateway",
            "list_nodes",
            "get_node",
            "get_mqtt_log",
            "get_gateway_log",
            "list_devices",
            "describe_device",
            "list_firmware",
            "get_settings",
        ]
    );
    assert!(
        tools
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["annotations"]["readOnlyHint"] == true)
    );

    let status = call(port, "get_app_status", json!({}));
    assert_eq!(status["simulated"], true);
    assert_eq!(status["api"]["server"]["state"], "listening");
    assert_eq!(status["api"]["allow_control"], false);
    wait_for_the_network(port);

    // The gateway, its status from gateway/status.
    let gateway = call(port, "get_gateway", json!({}));
    assert_eq!(gateway["gateway"]["state"], "running", "{gateway}");
    assert_eq!(gateway["dongle"]["serial_up"], true, "{gateway}");
    assert_eq!(gateway["dongle"]["matches_this_app"], true, "{gateway}");
    assert!(gateway["bridge"]["uptime_s"].is_number(), "{gateway}");

    // A node by its address and by its name, its values with their units.
    let nodes = call(port, "list_nodes", json!({}));
    let first = &nodes["nodes"][0];
    let by_addr = call(port, "get_node", json!({ "node": first["addr"] }));
    let by_name = call(port, "get_node", json!({ "node": first["name"] }));
    assert_eq!(by_addr["addr"], by_name["addr"]);
    assert_eq!(by_addr["values"]["temperature/system"]["unit"], "°C");
    assert!(by_addr["properties"].as_array().unwrap().len() > 5);
    assert!(
        call_fails(port, "get_node", json!({ "node": "attic" })).starts_with("no node 'attic'; the nodes:")
    );
    assert!(call_fails(port, "get_node", json!({})).contains("missing field `node`"));

    // The MQTT feed, filtered and paged.
    let log = call(port, "get_mqtt_log", json!({ "topic": "/state/", "limit": 3 }));
    let messages = log["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 3, "{log}");
    assert!(
        messages
            .iter()
            .all(|m| m["topic"].as_str().unwrap().contains("/state/"))
    );
    let later = call(port, "get_mqtt_log", json!({ "after": log["last_seq"] }));
    assert!(
        later["messages"]
            .as_array()
            .unwrap()
            .iter()
            .all(|m| m["seq"].as_u64() > log["last_seq"].as_u64())
    );

    // The dongle's log, the boards on USB (left alone by a simulated app), the firmware set.
    assert!(call(port, "get_gateway_log", json!({ "limit": 5 }))["lines"].is_array());
    let devices = call(port, "list_devices", json!({}));
    assert_eq!(devices["devices"], json!([]), "{devices}");
    assert!(
        devices["note"].as_str().unwrap().contains("simulated"),
        "{devices}"
    );
    let described = call_fails(port, "describe_device", json!({ "port": "/dev/tower-none" }));
    assert!(described.contains("simulated mode"), "{described}");
    let firmware = call(port, "list_firmware", json!({}));
    assert_eq!(firmware["images"], json!([]));

    // The settings, their secrets hidden.
    let token = service.handle().state().settings().api.token.clone();
    let shown = call(port, "get_settings", json!({}));
    assert_eq!(shown["settings"]["api"]["token"], "(hidden)");
    assert!(!shown.to_string().contains(&token));

    // An unknown tool is a protocol error; unknown arguments are the tool's.
    let unknown = rpc(
        port,
        "tools/call",
        json!({ "name": "set_property", "arguments": {} }),
    );
    assert_eq!(unknown["error"]["code"], -32602, "{unknown}");
    assert!(call_fails(port, "list_nodes", json!({ "verbose": true })).contains("unknown field"));
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn the_server_follows_the_settings() {
    let Running { service, port, .. } = start(|_| {});
    let hub = service.handle();
    let refused = |port: u16| TcpStream::connect(("127.0.0.1", port)).is_err();

    // Off: the server stops and its port is free.
    let mut settings = (*hub.state().settings()).clone();
    settings.api.enabled = false;
    hub.save_settings(settings.clone()).unwrap();
    assert_eq!(hub.state().snapshot().api, ApiState::Off);
    assert!(refused(port));

    // On again, on another port.
    let other = free_port();
    settings.api.enabled = true;
    settings.api.port = other;
    hub.save_settings(settings.clone()).unwrap();
    assert_eq!(
        hub.state().snapshot().api,
        ApiState::Listening {
            addr: format!("127.0.0.1:{other}")
        }
    );
    assert_eq!(
        call(other, "get_app_status", json!({}))["program"],
        "tower-hub-test"
    );
    assert!(refused(port));

    // A new token opens it from the next request on, and the old one no longer does.
    settings.api.token = "another-token-of-the-mcp-tests".into();
    hub.save_settings(settings.clone()).unwrap();
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string();
    assert_eq!(http(other, "POST", &ping, &[]).0, 401, "the old token");
    let new = [("Authorization", "Bearer another-token-of-the-mcp-tests")];
    assert_eq!(http(other, "POST", &ping, &new).0, 200);

    // A port that is taken: the error, and nothing listens.
    let taken = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    settings.api.port = taken.local_addr().unwrap().port();
    hub.save_settings(settings).unwrap();
    assert!(matches!(hub.state().snapshot().api, ApiState::Error { .. }));
    assert!(refused(other));

    // The service's stop ends the server.
    assert!(service.shutdown(Duration::from_secs(5)));
    drop(taken);
}

#[test]
fn the_access_policy() {
    let Running { service, port, .. } = start(|_| {});
    let ping = json!({ "jsonrpc": "2.0", "id": 1, "method": "ping" }).to_string();
    let bearer = format!("Bearer {TOKEN}");
    let token = ("Authorization", bearer.as_str());

    // The token opens it; none or a wrong one does not, from this computer either, and the
    // refusal names the scheme.
    assert_eq!(exchange(port, "POST", &ping, &[token]).0, 200);
    let (status, head, body) = exchange(port, "POST", &ping, &[]);
    assert_eq!(status, 401, "{body}");
    assert!(head.contains("www-authenticate: bearer"), "{head}");
    assert_eq!(body["error"], "access token required");
    assert_eq!(
        http(port, "POST", &ping, &[("Authorization", "Bearer wrong")]).0,
        401
    );
    assert_eq!(http(port, "GET", "", &[("Authorization", "Bearer wrong")]).0, 401);
    // A web page of another site, or a name that only resolves here (DNS rebinding): refused
    // with the token too, so a leaked one is not enough for a page.
    assert_eq!(
        exchange(port, "POST", &ping, &[("Origin", "https://evil.example"), token]).0,
        403
    );
    assert_eq!(
        exchange(port, "POST", &ping, &[("Host", "evil.example"), token]).0,
        403
    );
    // A page served by this computer may.
    assert_eq!(
        exchange(port, "POST", &ping, &[("Origin", "http://localhost:5173"), token]).0,
        200
    );
    // No event stream; malformed JSON is a JSON-RPC parse error.
    assert_eq!(http(port, "GET", "", &[]).0, 405);
    let (status, body) = http(port, "POST", "{", &[]);
    assert_eq!((status, body["error"]["code"].clone()), (400, json!(-32700)));
    // A notification gets no body.
    let note = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string();
    assert_eq!(http(port, "POST", &note, &[]).0, 202);
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn pair_read_switch_rename_remove() {
    let Running { service, port, .. } = start(|s| s.api.allow_control = true);
    let tools = tool_names(port);
    for tool in [
        "list_nodes",
        "start_pairing",
        "set_property",
        "remove_node",
        "node_shell",
    ] {
        assert!(tools.contains(&tool.to_string()), "{tool} in {tools:?}");
    }
    assert_eq!(
        call(port, "get_app_status", json!({}))["api"]["allow_control"],
        true
    );
    wait_for_the_network(port);
    let before = props::KINDS.len();
    // Nothing to cancel yet.
    let cancel = call(port, "cancel_pairing", json!({}));
    assert_eq!(cancel["cancelled"], false, "{cancel}");

    // 1. Pair a node over the radio (the simulated dongle joins a button); a second window is
    // refused while the first is open.
    let paired = call(port, "start_pairing", json!({ "window_s": 30 }));
    let joined = if paired["state"] == "joined" {
        paired["joined"].as_str().unwrap().to_string()
    } else {
        assert_eq!(paired["state"], "open", "{paired}");
        assert!(
            paired["next"].as_str().unwrap().contains("joins by itself"),
            "nothing to ask the user of a simulated network: {paired}"
        );
        let mut joined = None;
        wait_for(15, "the join", || {
            let gateway = call(port, "get_gateway", json!({}));
            joined = gateway["pairing"]["joined"].as_str().map(String::from);
            joined.is_some()
        });
        joined.unwrap()
    };
    let gateway = call(port, "get_gateway", json!({}));
    assert_eq!(
        gateway["pairing"]["sas"].as_str().map(str::len),
        Some(6),
        "{gateway}"
    );

    // 2. Read its temperature, once it has introduced itself.
    wait_for(15, "the joined node's temperature", || {
        let node = call(port, "get_node", json!({ "node": joined }));
        node["values"]["temperature/system"]["value"].is_number()
    });
    let node = call(port, "get_node", json!({ "node": joined }));
    assert_eq!(node["values"]["temperature/system"]["unit"], "°C");
    assert_eq!(node["kind"], "button");
    assert_eq!(call(port, "list_nodes", json!({}))["count"], json!(before + 1));

    // 3. Switch the relay of the listening `control` node, confirmed by its report.
    let control = node_of_kind(port, "control");
    for on in [true, false] {
        let set = call(
            port,
            "set_property",
            json!({ "node": control, "property": "power-relay", "value": on, "wait_s": 10 }),
        );
        assert_eq!(set["confirmed"], true, "{set}");
        let node = call(port, "get_node", json!({ "node": control }));
        assert_eq!(node["values"]["power-relay"]["value"], on);
    }
    // The value it already has: confirmed by the report the set brings, not by the last one.
    let again = call(
        port,
        "set_property",
        json!({ "node": control, "property": "power-relay", "value": false, "wait_s": 10 }),
    );
    assert_eq!(again["confirmed"], true, "{again}");
    // A value the property table refuses never leaves; neither does a measured property.
    let refused = call_fails(
        port,
        "set_property",
        json!({ "node": control, "property": "power-relay", "value": "maybe" }),
    );
    assert!(!refused.is_empty());
    let measured = call_fails(
        port,
        "set_property",
        json!({ "node": control, "property": "temperature/system", "value": 20 }),
    );
    assert!(measured.contains("measured"), "{measured}");

    // A shell line on the listening node; an empty one is refused before it leaves.
    let shell = call(
        port,
        "node_shell",
        json!({ "node": control, "line": "node status", "wait_s": 10 }),
    );
    assert!(shell["output"].is_string(), "{shell}");
    assert_eq!(shell["ok"], true, "{shell}");
    let recent = call(port, "get_node", json!({ "node": control }))["recent_shell"].clone();
    let last = recent
        .as_array()
        .and_then(|r| r.last())
        .cloned()
        .unwrap_or_default();
    assert_eq!(last["line"], "node status", "{recent}");
    assert_eq!(last["answer"]["text"], shell["output"], "{recent}");
    assert!(call_fails(port, "node_shell", json!({ "node": control, "line": "  " })).contains("empty"));

    // 4. Rename the joined node; it is found by its new name as soon as the rename answered.
    call(port, "rename_node", json!({ "node": joined, "name": "mcp-test" }));
    assert_eq!(
        call(port, "get_node", json!({ "node": "mcp-test" }))["addr"],
        json!(joined)
    );

    // 5. Remove it, by its name.
    call(port, "remove_node", json!({ "node": "mcp-test" }));
    wait_for(10, "the node gone", || {
        call(port, "list_nodes", json!({}))["count"] == json!(before)
    });

    // The MQTT log shows what was done; a QoS the broker's requests cannot take is refused.
    let log = call(port, "get_mqtt_log", json!({ "topic": "/set/power-relay" }));
    assert!(!log["messages"].as_array().unwrap().is_empty(), "{log}");
    call(
        port,
        "mqtt_publish",
        json!({ "topic": "test/mcp", "payload": "hello" }),
    );
    wait_for(5, "the published message", || {
        call(port, "get_mqtt_log", json!({ "topic": "test/mcp" }))["messages"]
            .as_array()
            .is_some_and(|m| !m.is_empty())
    });
    let qos = call_fails(
        port,
        "mqtt_publish",
        json!({ "topic": "test/mcp", "payload": "x", "qos": 2 }),
    );
    assert!(qos.contains("'qos' is 0 to 1"), "{qos}");
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn control_tools_only_while_allowed() {
    let Running { service, port, .. } = start(|_| {});
    let hub = service.handle();
    let tools = tool_names(port);
    assert!(tools.contains(&"list_nodes".to_string()));
    for hidden in [
        "set_property",
        "start_pairing",
        "update_settings",
        "reboot_gateway",
        "simulate",
    ] {
        assert!(!tools.iter().any(|t| t == hidden), "{hidden}");
    }
    // A hidden tool is unknown, like a misspelt one.
    let hidden = rpc(
        port,
        "tools/call",
        json!({ "name": "reboot_gateway", "arguments": {} }),
    );
    assert_eq!(hidden["error"]["code"], -32602, "{hidden}");

    // Turned on in the settings: at once, without a restart of the server; the control tools
    // say what they do to the world.
    let mut settings = (*hub.state().settings()).clone();
    settings.api.allow_control = true;
    hub.save_settings(settings).unwrap();
    assert!(tool_names(port).contains(&"simulate".to_string()));
    let listed = rpc(port, "tools/list", json!({}))["result"]["tools"].clone();
    let remove = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "remove_node")
        .expect("remove_node listed");
    assert_eq!(
        remove["annotations"],
        json!({ "readOnlyHint": false, "destructiveHint": true, "idempotentHint": false, "openWorldHint": true })
    );
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn settings_change_but_not_access() {
    let Running { service, port, .. } = start(|s| s.api.allow_control = true);
    let hub = service.handle();
    let shown = call(port, "get_settings", json!({}));
    assert!(
        shown["changeable"].as_array().unwrap().contains(&json!("theme")),
        "{shown}"
    );
    let changed = call(
        port,
        "update_settings",
        json!({ "changes": { "theme": "dark", "retention_days": 99999, "notifications": { "pairing": false } } }),
    );
    assert_eq!(changed["applied"], "now", "{changed}");
    assert_eq!(changed["adjusted"]["retention_days"], 3650, "clamped: {changed}");
    let settings = hub.state().settings();
    assert_eq!(settings.theme, tower_hub::settings::Theme::Dark);
    assert_eq!(settings.retention_days, 3650);
    assert!(!settings.notifications.pairing);
    // Saved, as the app's Settings page saves.
    let saved = Settings::load(&hub.state().paths.settings()).settings;
    assert_eq!(saved.theme, tower_hub::settings::Theme::Dark);
    // Nothing that differs: nothing saved.
    let same = call(port, "update_settings", json!({ "changes": { "theme": "dark" } }));
    assert_eq!(same["changed"], json!([]), "{same}");

    // A client cannot widen, or narrow, its own access.
    let refused = call_fails(
        port,
        "update_settings",
        json!({ "changes": { "theme": "light", "api": { "enabled": false } } }),
    );
    assert!(refused.contains("cannot be changed"), "{refused}");
    // Nor point the app at a broker of its choosing, which would get the stored login.
    let elsewhere = call_fails(
        port,
        "update_settings",
        json!({ "changes": { "remote": { "host": "evil.example" } } }),
    );
    assert!(elsewhere.contains("cannot be changed"), "{elsewhere}");
    let settings = hub.state().settings();
    assert!(settings.api.enabled);
    assert_eq!(settings.remote.host, Settings::default().remote.host);
    assert_eq!(
        settings.theme,
        tower_hub::settings::Theme::Dark,
        "nothing of it applied"
    );

    // Once the gateway runs, its settings wait for the next start.
    wait_for(10, "the gateway", || {
        matches!(hub.state().snapshot().gateway, GatewayState::Running { .. })
    });
    let later = call(
        port,
        "update_settings",
        json!({ "changes": { "gateway": { "reset_on_attach": true } } }),
    );
    assert_eq!(later["applied"], "at_next_start", "{later}");
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn a_waiting_call_answers_the_stop() {
    // Nodes that report once and then sleep for an hour: a shell line waits for its node.
    let pace = Pace {
        sleeping_period: Duration::from_secs(3600),
        listening_period: Duration::from_secs(3600),
        ..Pace::FAST
    };
    let Running { service, port, .. } = start_paced(pace, |s| s.api.allow_control = true);
    wait_for_the_network(port);
    let button = node_of_kind(port, "button");
    let waiting = std::thread::spawn(move || {
        try_call(
            port,
            "node_shell",
            json!({ "node": button, "line": "node status", "wait_s": 300 }),
        )
    });
    let hub = service.handle();
    wait_for(10, "the shell line sent", || {
        hub.state()
            .mqtt_log(None)
            .iter()
            .any(|m| m.topic.ends_with("/shell/req"))
    });

    // The service's stop answers the call, within the server's stop.
    let stopping = Instant::now();
    assert!(service.shutdown(Duration::from_secs(5)));
    assert!(stopping.elapsed() < Duration::from_secs(5));
    let answer = waiting.join().unwrap();
    assert_eq!(answer["isError"], true, "{answer}");
    assert_eq!(answer["content"][0]["text"], "the service stopped", "{answer}");
}

#[test]
fn an_answer_says_when_the_network_is_not_seen() {
    // Remote mode at a closed port: the app never sees the network.
    let closed = free_port();
    let Running { service, port, .. } = start(|s| {
        s.gateway.mode = tower_hub::settings::GatewayMode::Remote;
        s.remote.host = "127.0.0.1".into();
        s.remote.port = closed;
        s.api.allow_control = true;
    });
    let nodes = call(port, "list_nodes", json!({}));
    assert_eq!(nodes["count"], 0);
    let note = nodes["network"].as_str().expect("a note on the empty list");
    assert!(
        note.contains("an empty answer does not mean an empty network"),
        "{note}"
    );
    let failed = call_fails(
        port,
        "set_property",
        json!({ "node": "kitchen", "property": "led", "value": true }),
    );
    assert!(
        failed.contains("The app does not see the network now"),
        "{failed}"
    );
    // A tool that does not read the network says nothing of it.
    assert!(call(port, "get_settings", json!({})).get("network").is_none());
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn the_simulation_is_driven_and_its_faults_show() {
    let scenario = serde_json::from_value(json!({ "pace": "fast", "nodes": [
        { "kind": "climate", "name": "Kitchen", "addr": "0x51570201" },
        { "kind": "control", "name": "Hall", "addr": "0x51570301" },
    ] }))
    .unwrap();
    let Running { service, port, .. } = start_on(Some(scenario), |s| s.api.allow_control = true);
    let simulate = |command: Value| call(port, "simulate", json!({ "command": command }));
    let refused = |command: Value| call_fails(port, "simulate", json!({ "command": command }));
    let set_relay = |on: bool, wait_s: u64| {
        let args = json!({ "node": "Hall", "property": "power-relay", "value": on, "wait_s": wait_s });
        call(port, "set_property", args)["confirmed"].clone()
    };
    let addrs = || -> Vec<String> {
        call(port, "list_nodes", json!({}))["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["addr"].as_str().unwrap().to_string())
            .collect()
    };
    let wait_for_serial = |up: bool| {
        wait_for(10, "the dongle's serial link", || {
            call(port, "get_gateway", json!({}))["dongle"]["serial_up"] == up
        });
    };
    wait_for(20, "the relay's first report", || {
        try_call(port, "get_node", json!({ "node": "Hall" }))["structuredContent"]["values"]["power-relay"]
            .is_object()
    });

    // A node offline takes no set; online again, it does.
    assert_eq!(set_relay(false, 10), true);
    let done = simulate(json!({ "do": "offline", "node": "0x51570301" }));
    assert_eq!(done, json!({ "done": true }));
    assert_eq!(set_relay(true, 2), false, "a node offline confirms nothing");
    simulate(json!({ "do": "online", "node": "0x51570301" }));
    assert_eq!(set_relay(true, 10), true);

    // The dongle unplugged and back.
    simulate(json!({ "do": "disconnect" }));
    wait_for_serial(false);
    simulate(json!({ "do": "reconnect" }));
    wait_for_serial(true);

    // A weak signal and an event show in the MQTT log.
    let logged = |topic: &str, what: &str| {
        wait_for(10, what, || {
            call(port, "get_mqtt_log", json!({ "topic": topic }))["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m.to_string().contains(what))
        });
    };
    simulate(json!({ "do": "rssi", "node": "0x51570301", "rssi": -115 }));
    logged("0x51570301/uplink", r#"\"rssi\":-11"#);

    // A node added, at the first free address, which the answer names; its event; and removed.
    let added = simulate(json!({ "do": "add_node", "kind": "button" }));
    assert_eq!(added, json!({ "nodes": ["0x51570101"] }));
    wait_for(10, "the added node", || {
        addrs().contains(&"0x51570101".to_string())
    });
    simulate(json!({ "do": "set", "node": "0x51570101", "prop": "button", "value": "hold" }));
    logged("0x51570101/event/button", "hold");
    simulate(json!({ "do": "remove_node", "node": "0x51570101" }));
    wait_for(10, "the added node gone", || {
        addrs() == ["0x51570201", "0x51570301"]
    });

    // Another scenario, over an address already used.
    simulate(json!({ "do": "load", "scenario": { "pace": "fast", "nodes": [
        { "kind": "motion", "addr": "0x51570301" },
    ] } }));
    wait_for(10, "the loaded scenario's node", || {
        let nodes = call(port, "list_nodes", json!({}));
        nodes["count"] == 1 && nodes["nodes"][0]["kind"] == "motion"
    });

    // Refused: no such command, a node by its name, a node that is not there.
    let unknown = refused(json!({ "do": "explode" }));
    assert!(unknown.contains("explode"), "{unknown}");
    let named = refused(json!({ "do": "offline", "node": "Hall" }));
    assert!(named.contains("is not an address"), "{named}");
    let missing = refused(json!({ "do": "offline", "node": "0x51570999" }));
    assert!(missing.contains("0x51570999"), "{missing}");
    assert!(service.shutdown(Duration::from_secs(5)));
}

#[test]
fn an_app_that_does_not_simulate_has_no_simulate_tool() {
    // Remote mode at a closed port, so the service never looks for a dongle on this computer.
    let closed = free_port();
    let Running { service, port, .. } = start_on(None, |s| {
        s.gateway.mode = tower_hub::settings::GatewayMode::Remote;
        s.remote.host = "127.0.0.1".into();
        s.remote.port = closed;
        s.api.allow_control = true;
    });
    let tools = tool_names(port);
    assert!(tools.contains(&"set_property".to_string()), "{tools:?}");
    assert!(!tools.contains(&"simulate".to_string()), "{tools:?}");
    let hidden = rpc(
        port,
        "tools/call",
        json!({ "name": "simulate", "arguments": { "command": { "do": "reconnect" } } }),
    );
    assert_eq!(hidden["error"]["code"], -32602, "{hidden}");
    assert!(service.shutdown(Duration::from_secs(5)));
}
