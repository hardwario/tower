//! The MQTT contract: `docs/cli/mqtt-api.md` held against the bridge.
//!
//! That page is what integrators write against, so it is read here as data. Its topic table, its
//! field tables, its JSON examples, its RPC and error tables and its property tables are parsed
//! out of the Markdown and compared with what the engine subscribes to, publishes, accepts and
//! answers in a scripted session (no broker, no dongle: the engine is a pure state machine). A
//! topic, a key, a type, a retain flag, an op, a parameter, a default, an error code or a property
//! changed on one side only fails a test here, so the page and the code cannot drift apart
//! silently. A change a subscriber would notice also needs `payload::SCHEMA` bumped: the page
//! says which.
//!
//! What is not held here: the prose that describes behavior over time (when a topic is
//! republished, what the node does with a command), and the numbers that live in the firmware
//! (the registry and queue capacities).

use std::collections::BTreeSet;

use serde_json::{Value, json};

use super::*;
use crate::api::request::{OPS, PAIRING_WINDOW_S, RSSI_PERIOD_MAX_MS};
use crate::api::{Error, ErrorCode};
use crate::engine::queue::WAITING_SETS;
use crate::payload::RpcRequest;
use tower_protocol::mgmt;
use tower_protocol::table::{Description, PropDescription, TypeDescription};

/// The page under test.
const DOC: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/cli/mqtt-api.md"));

/// The scripted session's prefix (the default one) and its two nodes.
const P: &str = "tower/";
const A: u32 = 0x0000_AB12;
const B: u32 = 0x0000_CD34;

// ---- reading the page ---------------------------------------------------------------------------

/// The body under the heading titled `title` (the text after its `#`s), up to the next heading of
/// the same or a higher level. Fenced code is skipped when looking for headings: a `# comment` in
/// a shell example is not one.
fn section(title: &str) -> &'static str {
    let mut fenced = false;
    let mut start: Option<(usize, usize)> = None; // (body offset, heading level)
    let mut offset = 0;
    for line in DOC.split_inclusive('\n') {
        let at = offset;
        offset += line.len();
        if line.starts_with("```") {
            fenced = !fenced;
        }
        let level = line.bytes().take_while(|&b| b == b'#').count();
        if fenced || level == 0 || !line[level..].starts_with(' ') {
            continue;
        }
        match start {
            Some((body, own)) if level <= own => return &DOC[body..at],
            Some(_) => {}
            None if line[level..].trim() == title => start = Some((offset, level)),
            None => {}
        }
    }
    let (body, _) = start.unwrap_or_else(|| panic!("the page has no section titled {title:?}"));
    &DOC[body..]
}

/// One Markdown table: the header cells and the body rows, cells trimmed.
#[derive(Debug)]
struct Table {
    header: Vec<String>,
    rows: Vec<Vec<String>>,
}

/// Every table in `text`, in order.
fn tables(text: &str) -> Vec<Table> {
    let mut out: Vec<Table> = Vec::new();
    let mut open = false;
    for line in text.lines() {
        let line = line.trim();
        let Some(inner) = line.strip_prefix('|').and_then(|l| l.strip_suffix('|')) else {
            open = false;
            continue;
        };
        let cells: Vec<String> = inner.split('|').map(|c| c.trim().to_string()).collect();
        if !open {
            open = true;
            out.push(Table {
                header: cells,
                rows: Vec::new(),
            });
        } else if !cells.iter().all(|c| c.chars().all(|ch| ch == '-' || ch == ':')) {
            let table = out.last_mut().expect("opened above");
            assert_eq!(cells.len(), table.header.len(), "a ragged table row: {line}");
            table.rows.push(cells);
        }
    }
    out
}

/// The table of `text` whose first header cell is `header`.
fn table(text: &str, header: &str) -> Table {
    let mut found: Vec<Table> = tables(text)
        .into_iter()
        .filter(|t| t.header[0] == header)
        .collect();
    assert_eq!(found.len(), 1, "one table headed {header:?}");
    found.remove(0)
}

/// The table of `text` that has a row for `field` in its first column.
fn table_with(text: &str, field: &str) -> Table {
    tables(text)
        .into_iter()
        .find(|t| t.rows.iter().any(|r| code_spans(&r[0]).first() == Some(&field)))
        .unwrap_or_else(|| panic!("no table with a row for `{field}`"))
}

/// The `code spans` of a piece of Markdown, in order.
fn code_spans(text: &str) -> Vec<&str> {
    text.split('`').skip(1).step_by(2).collect()
}

/// Every fenced `json` example in `text`, parsed. An example that is not JSON fails here.
fn json_examples(text: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut block: Option<String> = None;
    for line in text.lines() {
        match &mut block {
            None if line.trim() == "```json" => block = Some(String::new()),
            None => {}
            Some(body) if line.trim() == "```" => {
                let v = serde_json::from_str(body).unwrap_or_else(|e| panic!("not JSON ({e}): {body}"));
                out.push(v);
                block = None;
            }
            Some(body) => {
                body.push_str(line);
                body.push('\n');
            }
        }
    }
    out
}

/// `text` with every run of whitespace collapsed to one space, so a sentence can be looked up
/// across its line breaks.
fn unwrapped(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether the JSON value `v` is of the type a field table's `Type` cell names (`string`,
/// `number or \`null\``, `bool, number or string`, `object`, `any`).
fn type_allows(cell: &str, v: &Value) -> bool {
    if cell.contains("any") {
        return true;
    }
    match v {
        Value::Null => cell.contains("null"),
        Value::Bool(_) => cell.contains("bool"),
        Value::Number(_) => cell.contains("number"),
        Value::String(_) => cell.contains("string"),
        Value::Array(_) | Value::Object(_) => cell.contains("object"),
    }
}

/// The keys of a JSON object.
fn keys(v: &Value) -> BTreeSet<String> {
    v.as_object()
        .unwrap_or_else(|| panic!("not an object: {v}"))
        .keys()
        .cloned()
        .collect()
}

/// One row of the topic table (section 2).
#[derive(Debug)]
struct TopicRow {
    /// The topic as written: `nodes/{addr}/state/{prop}`.
    pattern: String,
    by_gateway: bool,
    retained: bool,
    diagnostic: bool,
}

fn topic_rows() -> Vec<TopicRow> {
    let t = table(section("2. Topics"), "Topic");
    assert_eq!(t.header, ["Topic", "Published by", "Retained", "Payload"]);
    t.rows
        .iter()
        .map(|r| {
            let by_gateway = match r[1].as_str() {
                "gateway" | "gateway (+ last will)" => true,
                "client" => false,
                other => panic!("the topic table names an unknown publisher: {other}"),
            };
            // A client's publish is "never" retained; the gateway's is, or is not.
            let retained = match (by_gateway, r[2].as_str()) {
                (false, "**never**") | (true, "no") => false,
                (true, cell) if cell == "yes" || cell.starts_with("yes (empty = ") => true,
                (_, other) => panic!("the topic table has an unknown retain cell: {other}"),
            };
            TopicRow {
                pattern: code_spans(&r[0])[0].to_string(),
                by_gateway,
                retained,
                diagnostic: r[3].contains("(diagnostic)"),
            }
        })
        .collect()
}

/// Whether `topic` (without the prefix) is an instance of `pattern`: the same levels, a
/// `{placeholder}` standing for any one; the `{prop}` of a state for one or two (a grouped
/// state, `state/temperature/system`).
fn is_instance(pattern: &str, topic: &str) -> bool {
    let (p, t): (Vec<&str>, Vec<&str>) = (pattern.split('/').collect(), topic.split('/').collect());
    let grouped = pattern.ends_with("/state/{prop}") && t.len() == p.len() + 1;
    (p.len() == t.len() || grouped) && p.iter().zip(&t).all(|(p, t)| p.starts_with('{') || p == t)
}

/// `pattern` as a subscription filter: every placeholder a `+`.
fn filter_of(pattern: &str) -> String {
    let levels: Vec<&str> = pattern
        .split('/')
        .map(|l| if l.starts_with('{') { "+" } else { l })
        .collect();
    levels.join("/")
}

/// A concrete topic for `pattern`, under the prefix.
fn sample_of(pattern: &str) -> String {
    let rel = pattern
        .replace("{addr}", &topics::node_hex(A))
        .replace("{prop}", "setpoint")
        .replace("{fingerprint}", "0x1234abcd")
        .replace("{id}", "u1");
    assert!(!rel.contains('{'), "an unknown placeholder in {pattern}");
    format!("{P}{rel}")
}

/// The field table (name, type) of a gateway topic's payload: the first table of its own section,
/// or, for the two dialogs documented in running text, the table holding their marker field.
fn fields_of(pattern: &str) -> Vec<(String, String)> {
    let t = match pattern {
        "gateway/rsp/{id}" => table_with(section("4.1 Protocol"), "ok"),
        "nodes/{addr}/shell/rsp" => table_with(section("5. Remote shell"), "chunk"),
        _ => table(section(&format!("`{pattern}`")), "Field"),
    };
    assert_eq!(&t.header[..2], ["Field", "Type"], "{pattern}");
    t.rows
        .iter()
        .map(|r| (code_spans(&r[0])[0].to_string(), r[1].clone()))
        .collect()
}

// ---- driving the bridge -------------------------------------------------------------------------

/// The engine with everything it asked of the broker recorded.
struct Bridge {
    e: Engine,
    subs: Vec<String>,
    /// Every publish so far: topic (with the prefix), payload, retain.
    pubs: Vec<(String, Vec<u8>, bool)>,
}

impl Bridge {
    fn new() -> Self {
        Self {
            e: engine(),
            subs: Vec::new(),
            pubs: Vec::new(),
        }
    }

    /// A started bridge with node `A` ("kitchen", sleeping) in its registry.
    fn with_kitchen() -> Self {
        let mut b = Self::new();
        let out = b.e.start();
        let out = b.note(out);
        let out = b.answer(
            &out,
            MgmtResult::Ok,
            &node_entry_record(A, "kitchen", Class::Sleeping),
        );
        b.settle(out);
        b
    }

    fn note(&mut self, out: Vec<Output>) -> Vec<Output> {
        for o in &out {
            match o {
                Output::Publish {
                    topic,
                    payload,
                    retain,
                } => self.pubs.push((topic.clone(), payload.clone(), *retain)),
                Output::Subscribe(filter) => self.subs.push(filter.clone()),
                _ => {}
            }
        }
        out
    }

    fn handle(&mut self, input: Input) -> Vec<Output> {
        let out = self.e.handle(input);
        self.note(out)
    }

    fn mqtt(&mut self, topic: &str, payload: &[u8]) -> Vec<Output> {
        self.handle(mqtt_in(topic, payload))
    }

    /// One request on `gateway/cmd`.
    fn rpc(&mut self, id: &str, op: &str, params: &Value) -> Vec<Output> {
        let req = json!({ "id": id, "op": op, "params": params });
        self.mqtt(&topics::gateway_cmd(P), req.to_string().as_bytes())
    }

    fn ticks(&mut self, n: u64) {
        for _ in 0..n {
            let out = self.handle(Input::Tick);
            self.settle(out);
        }
    }

    /// Answer the request `out` sent to the dongle.
    fn answer(&mut self, out: &[Output], result: MgmtResult, data: &[u8]) -> Vec<Output> {
        let (req_id, _) = out
            .iter()
            .find_map(sent_op)
            .expect("a request went to the dongle");
        let out = reply(&mut self.e, req_id, result, data);
        self.note(out)
    }

    /// Answer every request in flight (and those it releases) with an empty OK, a listing with the
    /// registry as mirrored, so the dongle's one request slot is free again.
    fn settle(&mut self, mut out: Vec<Output>) {
        for _ in 0..16 {
            let sent: Vec<(u16, MgmtOp<'static>)> = out.iter().filter_map(sent_op).collect();
            if sent.is_empty() {
                return;
            }
            out = Vec::new();
            for (id, op) in sent {
                let records = match op {
                    MgmtOp::NodeList => registry_of(&self.e),
                    MgmtOp::QueuePush { .. } => {
                        vec![postcard::to_stdvec(&QueueId { item: 1000 + id }).unwrap()]
                    }
                    _ => Vec::new(),
                };
                let answered = reply_all(&mut self.e, id, &records);
                out.extend(self.note(answered));
            }
        }
        panic!("the requests never settled");
    }

    /// A remote shell line for node `A`, accepted and queued on the dongle as `item`.
    fn queue_line(&mut self, id: &str, item: u16, ttl: u16) {
        let req = json!({ "id": id, "line": "led on", "ttl": ttl });
        let out = self.mqtt(&topics::node_shell_req(P, A), req.to_string().as_bytes());
        let out = self.answer(
            &out,
            MgmtResult::Ok,
            &postcard::to_stdvec(&QueueId { item }).unwrap(),
        );
        self.settle(out);
    }

    /// The publishes on `topic` since `mark` (an earlier `pubs.len()`), parsed.
    fn json_since(&self, mark: usize, topic: &str) -> Vec<Value> {
        self.pubs[mark..]
            .iter()
            .filter(|(t, payload, _)| t == topic && !payload.is_empty())
            .map(|(_, payload, _)| serde_json::from_slice(payload).expect("JSON"))
            .collect()
    }

    /// The one RPC response for `id`.
    fn response(&self, id: &str) -> Value {
        let mut found = self.json_since(0, &topics::gateway_rsp(P, id));
        assert_eq!(found.len(), 1, "one response for {id}");
        found.remove(0)
    }
}

/// Whether the bridge took a `set` of `prop` (checked it and sent it to the gateway's queue), or
/// rejected it, on that property's `rejected` topic.
fn set_taken(out: &[Output], prop: &str) -> bool {
    let rejected = publishes(out, &topics::node_rejected(P, A, prop));
    let pushed = asks(out).is_some_and(|op| matches!(op, MgmtOp::QueuePush { .. }));
    assert_eq!(pushed, rejected.is_empty(), "a set is taken or rejected: {out:?}");
    pushed
}

/// What `out` asks of the dongle.
fn asks(out: &[Output]) -> Option<MgmtOp<'static>> {
    out.iter().find_map(sent_op).map(|(_, op)| op)
}

/// Whether `out` puts something into the gateway's queue.
fn queues(out: &[Output]) -> bool {
    asks(out).is_some_and(|op| matches!(op, MgmtOp::QueuePush { .. }))
}

/// The code of an `error` object.
fn code_of(error: &Value) -> ErrorCode {
    serde_json::from_value::<Error>(error.clone())
        .unwrap_or_else(|e| panic!("not an error ({e}): {error}"))
        .code
}

/// The codes that section 4.2 gives to `column` (`RPC`, `Shell`, `Set`).
fn documented_codes(column: &str) -> BTreeSet<String> {
    let t = table(section("4.2 Errors"), "Code");
    let at = t.header.iter().position(|h| h == column).expect("the column");
    t.rows
        .iter()
        .filter(|r| match r[at].as_str() {
            "yes" => true,
            "" => false,
            other => panic!("{column}: unreadable cell {other}"),
        })
        .map(|r| code_spans(&r[0])[0].to_string())
        .collect()
}

/// An error code as the page writes it.
fn word(code: ErrorCode) -> String {
    serde_json::to_value(code).unwrap().as_str().unwrap().to_string()
}

fn tx_stat(item: u16, outcome: TxOutcome, ack_rssi: Option<i8>) -> Input {
    Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: A,
        item,
        outcome,
        ack_rssi,
    }))
}

fn hello(session_id: u32) -> Input {
    Input::SerialFrame(SerialMsg::Hello {
        firmware_name: "radio_gateway".into(),
        firmware_version: "1.2.0".into(),
        session_id,
    })
}

/// One session that makes the bridge publish on every topic it has: start, the broker link, a
/// dongle boot, radio statistics, a thermostat's heartbeat, report and event, a remote shell
/// dialog, a set, a key renewal, an OTA pairing, a refused request and a removal.
fn session() -> Bridge {
    let mut b = Bridge::with_kitchen();
    let out = b.handle(Input::MqttUp);
    b.settle(out);
    let out = b.handle(hello(7));
    b.settle(out);
    b.handle(Input::SerialFrame(SerialMsg::Gateway(
        GatewayEvent::ChannelRssi {
            channel: 3,
            rssi: -98,
        },
    )));
    b.ticks(STATS_EVERY_TICKS);

    // Node A is a thermostat: its heartbeat names the kind, then a report and an event.
    let out = b.handle(info_uplink(A, 1, "radio_thermostat"));
    b.settle(out);
    let mut items = heapless::Vec::new();
    items
        .extend_from_slice(&[
            (props::common::TEMPERATURE_SYSTEM, 2150),
            (props::thermostat::SETPOINT, 215),
            (props::thermostat::MODE, 0),
            (props::thermostat::DEMAND, 1),
            (props::common::HEARTBEAT, 600),
        ])
        .unwrap();
    b.handle(msg_uplink(A, 2, &report(mark_of("thermostat"), items)));
    let click = NodeMsg::Event {
        table_mark: mark_of("thermostat"),
        id: props::common::BUTTON,
        value: 2,
        count: 7,
    };
    b.handle(msg_uplink(A, 3, &click));

    // A remote shell dialog: queued, delivered, answered. A refused one ends with `error`.
    b.queue_line("sh-1", 9, 0);
    b.handle(tx_stat(9, TxOutcome::Delivered, Some(-42)));
    b.handle(tx_stat(0, TxOutcome::NotDelivered, None));
    let chunk = NodeMsg::Shell(ShellResponse {
        cmd_id: 1,
        chunk: 0,
        end: Some(ShellResult::Ok),
        text: "ok",
    });
    let out = b.handle(msg_uplink(A, 4, &chunk));
    b.settle(out);
    b.mqtt(
        &topics::node_shell_req(P, 0xFFFF),
        br#"{"id":"sh-2","line":"led on"}"#,
    );

    // A set that is rejected, and one queued for the node's next uplink.
    b.mqtt(&topics::node_set(P, A, "setpoint"), b"99");
    let out = b.mqtt(&topics::node_set(P, A, "setpoint"), b"21.5");
    let out = b.answer(
        &out,
        MgmtResult::Ok,
        &postcard::to_stdvec(&QueueId { item: 10 }).unwrap(),
    );
    b.settle(out);

    // A key renewal, asked for and finished.
    let out = b.rpc("r-key", "node_key_renew", &json!({ "addr": "kitchen" }));
    let out = b.answer(&out, MgmtResult::Ok, &[]);
    b.settle(out);
    b.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::KeyRenewed {
        node_addr: A,
    })));

    // An OTA pairing window: open, counting down, node A refused in it, closed by node B's join.
    let out = b.rpc("r-ota", "pairing_open", &json!({ "window": 30 }));
    let (ota, _) = out.iter().find_map(sent_op).expect("PairingOpen goes out");
    b.handle(Input::Tick);
    b.handle(Input::SerialFrame(SerialMsg::Gateway(
        GatewayEvent::JoinRefused { node_addr: A },
    )));
    let joined = postcard::to_stdvec(&Paired { addr: B }).unwrap();
    let out = reply(&mut b.e, ota, MgmtResult::Ok, &joined);
    let out = b.note(out);
    b.settle(out);

    // A refused request, and node A removed: its retained topics are cleared.
    b.rpc("r-bad", "frobnicate", &Value::Null);
    let out = b.rpc("r-rm", "node_remove", &json!({ "addr": "kitchen" }));
    let out = b.answer(&out, MgmtResult::Ok, &[]);
    b.settle(out);
    b
}

// ---- topics -------------------------------------------------------------------------------------

/// Everything the bridge publishes is a row of the topic table, retained as the row says, JSON
/// (or the empty payload that clears a retained topic), in the diagnostic class the row names;
/// every row is published; node topics carry the address as `0x` and 8 lowercase hex digits.
#[test]
fn every_publish_is_a_documented_topic() {
    let rows = topic_rows();
    let b = session();
    let mut published = BTreeSet::new();
    for (topic, payload, retain) in &b.pubs {
        let rel = topic.strip_prefix(P).expect("every topic is under the prefix");
        let hits: Vec<&TopicRow> = rows
            .iter()
            .filter(|r| r.by_gateway && is_instance(&r.pattern, rel))
            .collect();
        assert_eq!(hits.len(), 1, "{rel} is not exactly one row of the topic table");
        let row = hits[0];
        assert_eq!(*retain, row.retained, "{rel}: retain");
        if payload.is_empty() {
            assert!(row.retained, "{rel}: only a retained topic is cleared");
        } else {
            serde_json::from_slice::<Value>(payload).unwrap_or_else(|e| panic!("{rel}: not JSON: {e}"));
        }
        assert_eq!(
            topics::is_diagnostic(P, topic),
            row.diagnostic,
            "{rel}: the diagnostic class"
        );
        assert_eq!(
            topics::classify(P, topic),
            topics::Inbound::Other,
            "{rel}: the bridge must not take its own publish for a request"
        );
        if let Some(addr) = rel.strip_prefix("nodes/").and_then(|t| t.split('/').next()) {
            let parsed = topics::parse_node_hex(addr).unwrap_or_else(|| panic!("{rel}: not an address"));
            assert_eq!(addr, topics::node_hex(parsed), "{rel}: lowercase, 8 digits");
            assert_eq!(topics::node_of(P, topic), Some(parsed));
        }
        published.insert(row.pattern.clone());
    }
    let documented: BTreeSet<String> = rows
        .iter()
        .filter(|r| r.by_gateway)
        .map(|r| r.pattern.clone())
        .collect();
    assert_eq!(
        published, documented,
        "the session publishes on every documented topic"
    );
}

/// A client that follows the whole tree (TOWER Playground's service) knows every row of the topic
/// table: `topics::classify_published` takes each row's topic, and every topic the session
/// publishes, for that row and nothing else.
#[test]
fn every_documented_topic_is_classified() {
    use topics::{Published, Radio};
    let pattern_of = |p: &Published| -> &'static str {
        match p {
            Published::Status => "gateway/status",
            Published::Stats => "gateway/stats",
            Published::Pairing => "gateway/pairing",
            Published::Cmd => "gateway/cmd",
            Published::Rsp(_) => "gateway/rsp/{id}",
            Published::Node(_) => "nodes/{addr}",
            Published::State(..) => "nodes/{addr}/state/{prop}",
            Published::Setting(..) => "nodes/{addr}/setting/{prop}",
            Published::Event(..) => "nodes/{addr}/event/{prop}",
            Published::Set(..) => "nodes/{addr}/set/{prop}",
            Published::Rejected(..) => "nodes/{addr}/rejected/{prop}",
            Published::Uplink(_) => "nodes/{addr}/uplink",
            Published::KeyRenewed(_) => "nodes/{addr}/key-renewed",
            Published::ShellReq(_) => "nodes/{addr}/shell/req",
            Published::ShellRsp(_) => "nodes/{addr}/shell/rsp",
            Published::Queue(_) => "nodes/{addr}/queue",
            Published::Table(_) => "tables/{fingerprint}",
            Published::Radio(Radio::Rssi) => "radio/rssi",
            Published::Radio(Radio::Tx) => "radio/tx",
            Published::Other => "(not of the tree)",
        }
    };
    let rows = topic_rows();
    for row in &rows {
        let sample = sample_of(&row.pattern);
        assert_eq!(
            pattern_of(&topics::classify_published(P, &sample)),
            row.pattern,
            "{sample}"
        );
    }
    let documented: BTreeSet<&str> = rows.iter().map(|r| r.pattern.as_str()).collect();
    for (topic, _, _) in &session().pubs {
        let p = topics::classify_published(P, topic);
        assert!(documented.contains(pattern_of(&p)), "{topic}: {p:?}");
    }
}

/// The bridge subscribes to exactly the topics the table gives to clients, on start and on every
/// broker (re)connect, takes each for a request, and neither runs nor keeps a retained one.
#[test]
fn the_subscriptions_are_the_client_topics() {
    let rows = topic_rows();
    let want: BTreeSet<String> = rows
        .iter()
        .filter(|r| !r.by_gateway)
        .map(|r| format!("{P}{}", filter_of(&r.pattern)))
        .collect();
    assert!(!want.is_empty());
    let mut b = Bridge::with_kitchen();
    assert_eq!(b.subs.iter().cloned().collect::<BTreeSet<_>>(), want);
    b.subs.clear();
    let out = b.handle(Input::MqttUp);
    b.settle(out);
    assert_eq!(
        b.subs.iter().cloned().collect::<BTreeSet<_>>(),
        want,
        "again on a reconnect"
    );

    for row in rows.iter().filter(|r| !r.by_gateway) {
        let topic = sample_of(&row.pattern);
        assert_ne!(
            topics::classify(P, &topic),
            topics::Inbound::Other,
            "{topic} is a request"
        );
        assert!(!topics::is_diagnostic(P, &topic));
        // A retained copy (the broker's replay of a stored message) is ignored and cleared.
        let out = b.handle(Input::MqttIn {
            topic: topic.clone(),
            payload: br#"{"id":"replayed","op":"node_list","line":"led on","value":21.5}"#.to_vec(),
            retain: true,
        });
        assert!(
            out.iter().find_map(sent_op).is_none(),
            "{topic}: a retained request must not run"
        );
        let publishes: Vec<&Output> = out
            .iter()
            .filter(|o| matches!(o, Output::Publish { .. }))
            .collect();
        assert_eq!(
            publishes,
            [&Output::Publish {
                topic: topic.clone(),
                payload: Vec::new(),
                retain: true
            }],
            "{topic}: the retained copy is cleared, nothing else is published"
        );
    }
}

/// An address in a request topic may be upper case; the answer is on the lowercase topic.
#[test]
fn a_request_topic_takes_either_case_and_is_answered_in_lower_case() {
    let mut b = Bridge::with_kitchen();
    let line = br#"{"id":"case","line":"led on"}"#;
    let out = b.mqtt("tower/nodes/0X0000AB12/shell/req", line);
    assert!(queues(&out), "the upper-case address names node A");
    let mark = b.pubs.len();
    b.mqtt(
        "tower/nodes/0X0000FFFF/shell/req",
        br#"{"id":"case2","line":"led on"}"#,
    );
    let answers = b.json_since(mark, "tower/nodes/0x0000ffff/shell/rsp");
    assert_eq!(answers.len(), 1, "answered on the lowercase topic");
    // Anything but `0x` and exactly 8 hex digits is no address: no answer at all.
    for bad in ["0xab12", "0000ab12", "kitchen", "0x0000ab123"] {
        let mark = b.pubs.len();
        let out = b.mqtt(
            &format!("tower/nodes/{bad}/shell/req"),
            br#"{"id":"case3","line":"led on"}"#,
        );
        assert!(out.iter().find_map(sent_op).is_none(), "{bad}");
        assert_eq!(b.pubs.len(), mark, "{bad}");
    }
}

// ---- payloads -----------------------------------------------------------------------------------

/// Every payload the bridge publishes carries only the keys of its field table, each of the type
/// the table gives, and every key of every table is published by the session (so a key dropped
/// from the code fails here like one dropped from the page).
#[test]
fn every_payload_has_the_documented_fields() {
    let b = session();
    for row in topic_rows().iter().filter(|r| r.by_gateway) {
        let fields = fields_of(&row.pattern);
        assert!(!fields.is_empty(), "{}", row.pattern);
        let mut seen = BTreeSet::new();
        for (topic, payload, _) in &b.pubs {
            if payload.is_empty() || !is_instance(&row.pattern, topic.strip_prefix(P).unwrap_or(topic)) {
                continue;
            }
            let value: Value = serde_json::from_slice(payload).expect("JSON");
            // The `queue` is an array of entries; everything else is one object.
            let objects: Vec<&Value> = match &value {
                Value::Array(entries) => entries.iter().collect(),
                other => vec![other],
            };
            assert_eq!(
                value.is_array(),
                row.pattern.ends_with("/queue"),
                "{topic}: {value}"
            );
            for object in objects {
                for (key, v) in object.as_object().unwrap_or_else(|| panic!("{topic}: {object}")) {
                    let (_, ty) = fields
                        .iter()
                        .find(|(name, _)| name == key)
                        .unwrap_or_else(|| panic!("{topic}: the key `{key}` is not in the field table"));
                    assert!(type_allows(ty, v), "{topic}: `{key}` is {v}, documented as {ty}");
                    seen.insert(key.clone());
                }
            }
        }
        let documented: BTreeSet<String> = fields.iter().map(|(name, _)| name.clone()).collect();
        assert_eq!(seen, documented, "{}: the keys published", row.pattern);
    }
}

/// A typed payload read from an example and written back is the example: the example has exactly
/// the keys the code writes for that state, with values of its types.
fn round_trips<T: serde::Serialize + serde::de::DeserializeOwned>(example: &Value) {
    let typed: T = serde_json::from_value(example.clone())
        .unwrap_or_else(|e| panic!("the example does not parse as the payload type ({e}): {example}"));
    assert_eq!(&serde_json::to_value(&typed).unwrap(), example);
}

/// Every JSON example of a published payload is what the code would publish.
#[test]
fn the_payload_examples_are_real() {
    let examples = |pattern: &str| {
        let found = json_examples(section(&format!("`{pattern}`")));
        assert!(!found.is_empty(), "{pattern} has an example");
        found
    };
    // The status: the full one, and the last will, which is `Status::offline()` to the letter.
    let status = examples("gateway/status");
    assert_eq!(status.len(), 2);
    round_trips::<payload::Status>(&status[0]);
    assert_eq!(status[0]["schema"], payload::SCHEMA);
    assert_eq!(status[1], payload::Status::offline());
    let read: payload::Status = serde_json::from_value(status[1].clone()).expect("the will parses");
    assert_eq!(
        (read.state, read.schema),
        (payload::GatewayState::Offline, payload::SCHEMA)
    );

    examples("gateway/stats")
        .iter()
        .for_each(round_trips::<payload::Stats>);
    let pairing = examples("gateway/pairing");
    assert_eq!(
        pairing.len(),
        4,
        "open, open with a refusal, idle, idle with a join"
    );
    pairing.iter().for_each(round_trips::<payload::Pairing>);
    examples("nodes/{addr}")
        .iter()
        .for_each(round_trips::<payload::Node>);
    examples("nodes/{addr}/state/{prop}")
        .iter()
        .for_each(round_trips::<payload::State>);
    examples("nodes/{addr}/setting/{prop}")
        .iter()
        .for_each(round_trips::<payload::State>);
    examples("nodes/{addr}/event/{prop}")
        .iter()
        .for_each(round_trips::<payload::PropEvent>);
    examples("nodes/{addr}/rejected/{prop}")
        .iter()
        .for_each(round_trips::<payload::Rejected>);
    examples("nodes/{addr}/uplink")
        .iter()
        .for_each(round_trips::<payload::Uplink>);
    examples("nodes/{addr}/key-renewed")
        .iter()
        .for_each(round_trips::<payload::KeyRenewed>);
    examples("nodes/{addr}/queue")
        .iter()
        .for_each(round_trips::<Vec<Queued>>);
    // The table of somebody's own app: one a bridge can take, under the fingerprint the page gives it.
    let own = examples("tables/{fingerprint}");
    assert_eq!(own.len(), 1);
    round_trips::<payload::Table>(&own[0]);
    let table: payload::Table = serde_json::from_value(own[0].clone()).unwrap();
    let print = section("`tables/{fingerprint}`")
        .split("`tables/0x")
        .nth(1)
        .and_then(|rest| topics::parse_node_hex(&format!("0x{}", &rest[..8])))
        .expect("the example's topic");
    let learned = table.learn(print).unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(learned.name, "weather");
    // Its properties and those of the standard apps have exactly the keys the page lists.
    let listed: BTreeSet<String> = self::table(section("`tables/{fingerprint}`"), "Key")
        .rows
        .iter()
        .flat_map(|row| {
            code_spans(&row[0])
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>()
        })
        .collect();
    let mut seen = BTreeSet::new();
    for t in crate::tables::all() {
        let json = serde_json::to_value(payload::Table::from(t)).unwrap();
        for prop in json["props"].as_array().unwrap() {
            seen.extend(keys(prop));
        }
    }
    assert_eq!(seen, listed, "the keys of a property");
    examples("radio/rssi")
        .iter()
        .for_each(round_trips::<payload::RadioRssi>);
    examples("radio/tx")
        .iter()
        .for_each(round_trips::<payload::RadioTx>);

    // The two dialogs: a request parses (its optional keys left out), a response round-trips.
    let mut requests = 0;
    for example in json_examples(section("4.1 Protocol")) {
        if example.get("op").is_some() {
            let req: RpcRequest = serde_json::from_value(example).expect("an RPC request");
            assert!(payload::valid_request_id(&req.id));
            requests += 1;
        } else {
            round_trips::<Response>(&example);
        }
    }
    assert_eq!(requests, 1);
    let mut lines = 0;
    for example in json_examples(section("5. Remote shell")) {
        if example.get("line").is_some() {
            let req: payload::ShellReq = serde_json::from_value(example).expect("a shell request");
            assert!(payload::valid_request_id(&req.id));
            assert!(req.line.len() <= radio::RADIO_SHELL_CHUNK);
            lines += 1;
        } else {
            round_trips::<payload::ShellRsp>(&example);
        }
    }
    assert_eq!(lines, 1);

    // And every other example on the page is at least JSON.
    assert!(json_examples(DOC).len() > 40);
}

/// What Home Assistant is told of a node, to the letter.
#[test]
fn the_home_assistant_example_is_real() {
    let mut b = Bridge::new();
    b.e.announce_to_home_assistant();
    with_kind(&mut b.e, A, "radio_climate");
    for input in [Input::MqttUp, Input::Tick, Input::Tick] {
        let _ = b.handle(input);
    }
    let humidity = (props::climate::HUMIDITY, 455);
    let values = [humidity].into_iter().collect();
    let _ = b.handle(msg_uplink(A, 2, &report(mark_of("climate"), values)));
    let page = section("7. Home Assistant");
    let topic = code_spans(page)
        .into_iter()
        .find(|s| s.starts_with("homeassistant/"))
        .expect("the topic")
        .replace("{addr}", &format!("{A:08x}"));
    assert_eq!(
        b.json_since(0, &topic).pop().as_ref(),
        json_examples(page).first()
    );
}

/// The request tables: the keys a client sends are the keys the code reads, optional where the
/// page says so.
#[test]
fn the_request_tables_are_what_the_bridge_reads() {
    let field_names =
        |t: &Table| -> BTreeSet<String> { t.rows.iter().map(|r| code_spans(&r[0])[0].to_string()).collect() };
    // An RPC request: `id` and `op` required, `params` optional.
    let rpc = table_with(section("4.1 Protocol"), "op");
    assert_eq!(
        field_names(&rpc),
        keys(
            &serde_json::to_value(RpcRequest {
                id: "u1".into(),
                op: "describe".into(),
                params: json!({}),
            })
            .unwrap()
        )
    );
    assert!(serde_json::from_str::<RpcRequest>(r#"{"id":"u1","op":"describe"}"#).is_ok());
    assert!(serde_json::from_str::<RpcRequest>(r#"{"id":"u1"}"#).is_err());
    assert!(serde_json::from_str::<RpcRequest>(r#"{"op":"describe"}"#).is_err());

    // A shell request: `id` and `line` required, `ttl` optional (0 = the default).
    let shell = table_with(section("5. Remote shell"), "line");
    assert_eq!(
        field_names(&shell),
        keys(
            &serde_json::to_value(payload::ShellReq {
                id: "u1".into(),
                line: "led on".into(),
                ttl: 0,
            })
            .unwrap()
        )
    );
    let req: payload::ShellReq = serde_json::from_str(r#"{"id":"u1","line":"led on"}"#).unwrap();
    assert_eq!(req.ttl, 0);
    assert!(serde_json::from_str::<payload::ShellReq>(r#"{"id":"u1"}"#).is_err());
    assert!(serde_json::from_str::<payload::ShellReq>(r#"{"line":"led on"}"#).is_err());
    assert!(
        serde_json::from_str::<payload::ShellReq>(r#"{"id":"u1","line":"x","ttl":65536}"#).is_err(),
        "a ttl over 65535 does not parse"
    );
}

// ---- RPC ----------------------------------------------------------------------------------------

/// One row of the operations table (4.3).
struct OpRow {
    op: String,
    params: BTreeSet<String>,
    /// Those of them that may be left out (marked `?`).
    optional: BTreeSet<String>,
    /// The `result` cell: `none`, `{a, b}`, `array of ...`.
    result: String,
}

fn op_rows() -> Vec<OpRow> {
    let t = table(section("4.3 Operations"), "`op`");
    assert_eq!(t.header, ["`op`", "`params`", "`result`"]);
    t.rows
        .iter()
        .map(|r| OpRow {
            op: code_spans(&r[0])[0].to_string(),
            params: code_spans(&r[1]).iter().map(|p| p.to_string()).collect(),
            optional: r[1]
                .split(", ")
                .filter(|p| p.ends_with('?'))
                .map(|p| code_spans(p)[0].to_string())
                .collect(),
            result: r[2].clone(),
        })
        .collect()
}

/// A request using every documented parameter of `op`, what the dongle must then be asked, and the
/// dongle's answer.
fn op_case(op: &str) -> (Value, Option<MgmtOp<'static>>, Vec<u8>) {
    let addr = topics::node_hex(A);
    let named = json!({ "addr": addr });
    match op {
        "describe" => (Value::Null, Some(MgmtOp::Describe), Vec::new()),
        // No management request: the bridge pulses the reset line itself.
        "reboot" => (Value::Null, None, Vec::new()),
        "rssi_config" => (
            json!({ "period_ms": 5000 }),
            Some(MgmtOp::RssiConfig { period_ms: 5000 }),
            Vec::new(),
        ),
        "node_list" => (
            Value::Null,
            Some(MgmtOp::NodeList),
            node_entry_record(A, "kitchen", Class::Sleeping),
        ),
        "node_add" => (
            json!({
                "addr": topics::node_hex(B),
                "key": "0123456789abcdef0001020304050607",
                "name": "pantry",
                "class": "listening",
                "tx_floor": 7,
                "rx_floor": 9,
            }),
            Some(MgmtOp::NodeAdd {
                addr: B,
                key: [
                    0x01, 0x23, 0x45, 0x67, 0x89, 0xAB, 0xCD, 0xEF, 0, 1, 2, 3, 4, 5, 6, 7,
                ],
                name: "pantry",
                class: Class::Listening,
                tx_floor: 7,
                rx_floor: 9,
            }),
            Vec::new(),
        ),
        "node_rename" => (
            json!({ "addr": addr, "name": "hall" }),
            Some(MgmtOp::NodeUpdate {
                addr: A,
                name: Some("hall"),
                class: None,
                table: None,
            }),
            Vec::new(),
        ),
        "node_remove" => (named, Some(MgmtOp::NodeRemove { addr: A }), Vec::new()),
        "node_key_reveal" => (
            named,
            Some(MgmtOp::NodeKeyReveal { addr: A }),
            postcard::to_stdvec(&mgmt::NodeKey {
                addr: A,
                key: [0xA5; 16],
                tx_floor: 3073,
                rx_floor: 42,
            })
            .unwrap(),
        ),
        "node_key_renew" => (named, Some(MgmtOp::NodeKeyRenew { addr: A }), Vec::new()),
        "pairing_open" => (
            json!({ "window": 30 }),
            Some(MgmtOp::PairingOpen { window_s: 30 }),
            postcard::to_stdvec(&Paired { addr: B }).unwrap(),
        ),
        "pairing_cancel" => (Value::Null, Some(MgmtOp::PairingCancel), Vec::new()),
        "queue_list" => (
            named,
            Some(MgmtOp::QueueList { node_addr: Some(A) }),
            postcard::to_stdvec(&QueueEntry {
                node_addr: A,
                item: 9,
                age_s: 12,
                ttl_s: 3600,
                data: &[],
            })
            .unwrap(),
        ),
        "queue_drop" => (
            json!({ "addr": addr, "ref": 9 }),
            Some(MgmtOp::QueueDrop {
                node_addr: A,
                item: Some(9),
            }),
            Vec::new(),
        ),
        other => panic!("the operations table has an op this test has no case for: {other}"),
    }
}

/// The `result` of a successful response has the shape the operations table gives.
fn assert_result_shape(row: &OpRow, response: &Value) {
    let result = response.get("result");
    if row.result == "none" {
        assert!(result.is_none(), "{}: no result, got {response}", row.op);
        return;
    }
    let result = result.unwrap_or_else(|| panic!("{}: result missing in {response}", row.op));
    let items: Vec<&Value> = if row.result.starts_with("array of") {
        let items: Vec<&Value> = result.as_array().expect("an array").iter().collect();
        assert!(!items.is_empty(), "{}: the case answers with an element", row.op);
        items
    } else {
        vec![result]
    };
    let shape: BTreeSet<String> = if row.result.contains("[Node]") {
        fields_of("nodes/{addr}")
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    } else {
        let spans = code_spans(&row.result);
        let shape = spans
            .first()
            .unwrap_or_else(|| panic!("{}: unreadable {}", row.op, row.result));
        shape
            .trim_matches(|c| c == '{' || c == '}')
            .split(", ")
            .map(String::from)
            .collect()
    };
    for item in items {
        assert_eq!(keys(item), shape, "{}: {item}", row.op);
    }
}

/// The operations table against the engine: the same ops, each reading the parameters the table
/// lists, asking the dongle what it should, and answering with the `result` the table gives.
#[test]
fn the_operations_are_the_documented_ones() {
    let rows = op_rows();
    let documented: BTreeSet<String> = rows.iter().map(|r| r.op.clone()).collect();
    assert_eq!(documented.len(), rows.len(), "an op listed twice");
    assert_eq!(documented, OPS.map(String::from).into_iter().collect());

    for row in &rows {
        let (params, asked, answer) = op_case(&row.op);
        let sent: BTreeSet<String> = match &params {
            Value::Null => BTreeSet::new(),
            p => keys(p),
        };
        assert_eq!(
            sent, row.params,
            "{}: the case uses every documented parameter",
            row.op
        );
        // Without one that is required the request is refused, without an optional one it is not.
        for left_out in &row.params {
            let mut fewer = params.clone();
            fewer.as_object_mut().unwrap().remove(left_out);
            let mut b = Bridge::with_kitchen();
            let out = b.rpc("fewer", &row.op, &fewer);
            assert_eq!(
                asks(&out).is_some(),
                row.optional.contains(left_out),
                "{} without {left_out}",
                row.op
            );
            if !row.optional.contains(left_out) {
                assert_eq!(code_of(&b.response("fewer")["error"]), ErrorCode::BadArgument);
            }
        }

        let mut b = Bridge::with_kitchen();
        let id = format!("c-{}", row.op);
        let out = b.rpc(&id, &row.op, &params);
        assert_eq!(asks(&out), asked, "{}", row.op);
        if asked.is_some() {
            let out = b.answer(&out, MgmtResult::Ok, &answer);
            b.settle(out);
        } else {
            assert!(out.contains(&Output::SerialReset), "{}", row.op);
        }
        let response = b.response(&id);
        assert_eq!(response["id"], id.as_str());
        assert_eq!(response["ok"], true, "{}: {response}", row.op);
        assert!(response.get("error").is_none(), "{}: {response}", row.op);
        assert_result_shape(row, &response);

        // The op's own section repeats its parameters: the same names.
        let own = section(&format!("`{}`", row.op));
        if let Some(t) = tables(own).into_iter().find(|t| t.header[0] == "Param") {
            assert_eq!(t.header, ["Param", "Type", "Default", "Meaning"], "{}", row.op);
            let names: BTreeSet<String> = t.rows.iter().map(|r| code_spans(&r[0])[0].to_string()).collect();
            assert_eq!(names, row.params, "{}: its parameter table", row.op);
            for r in &t.rows {
                let required = !row.optional.contains(code_spans(&r[0])[0]);
                assert_eq!(r[2] == "required", required, "{}: {}", row.op, r[0]);
            }
        } else {
            assert!(row.params.is_empty(), "{} has no parameter table", row.op);
        }
        // Its examples: a request for this op with documented parameters only, and a successful
        // response of the documented shape.
        let examples = json_examples(own);
        assert!(
            examples.len() >= 2,
            "{}: a request and a response example",
            row.op
        );
        for example in examples {
            if example.get("op").is_some() {
                let req: RpcRequest = serde_json::from_value(example).expect("a request");
                assert_eq!(req.op, row.op);
                if !req.params.is_null() {
                    assert!(
                        keys(&req.params).is_subset(&row.params),
                        "{}: {}",
                        row.op,
                        req.params
                    );
                }
            } else {
                round_trips::<Response>(&example);
                assert_eq!(example["ok"], true);
                assert_result_shape(row, &example);
            }
        }
    }
}

/// The defaults and limits the parameter tables give are the ones the engine applies.
#[test]
fn the_parameter_defaults_and_limits_are_the_documented_ones() {
    /// What the dongle is asked for `op` with `params`; the code of the refusal if nothing.
    fn asked(op: &str, params: Value) -> Result<MgmtOp<'static>, ErrorCode> {
        let mut b = Bridge::with_kitchen();
        let out = b.rpc("d1", op, &params);
        asks(&out).ok_or_else(|| code_of(&b.response("d1")["error"]))
    }
    fn row_of(op: &str, param: &str) -> Vec<String> {
        let t = table(section(&format!("`{op}`")), "Param");
        t.rows
            .into_iter()
            .find(|r| code_spans(&r[0])[0] == param)
            .unwrap_or_else(|| panic!("{op} has no parameter {param}"))
    }
    const REFUSED: Result<MgmtOp<'static>, ErrorCode> = Err(ErrorCode::BadArgument);

    // `pairing_open`: the window's default and its range.
    let window = row_of("pairing_open", "window");
    let default: u16 = code_spans(&window[2])[0].parse().expect("a number");
    let range = format!("`{}..={}`", PAIRING_WINDOW_S.start(), PAIRING_WINDOW_S.end());
    assert!(window[3].contains(&range), "{}", window[3]);
    let open = |window_s: u16| Ok(MgmtOp::PairingOpen { window_s });
    assert_eq!(asked("pairing_open", Value::Null), open(default));
    for given in [*PAIRING_WINDOW_S.start(), *PAIRING_WINDOW_S.end()] {
        assert_eq!(asked("pairing_open", json!({ "window": given })), open(given));
    }
    for wrong in [
        json!(PAIRING_WINDOW_S.start() - 1),
        json!(PAIRING_WINDOW_S.end() + 1),
        json!(-5),
        json!("60"),
        json!(1.5),
    ] {
        assert_eq!(asked("pairing_open", json!({ "window": wrong })), REFUSED);
    }

    // `rssi_config`: the longest period.
    let period = row_of("rssi_config", "period_ms");
    assert!(
        period[3].contains(&format!("at most `{RSSI_PERIOD_MAX_MS}`")),
        "{}",
        period[3]
    );
    for given in [0, RSSI_PERIOD_MAX_MS] {
        assert_eq!(
            asked("rssi_config", json!({ "period_ms": given })),
            Ok(MgmtOp::RssiConfig { period_ms: given })
        );
    }
    let longer = json!({ "period_ms": RSSI_PERIOD_MAX_MS + 1 });
    assert_eq!(asked("rssi_config", longer), REFUSED);

    // `node_add`: no name and sleeping, unless said otherwise.
    assert_eq!(row_of("node_add", "class")[2], "`\"sleeping\"`");
    let params = json!({
        "addr": topics::node_hex(B),
        "key": "0123456789abcdef0001020304050607",
        "tx_floor": 0,
        "rx_floor": 0,
    });
    assert!(matches!(
        asked("node_add", params),
        Ok(MgmtOp::NodeAdd {
            name: "",
            class: Class::Sleeping,
            tx_floor: 0,
            rx_floor: 0,
            ..
        })
    ));

    // `queue_drop` without `ref` drops the node's whole queue; `queue_list` without `addr` lists
    // every node's.
    assert_eq!(
        asked("queue_drop", json!({ "addr": topics::node_hex(A) })),
        Ok(MgmtOp::QueueDrop {
            node_addr: A,
            item: None
        })
    );
    assert_eq!(
        asked("queue_list", Value::Null),
        Ok(MgmtOp::QueueList { node_addr: None })
    );
}

/// The outcomes of `pairing_open` other than a join, as its section gives them.
#[test]
fn a_pairing_window_without_a_join_answers_joined_null() {
    // Expired on the dongle: not an error.
    let mut b = Bridge::with_kitchen();
    let out = b.rpc("p1", "pairing_open", &Value::Null);
    let out = b.answer(&out, MgmtResult::Timeout, &[]);
    b.settle(out);
    assert_eq!(
        b.response("p1"),
        json!({ "id": "p1", "ok": true, "result": { "joined": null } })
    );
    // The last `gateway/pairing` is idle again, without a join.
    let pairing = b.json_since(0, &topics::gateway_pairing(P));
    assert_eq!(pairing.last(), Some(&json!({ "state": "idle" })));

    // `busy`: a second window while one is open, and after a cancel until the dongle has answered
    // the cancelled one.
    let mut b = Bridge::with_kitchen();
    b.rpc("p2", "pairing_open", &Value::Null);
    b.rpc("p3", "pairing_open", &Value::Null);
    assert_eq!(code_of(&b.response("p3")["error"]), ErrorCode::Busy);
    b.rpc("p4", "pairing_cancel", &Value::Null);
    b.rpc("p5", "pairing_open", &Value::Null);
    assert_eq!(code_of(&b.response("p5")["error"]), ErrorCode::Busy);
}

/// The table of errors (4.2): every code of the API, once.
#[test]
fn every_error_code_is_documented() {
    let t = table(section("4.2 Errors"), "Code");
    assert_eq!(t.header, ["Code", "RPC", "Shell", "Set", "Meaning"]);
    let documented: Vec<&str> = t.rows.iter().map(|r| code_spans(&r[0])[0]).collect();
    let all: Vec<String> = ErrorCode::ALL.into_iter().map(word).collect();
    assert_eq!(documented, all);
    // The keys of the object.
    let object = table(section("4.2 Errors"), "Key");
    let names: BTreeSet<String> = object
        .rows
        .iter()
        .map(|r| code_spans(&r[0])[0].to_string())
        .collect();
    let error = serde_json::to_value(Error::from(ErrorCode::Full)).unwrap();
    assert_eq!(names, keys(&error));
}

/// The codes the table gives to an RPC response are exactly those the bridge answers with.
#[test]
fn the_rpc_errors_are_the_documented_ones() {
    let code = |b: &Bridge, id: &str| -> ErrorCode {
        let response = b.response(id);
        assert_eq!(response["ok"], false, "{response}");
        assert!(response.get("result").is_none(), "{response}");
        code_of(&response["error"])
    };
    let mut answered = BTreeSet::new();

    // The bridge has lost the dongle: answered at once.
    let mut b = Bridge::with_kitchen();
    b.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    b.rpc("e-down", "describe", &Value::Null);
    answered.insert(word(code(&b, "e-down")));

    // The dongle stays silent: failed after the management timeout, not before.
    let mut b = Bridge::with_kitchen();
    b.rpc("e-silent", "describe", &Value::Null);
    for _ in 0..MGMT_TIMEOUT_TICKS - 1 {
        b.handle(Input::Tick);
    }
    assert!(b.json_since(0, &topics::gateway_rsp(P, "e-silent")).is_empty());
    b.handle(Input::Tick);
    answered.insert(word(code(&b, "e-silent")));

    // The dongle restarts with the request in it: answered at once.
    let mut b = Bridge::with_kitchen();
    b.rpc("e-reboot", "describe", &Value::Null);
    b.handle(hello(8));
    answered.insert(word(code(&b, "e-reboot")));

    // Each refusal of the dongle. What it did not find is a node, where the request names one.
    for (op, result) in [
        ("describe", MgmtResult::Unsupported),
        ("describe", MgmtResult::BadArgument),
        ("describe", MgmtResult::Full),
        ("describe", MgmtResult::Busy),
        ("describe", MgmtResult::Storage),
        ("node_remove", MgmtResult::NotFound),
        ("queue_drop", MgmtResult::NotFound),
    ] {
        let mut b = Bridge::with_kitchen();
        let id = format!("e-{result:?}");
        let out = b.rpc(&id, op, &op_case(op).0);
        let out = b.answer(&out, result, &[]);
        b.settle(out);
        answered.insert(word(code(&b, &id)));
    }

    // A listing with a hole in it.
    let mut b = Bridge::with_kitchen();
    let out = b.rpc("e-hole", "node_list", &Value::Null);
    let (req_id, _) = out.iter().find_map(sent_op).unwrap();
    let out = b.handle(Input::SerialFrame(SerialMsg::Mgmt {
        req_id,
        chunk: 1,
        end: Some(MgmtResult::Ok),
        data: node_entry_record(A, "kitchen", Class::Sleeping),
    }));
    b.settle(out);
    answered.insert(word(code(&b, "e-hole")));

    // An op the bridge does not have.
    let mut b = Bridge::with_kitchen();
    b.rpc("e-op", "frobnicate", &Value::Null);
    answered.insert(word(code(&b, "e-op")));

    assert_eq!(answered, documented_codes("RPC"));
}

/// The codes the table gives to a rejected set are exactly those the bridge rejects with.
#[test]
fn the_set_errors_are_the_documented_ones() {
    /// The codes on the `rejected` topics of node `A` (of any node: `other`).
    fn rejected(b: &Bridge, node: u32, prop: &str) -> Vec<String> {
        b.json_since(0, &topics::node_rejected(P, node, prop))
            .iter()
            .map(|r| word(code_of(&r["error"])))
            .collect()
    }
    let actuator = || {
        let mut b = Bridge::with_kitchen();
        let out = b.handle(info_uplink(A, 1, "radio_actuator"));
        b.settle(out);
        b
    };
    let set =
        |b: &mut Bridge, prop: &str, value: &str| b.mqtt(&topics::node_set(P, A, prop), value.as_bytes());
    let queued = |b: &mut Bridge, prop: &str, value: &str, item: u16| {
        let out = set(b, prop, value);
        let item = postcard::to_stdvec(&QueueId { item }).unwrap();
        let out = b.answer(&out, MgmtResult::Ok, &item);
        b.settle(out);
    };
    let mut codes = BTreeSet::new();

    // Refused at once.
    let mut b = actuator();
    b.mqtt(&topics::node_set(P, 0xFFFF, "strip"), b"on");
    codes.extend(rejected(&b, 0xFFFF, "strip"));
    for (prop, value) in [
        ("volume", "1"),
        ("button", "click"),
        ("band", "us915"),
        ("strip-speed", "fast"),
    ] {
        set(&mut b, prop, value);
        let code = rejected(&b, A, prop);
        assert_eq!(code.len(), 1, "{prop}");
        codes.extend(code);
    }
    let mut b = Bridge::with_kitchen();
    set(&mut b, "strip", "on");
    codes.extend(rejected(&b, A, "strip"));
    let mut b = actuator();
    b.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    set(&mut b, "strip", "on");
    codes.extend(rejected(&b, A, "strip"));

    // Given up later: its time was up, it was taken out, the node was removed.
    let mut b = actuator();
    queued(&mut b, "strip", "on", 9);
    assert!(rejected(&b, A, "strip").is_empty());
    b.e.set_time(Now {
        unix: NOW.unix + 7 * 24 * 3600, // the node is lost
        ..NOW
    });
    b.handle(tx_stat(9, TxOutcome::Expired, None));
    codes.extend(rejected(&b, A, "strip"));
    for op in ["queue_drop", "node_remove"] {
        let mut b = actuator();
        queued(&mut b, "strip", "on", 9);
        let out = b.rpc("end", op, &json!({ "addr": topics::node_hex(A) }));
        b.settle(out);
        codes.extend(rejected(&b, A, "strip"));
    }

    // More sets than may wait (of an app with more settings than the standard ones have).
    let many = Description {
        name: "many".into(),
        class: Class::Sleeping,
        time: false,
        props: (0..WAITING_SETS as u8 + 1)
            .map(|n| PropDescription {
                id: props::APP_BASE + n,
                name: format!("option-{n}"),
                ty: TypeDescription::Bool,
                access: props::Access::Setting { default: 0 },
            })
            .collect(),
    };
    let many = tables::learn(&many.encode().unwrap()).unwrap();
    let mut b = Bridge::with_kitchen();
    let out = b.handle(info_naming(A, 1, "radio_many", many.fingerprint));
    b.settle(out);
    let out = set(&mut b, "option-0", "on");
    let out = b.answer(&out, MgmtResult::Full, &[]);
    b.settle(out);
    for n in 1..=WAITING_SETS {
        assert!(rejected(&b, A, &format!("option-{n}")).is_empty());
        set(&mut b, &format!("option-{n}"), "on");
    }
    codes.extend(rejected(&b, A, &format!("option-{WAITING_SETS}")));

    assert_eq!(codes, documented_codes("Set"));
}

/// A request that breaks the rules of 4.1 is dropped without a response: a bad or repeated id, an
/// oversized or malformed payload, a missing `id` or `op`.
#[test]
fn a_request_that_breaks_the_rules_gets_no_response() {
    let mut b = Bridge::with_kitchen();
    let cmd = topics::gateway_cmd(P);
    let mark = b.pubs.len();
    let long_id = "x".repeat(payload::MAX_REQUEST_ID + 1);
    let oversized = format!(
        r#"{{"id":"big","op":"describe","params":{{"pad":"{}"}}}}"#,
        "x".repeat(MAX_COMMAND_PAYLOAD)
    );
    for bad in [
        r#"{"id":"a/b","op":"describe"}"#.to_string(),
        r#"{"id":"","op":"describe"}"#.to_string(),
        format!(r#"{{"id":"{long_id}","op":"describe"}}"#),
        r#"{"op":"describe"}"#.to_string(),
        r#"{"id":"no-op"}"#.to_string(),
        r#"{"id":"cut","op":"descr"#.to_string(),
        oversized,
    ] {
        let out = b.mqtt(&cmd, bad.as_bytes());
        assert!(out.iter().find_map(sent_op).is_none(), "{bad}");
    }
    assert_eq!(b.pubs.len(), mark, "nothing was published");

    // The longest valid id is answered; its repeat (a QoS 1 redelivery) is not run again.
    let id = "x".repeat(payload::MAX_REQUEST_ID);
    let out = b.rpc(&id, "describe", &Value::Null);
    let out = b.answer(&out, MgmtResult::Ok, &[]);
    b.settle(out);
    let out = b.rpc(&id, "describe", &Value::Null);
    assert!(out.iter().find_map(sent_op).is_none());
    assert_eq!(b.json_since(0, &topics::gateway_rsp(P, &id)).len(), 1);
    // RPC and shell requests share that memory.
    let mark = b.pubs.len();
    let line = format!(r#"{{"id":"{id}","line":"led on"}}"#);
    let out = b.mqtt(&topics::node_shell_req(P, A), line.as_bytes());
    assert!(out.iter().find_map(sent_op).is_none());
    assert_eq!(b.pubs.len(), mark);
    // It holds the last `RECENT_IDS` ids: one more request and the first id is new again.
    for n in 0..RECENT_IDS {
        b.rpc(&format!("fill-{n}"), "frobnicate", &Value::Null);
    }
    let out = b.rpc(&id, "describe", &Value::Null);
    assert!(
        out.iter().find_map(sent_op).is_some(),
        "forgotten after {RECENT_IDS} more"
    );
}

// ---- remote shell -------------------------------------------------------------------------------

/// The codes the table gives to a shell dialog (4.2) are exactly those it can end with: a command's own
/// on the node, and the ways the bridge ends one, which are the table in section 5. Each of these is one
/// message with `done` and no text.
#[test]
fn the_shell_dialog_ends_with_the_documented_errors() {
    /// How the dialog `id` ended, in its one message since `mark`.
    fn ended(b: &Bridge, topic: &str, id: &str) -> String {
        let found = b.json_since(0, topic);
        assert_eq!(found.len(), 1, "one terminal message for {id}: {found:?}");
        let rsp = &found[0];
        let want = json!({
            "id": id,
            "chunk": 0,
            "text": "",
            "truncated": false,
            "done": true,
            "ok": false,
            "error": rsp["error"],
        });
        assert_eq!(rsp, &want);
        word(code_of(&rsp["error"]))
    }
    let rsp_topic = topics::node_shell_rsp(P, A);
    let ask = |b: &mut Bridge, id: &str, line: &str| {
        let req = json!({ "id": id, "line": line });
        b.mqtt(&topics::node_shell_req(P, A), req.to_string().as_bytes())
    };
    let mut ends = BTreeSet::new();

    // The node is not registered.
    let mut b = Bridge::with_kitchen();
    b.mqtt(
        &topics::node_shell_req(P, 0xFFFF),
        br#"{"id":"s1","line":"led on"}"#,
    );
    ends.insert(ended(&b, &topics::node_shell_rsp(P, 0xFFFF), "s1"));

    // The line does not fit the radio MTU; one that just fits is queued.
    let fits = "x".repeat(radio::RADIO_SHELL_CHUNK);
    let out = ask(&mut b, "s2", &fits);
    assert!(queues(&out), "a full-length line is queued");
    let mut b = Bridge::with_kitchen();
    ask(&mut b, "s3", &format!("{fits}x"));
    ends.insert(ended(&b, &rsp_topic, "s3"));

    // The dongle refuses the enqueue (its queue is full).
    let mut b = Bridge::with_kitchen();
    let out = ask(&mut b, "s4", "led on");
    let out = b.answer(&out, MgmtResult::Full, &[]);
    b.settle(out);
    ends.insert(ended(&b, &rsp_topic, "s4"));

    // The enqueue never reached the dongle, or was not answered.
    let mut b = Bridge::with_kitchen();
    b.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    ask(&mut b, "s5", "led on");
    ends.insert(ended(&b, &rsp_topic, "s5"));
    let mut b = Bridge::with_kitchen();
    ask(&mut b, "s6", "led on");
    b.ticks(MGMT_TIMEOUT_TICKS);
    let silent = ended(&b, &rsp_topic, "s6");

    // The dongle reports the item expired.
    let mut b = Bridge::with_kitchen();
    b.queue_line("s7", 9, 0);
    b.handle(tx_stat(9, TxOutcome::Expired, None));
    let expired = ended(&b, &rsp_topic, "s7");

    // No report at all: the backstop, the TTL plus the grace.
    let mut b = Bridge::with_kitchen();
    b.queue_line("s8", 9, 5);
    b.ticks(5 + SHELL_TTL_GRACE_TICKS - 1);
    assert!(
        b.json_since(0, &rsp_topic).is_empty(),
        "not before the TTL plus the grace"
    );
    b.ticks(1);
    assert_eq!(ended(&b, &rsp_topic, "s8"), expired);
    ends.insert(expired);

    // Delivered, then silence.
    let mut b = Bridge::with_kitchen();
    b.queue_line("s9", 9, 0);
    b.handle(tx_stat(9, TxOutcome::Delivered, Some(-50)));
    b.ticks(SHELL_REPLY_TIMEOUT_TICKS - 1);
    assert!(
        b.json_since(0, &rsp_topic).is_empty(),
        "not before the reply timeout"
    );
    b.ticks(1);
    assert_eq!(ended(&b, &rsp_topic, "s9"), silent);
    ends.insert(silent);

    // The dongle rebooted: its RAM queue is gone.
    let mut b = Bridge::with_kitchen();
    b.queue_line("s10", 9, 0);
    let out = b.handle(hello(8));
    b.settle(out);
    ends.insert(ended(&b, &rsp_topic, "s10"));

    // The serial link dropped and came back; the item is no longer on the dongle.
    let mut b = Bridge::with_kitchen();
    b.queue_line("s11", 9, 0);
    b.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    let out = b.handle(Input::SerialUp);
    b.settle(out);
    ends.insert(ended(&b, &rsp_topic, "s11"));

    // Dropped with `queue_drop`, or the node was removed.
    for (id, op, params) in [
        (
            "s12",
            "queue_drop",
            json!({ "addr": topics::node_hex(A), "ref": 9 }),
        ),
        ("s13", "node_remove", json!({ "addr": topics::node_hex(A) })),
    ] {
        let mut b = Bridge::with_kitchen();
        b.queue_line(id, 9, 0);
        let out = b.rpc("end", op, &params);
        b.settle(out);
        ends.insert(ended(&b, &rsp_topic, id));
    }

    // The bridge stopped.
    let mut b = Bridge::with_kitchen();
    b.queue_line("s14", 9, 0);
    b.handle(Input::Stop(Leave::Everything));
    ends.insert(ended(&b, &rsp_topic, "s14"));
    let t = table(section("5. Remote shell"), "`code`");
    let documented: BTreeSet<String> = t
        .rows
        .iter()
        .flat_map(|r| code_spans(&r[0]))
        .map(str::to_string)
        .collect();
    assert_eq!(ends, documented, "the ends the bridge writes");

    // The node ran the line, and it failed there.
    for result in [
        ShellResult::NotFound,
        ShellResult::BadArgument,
        ShellResult::Storage,
        ShellResult::Denied,
        ShellResult::Busy,
        ShellResult::Failed,
    ] {
        let mut b = Bridge::with_kitchen();
        b.queue_line("s14", 9, 0);
        let reply = NodeMsg::Shell(ShellResponse {
            cmd_id: 1,
            chunk: 0,
            end: Some(result),
            text: "what the node says\n",
        });
        b.handle(msg_uplink(A, 10, &reply));
        let rsp = b.json_since(0, &rsp_topic).remove(0);
        assert_eq!(
            (&rsp["ok"], &rsp["text"]),
            (&json!(false), &json!("what the node says\n"))
        );
        let code = word(code_of(&rsp["error"]));
        assert!(!documented.contains(&code), "{code} is the node's own");
        ends.insert(code);
    }
    assert_eq!(ends, documented_codes("Shell"));
}

/// A dialog as section 5 walks through it: queued (an entry of the node's `queue`, and its `queued`),
/// delivered, answered in chunks, a lost chunk flagged `truncated` for the rest of the dialog.
#[test]
fn a_shell_dialog_runs_as_documented() {
    let mut b = Bridge::with_kitchen();
    let queue = topics::node_queue(P, A);
    b.queue_line("d1", 9, 0);
    let entry = |state: QueueState| json!([{ "ref": 9, "state": state, "kind": "shell", "id": "d1", "line": "led on" }]);
    assert_eq!(b.json_since(0, &queue).last(), Some(&entry(QueueState::Queued)));
    assert!(
        b.json_since(0, &topics::node_shell_rsp(P, A)).is_empty(),
        "success: no response"
    );
    b.handle(tx_stat(9, TxOutcome::Delivered, Some(-50)));
    assert_eq!(
        b.json_since(0, &queue).last(),
        Some(&entry(QueueState::Delivered))
    );
    // Chunks 0 and 2: chunk 1 was lost on the air.
    let mark = b.pubs.len();
    for (counter, chunk, last, text) in [(10, 0, false, "one "), (11, 2, true, "three")] {
        let msg = NodeMsg::Shell(ShellResponse {
            cmd_id: 1,
            chunk,
            end: last.then_some(ShellResult::Ok),
            text,
        });
        let out = b.handle(msg_uplink(A, counter, &msg));
        b.settle(out);
    }
    let chunks = b.json_since(mark, &topics::node_shell_rsp(P, A));
    assert_eq!(
        chunks,
        [
            json!({ "id": "d1", "chunk": 0, "text": "one ", "truncated": false, "done": false }),
            json!({ "id": "d1", "chunk": 2, "text": "three", "truncated": true, "done": true, "ok": true }),
        ]
    );
    assert_eq!(b.json_since(mark, &queue).last(), Some(&json!([])));
}

// ---- properties ---------------------------------------------------------------------------------

/// One property as a row of the kinds tables gives it.
fn assert_prop_documented(prop: &props::Prop, ty: &str, access: &str, default: &str) {
    let name = prop.name;
    let want_access = match prop.access {
        props::Access::State => "state",
        props::Access::Control => "control",
        props::Access::Event => "event",
        props::Access::Setting { .. } => "setting",
        props::Access::LocalSetting { .. } => "local_setting",
    };
    assert_eq!(access, want_access, "{name}: access");
    match prop.ty {
        props::Type::Bool => assert_eq!(ty, "bool", "{name}: type"),
        props::Type::Color => assert_eq!(ty, "color", "{name}: type"),
        props::Type::Enum(names) => assert_eq!(code_spans(ty), names, "{name}: the enumeration"),
        props::Type::Number {
            min,
            max,
            decimals,
            unit,
        } => {
            let rest = ty
                .strip_prefix("number")
                .unwrap_or_else(|| panic!("{name}: documented as {ty}, is a number"));
            let scale = 10f64.powi(decimals.into());
            let (mut doc_unit, mut doc_decimals) = ("", 0u8);
            for part in rest.split(',').map(str::trim) {
                if let Some(count) = part
                    .strip_suffix(" decimals")
                    .or_else(|| part.strip_suffix(" decimal"))
                {
                    doc_decimals = count.parse().expect("a decimals count");
                    continue;
                }
                for word in part.split_whitespace() {
                    if let Some((low, high)) = word.split_once("..") {
                        let (low, high): (f64, f64) = (low.parse().unwrap(), high.parse().unwrap());
                        assert_eq!(
                            ((low * scale).round() as i32, (high * scale).round() as i32),
                            (min, max),
                            "{name}: range"
                        );
                    } else if !word.starts_with('(') {
                        doc_unit = word;
                    }
                }
            }
            assert_eq!(doc_decimals, decimals, "{name}: decimals");
            assert_eq!(doc_unit, unit, "{name}: unit");
        }
    }
    // A setting's default, as JSON shows the value; nothing else has one.
    match prop.access.default().map(|v| payload::prop_value(&prop.ty, v)) {
        None => assert_eq!(default, "", "{name}: no default"),
        Some(Value::String(s)) => assert_eq!(default, s, "{name}: default"),
        Some(Value::Number(n)) => assert_eq!(default.parse::<f64>().ok(), n.as_f64(), "{name}: default"),
        Some(value) => assert_eq!(default, value.to_string(), "{name}: default"),
    }
}

/// The property tables of the page are `tower_protocol::props`: the common properties and each
/// kind's own, with their types, ranges, enumerations, access and defaults; the kinds, their
/// firmware names and classes.
#[test]
fn the_property_tables_are_the_protocols() {
    let kinds = section("The kinds");

    let common = table(kinds, "Property");
    assert_eq!(
        common.header,
        ["Property", "Type", "Access", "Default", "Meaning"]
    );
    let mut documented = BTreeSet::new();
    for row in &common.rows {
        // A row may hold several properties of one type (`report-press`, `report-release`, ...), with a
        // default each.
        let names = code_spans(&row[0]);
        let defaults = code_spans(&row[3]);
        assert!(defaults.is_empty() || defaults.len() == names.len(), "{row:?}");
        for (i, name) in names.iter().enumerate() {
            let prop = props::COMMON
                .iter()
                .find(|p| p.name == *name)
                .unwrap_or_else(|| panic!("the page has a common property the protocol has not: {name}"));
            assert_prop_documented(prop, &row[1], &row[2], defaults.get(i).copied().unwrap_or(""));
            assert!(documented.insert(prop.name), "{name} is listed twice");
        }
    }
    let all: BTreeSet<&str> = props::COMMON.iter().map(|p| p.name).collect();
    assert_eq!(documented, all, "the common properties");

    let own = table(kinds, "Kind (firmware)");
    assert_eq!(
        own.header,
        [
            "Kind (firmware)",
            "Class",
            "Property",
            "Type",
            "Access",
            "Default",
            "Meaning"
        ]
    );
    let mut seen: Vec<(&props::Kind, BTreeSet<&str>)> = Vec::new();
    for row in &own.rows {
        if !row[0].is_empty() {
            let spans = code_spans(&row[0]);
            let kind = props::KINDS
                .iter()
                .find(|k| k.name == spans[0])
                .unwrap_or_else(|| panic!("the page has a kind the protocol has not: {}", spans[0]));
            assert_eq!(spans[1], format!("radio_{}", kind.name), "the firmware name");
            let class = match kind.class {
                props::Class::Sleeping => "sleeping",
                props::Class::Listening => "listening",
            };
            assert_eq!(row[1], class, "{}: class", kind.name);
            seen.push((kind, BTreeSet::new()));
        }
        let (kind, listed) = seen.last_mut().expect("the first row names a kind");
        if row[2] == "(the common ones)" {
            assert!(kind.props.is_empty(), "{} has properties of its own", kind.name);
            continue;
        }
        let name = code_spans(&row[2])[0];
        let prop = kind.props.iter().find(|p| p.name == name).unwrap_or_else(|| {
            panic!(
                "{}: the page has a property the protocol has not: {name}",
                kind.name
            )
        });
        let default = code_spans(&row[5]).first().copied().unwrap_or("");
        assert_prop_documented(prop, &row[3], &row[4], default);
        assert!(listed.insert(prop.name), "{}: {name} is listed twice", kind.name);
    }
    for (kind, listed) in &seen {
        let all: BTreeSet<&str> = kind.props.iter().map(|p| p.name).collect();
        assert_eq!(listed, &all, "{}: its own properties", kind.name);
    }
    let documented: BTreeSet<&str> = seen.iter().map(|(k, _)| k.name).collect();
    let all: BTreeSet<&str> = props::KINDS.iter().map(|k| k.name).collect();
    assert_eq!(documented, all, "the kinds");
    assert_eq!(seen.len(), props::KINDS.len(), "a kind is listed twice");
}

/// The access table: what is published where, retained or not, and what a `set` may change.
#[test]
fn the_access_table_is_what_the_bridge_does() {
    let t = table(section("Node properties"), "Access");
    assert_eq!(
        t.header,
        ["Access", "Published on", "Settable with `set`", "Meaning"]
    );
    // One property of each access, of a `radio_actuator`.
    let cases = [
        (
            "state",
            "temperature/system",
            props::common::TEMPERATURE_SYSTEM,
            2150,
            "21.5",
        ),
        ("control", "power-relay", props::actuator::POWER_RELAY, 1, "true"),
        ("event", "button", props::common::BUTTON, 2, "\"click\""),
        ("setting", "heartbeat", props::common::HEARTBEAT, 600, "600"),
        ("local_setting", "band", props::common::BAND, 1, "\"us915\""),
    ];
    let listed: Vec<&str> = t.rows.iter().map(|r| code_spans(&r[0])[0]).collect();
    assert_eq!(listed, cases.map(|c| c.0), "the accesses, in the table's order");

    for (row, (access, name, id, value, json)) in t.rows.iter().zip(cases) {
        let mut b = Bridge::with_kitchen();
        let out = b.handle(info_uplink(A, 1, "radio_actuator"));
        b.settle(out);
        let mark = b.pubs.len();
        let msg = if access == "event" {
            NodeMsg::Event {
                table_mark: mark_of("actuator"),
                id,
                value,
                count: 1,
            }
        } else {
            let mut items = heapless::Vec::new();
            items.push((id, value)).unwrap();
            report(mark_of("actuator"), items)
        };
        b.handle(msg_uplink(A, 2, &msg));
        // Published on the topic the row names, retained as it says, with the JSON value.
        let leaf = code_spans(&row[1])[0].replace("{prop}", name);
        let topic = format!("{}/{leaf}", topics::node(P, A));
        let retained = match row[1].split_once(", ").map(|(_, r)| r) {
            Some("retained") => true,
            Some("not retained") => false,
            other => panic!("{access}: unreadable retain in {other:?}"),
        };
        let found: Vec<&(String, Vec<u8>, bool)> = b.pubs[mark..]
            .iter()
            .filter(|(t, _, _)| ["/state/", "/setting/", "/event/"].iter().any(|l| t.contains(l)))
            .collect();
        assert_eq!(found.len(), 1, "{access}: {found:?}");
        assert_eq!(
            (found[0].0.as_str(), found[0].2),
            (topic.as_str(), retained),
            "{access}"
        );
        let published: Value = serde_json::from_slice(&found[0].1).unwrap();
        assert_eq!(published["value"].to_string(), json, "{access}");

        // A `set` is queued for the node only where the row says it may be.
        let settable = match row[2].as_str() {
            "yes" => true,
            cell if cell.starts_with("no") => false,
            other => panic!("{access}: unreadable settable cell {other}"),
        };
        let out = b.mqtt(&topics::node_set(P, A, name), json.as_bytes());
        if name.contains('/') {
            // A grouped state: a `set` topic is one level deep (the bridge subscribes to
            // `set/+`), so there is none for it, and a deeper one is not a set at all.
            assert!(!settable && out.is_empty(), "{access}: set/{name}: {out:?}");
        } else {
            assert_eq!(set_taken(&out, name), settable, "{access}: set/{name}");
        }
    }
}

/// The forms a `set` payload may take, as its section lists them, and what is refused.
#[test]
fn a_set_takes_the_documented_payload_forms() {
    let own = section("`nodes/{addr}/set/{prop}`");
    let taken = |prop: &str, payload: &[u8]| -> bool {
        let mut b = Bridge::with_kitchen();
        let out = b.handle(info_uplink(A, 1, "radio_actuator"));
        b.settle(out);
        let out = b.mqtt(&topics::node_set(P, A, prop), payload);
        set_taken(&out, prop)
    };
    // The page's own spellings: JSON values, an object, plain text.
    for form in [
        "`true`",
        "`21.5`",
        "`\"auto\"`",
        "`{\"value\": ...}`",
        "`on`",
        "`auto`",
        "`\"#ff8000\"`",
        "`#ff8000`",
    ] {
        assert!(own.contains(form), "the section no longer shows {form}");
    }
    assert!(taken("power-relay", b"true"));
    assert!(taken("power-relay", b"on"));
    assert!(taken("power-relay", br#"{"value": false}"#));
    assert!(taken("strip-brightness", b"50"));
    assert!(taken("strip-effect", b"fire"));
    assert!(taken("strip-effect", br#""fire""#));
    assert!(taken("strip-color", b"#ff8000"));
    assert!(taken("strip-color", br##""#ff8000""##));
    // Refused: out of range, an unknown property, one that is not settable, not a value.
    assert!(!taken("strip-brightness", b"101"));
    assert!(!taken("volume", b"1"));
    assert!(!taken("tilt", b"1"));
    assert!(!taken("strip-effect", b"disco"));
    assert!(!taken("power-relay", b"[true]"));

    // A front end's set (the gateway's own screen) is the same one, checks included.
    let mut b = Bridge::with_kitchen();
    let out = b.handle(info_uplink(A, 1, "radio_actuator"));
    b.settle(out);
    let mut front = |value: &[u8]| {
        let cmd = FrontendCmd::Set {
            node: A,
            prop: "strip-brightness".into(),
            value: value.to_vec(),
        };
        let out = b.handle(Input::Frontend(cmd));
        let taken = set_taken(&out, "strip-brightness");
        b.settle(out);
        taken
    };
    assert!(front(b"50"));
    assert!(!front(b"101"));

    // Until the bridge has the node's table, it cannot check a set and rejects it (and asks the node to
    // describe itself, which is the one request that goes out).
    let mut b = Bridge::with_kitchen();
    b.mqtt(&topics::node_set(P, A, "power-relay"), b"true");
    let rejected = b.json_since(0, &topics::node_rejected(P, A, "power-relay"));
    assert_eq!(rejected.len(), 1);
    assert_eq!(code_of(&rejected[0]["error"]), ErrorCode::NotReady);
    // The examples of the section name real properties of real kinds.
    for line in own.lines().filter(|l| l.starts_with("mosquitto_pub")) {
        let prop = line
            .split("/set/")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .expect("a set example");
        assert!(
            props::KINDS
                .iter()
                .any(|k| k.prop_named(prop).is_some_and(|p| p.access.settable_over_radio())),
            "{prop} is not a settable property of any kind"
        );
    }
}

// ---- the numbers in the prose -------------------------------------------------------------------

/// The limits and periods the page states in running text are the constants the bridge uses. A
/// sentence reworded on the page needs its phrase updated here; a constant changed in the code
/// needs the page updated.
#[test]
fn the_numbers_in_the_prose_are_the_constants() {
    use crate::broker::front::MAX_CONNECTIONS;
    use crate::broker::server::{MAX_RETAINED, MAX_SESSIONS, MAX_WAITING};
    let page = unwrapped(DOC);
    let target = crate::tls::Target {
        host: "localhost".into(),
        port: 1883,
        tls: None,
    };
    let keep_alive = crate::link::options("contract".into(), &target, None)
        .keep_alive()
        .as_secs();
    let heartbeat = props::COMMON
        .iter()
        .find(|p| p.id == props::common::HEARTBEAT)
        .and_then(|p| p.access.default())
        .expect("the heartbeat is a setting");
    let facts = [
        format!("currently **{}**", payload::SCHEMA),
        format!("Version of this API (section 1), currently `{}`", payload::SCHEMA),
        format!("1 to {} characters of `[A-Za-z0-9_.-]`", payload::MAX_REQUEST_ID),
        format!("remembers the last {RECENT_IDS} ids"),
        format!("Payloads over {MAX_COMMAND_PAYLOAD} bytes"),
        format!("at most {} bytes (the radio MTU)", radio::RADIO_SHELL_CHUNK),
        format!("`line` over {} bytes", radio::RADIO_SHELL_CHUNK),
        format!("`0` or absent = {DEFAULT_QUEUE_TTL}"),
        format!("refreshed every {STATS_EVERY_TICKS} s"),
        format!("unanswered after about {MGMT_TIMEOUT_TICKS} s"),
        format!("no reply came for {SHELL_REPLY_TIMEOUT_TICKS} s"),
        format!("without any report of the dongle, `ttl` plus {SHELL_TTL_GRACE_TICKS} s"),
        format!("the bridge waits the window plus {PAIRING_SLACK_S} s"),
        format!("No answer within the window plus {PAIRING_SLACK_S} s"),
        format!("The answer lapses after {TIME_TTL_S} s"),
        format!("Friendly name, at most {MAX_NODE_NAME} bytes"),
        format!("1 to {MAX_NODE_NAME} bytes of UTF-8"),
        format!("it takes the default, {heartbeat} s"),
        format!("At most {MAX_WAITING} messages wait for one client"),
        format!(
            "packets of up to {} KiB, {MAX_CONNECTIONS} connections, {MAX_SESSIONS} sessions",
            crate::link::MAX_PAYLOAD / 1024
        ),
        format!("and {},000 retained messages", MAX_RETAINED / 1000),
        format!("one and a half keep-alive periods; the bridge uses {keep_alive} s"),
    ];
    for fact in facts {
        assert!(page.contains(&fact), "the page no longer says: {fact}");
    }
}

/// The last will the bridge connects with is the one section 1 spells out: on `gateway/status`,
/// retained, QoS 1, the offline payload.
#[test]
fn the_last_will_is_the_documented_one() {
    let target = crate::tls::Target {
        host: "localhost".into(),
        port: 1883,
        tls: None,
    };
    // Built, never polled: nothing is dialed.
    let (_client, connection) = crate::link::client(&target, None, "tower-gateway-0x00000001".into(), P);
    let will = connection
        .eventloop
        .mqtt_options
        .last_will()
        .expect("the bridge connects with a last will");
    let sent: Value = serde_json::from_slice(&will.message).expect("JSON");
    assert_eq!(sent, payload::Status::offline());

    let page = unwrapped(DOC);
    let paragraph = page
        .split_once("**Last will.**")
        .and_then(|(_, rest)| rest.split_once("**Another gateway on the same broker.**"))
        .expect("the last will paragraph")
        .0;
    let spans = code_spans(paragraph);
    assert_eq!(
        format!("{P}{}", spans[0]),
        will.topic,
        "the topic the paragraph names first"
    );
    assert!(paragraph.contains("retained, QoS 1, payload"), "{paragraph}");
    assert!(will.retain);
    assert_eq!(will.qos, rumqttc::QoS::AtLeastOnce);
    let payloads: Vec<Value> = spans
        .into_iter()
        .filter(|s| s.starts_with('{'))
        .map(|s| serde_json::from_str(s).expect("JSON"))
        .collect();
    assert_eq!(payloads, [sent]);
    // The topic table marks the row, and it is a retained one.
    let row = table(section("2. Topics"), "Topic")
        .rows
        .into_iter()
        .find(|r| r[1].contains("last will"))
        .expect("the row with the last will");
    assert_eq!(code_spans(&row[0])[0], "gateway/status");
    assert_eq!(row[2], "yes");
}

/// A bridge that stops for another one leaves what the paragraph after the last will says: the offline
/// status, and none of the other retained topics it published.
#[test]
fn a_clean_stop_leaves_what_is_documented() {
    let mut b = session();
    // The session ends by removing node A; node B, which paired, is still there.
    b.handle(Input::Stop(Leave::Nothing));
    let mut retained = std::collections::BTreeMap::new();
    for (topic, payload, _) in b.pubs.iter().filter(|(_, _, retain)| *retain) {
        retained.insert(topic.strip_prefix(P).expect("under the prefix"), payload);
    }
    assert!(retained.contains_key(format!("nodes/{}", topics::node_hex(B)).as_str()));
    assert!(retained.keys().any(|topic| topic.starts_with("tables/")));
    let left: Vec<(&str, Value)> = retained
        .into_iter()
        .filter(|(_, payload)| !payload.is_empty())
        .map(|(topic, payload)| (topic, serde_json::from_slice(payload).expect("JSON")))
        .collect();
    assert_eq!(left, [("gateway/status", payload::Status::offline())]);

    let page = unwrapped(DOC);
    let paragraph = page
        .split_once("**Another gateway on the same broker.**")
        .and_then(|(_, rest)| rest.split_once("**Schema version.**"))
        .expect("the paragraph")
        .0;
    let named: BTreeSet<&str> = code_spans(paragraph).into_iter().collect();
    for topic in [
        "gateway/status",
        "gateway/stats",
        "gateway/pairing",
        "nodes/{addr}",
        "tables/{fingerprint}",
    ] {
        assert!(named.contains(topic), "{topic} is not named: {paragraph}");
    }
}

/// The name rules of `node_rename` (also `node_add`'s): what its section refuses is refused, and the
/// longest name it allows is taken.
#[test]
fn the_name_rules_are_the_documented_ones() {
    let rename = |name: &str| -> Option<ErrorCode> {
        let mut b = Bridge::with_kitchen();
        // A second node, so a name can be taken.
        let listing = [
            node_entry_record(A, "kitchen", Class::Sleeping),
            node_entry_record(B, "hall", Class::Listening),
        ];
        let out = b.rpc("list", "node_list", &Value::Null);
        let (req_id, _) = out.iter().find_map(sent_op).unwrap();
        let out = reply_all(&mut b.e, req_id, &listing);
        b.settle(out);
        let params = json!({ "addr": topics::node_hex(A), "name": name });
        let out = b.rpc("n1", "node_rename", &params);
        match asks(&out) {
            Some(MgmtOp::NodeUpdate { addr: A, .. }) => None,
            other => {
                assert_eq!(other, None);
                Some(code_of(&b.response("n1")["error"]))
            }
        }
    };
    let longer = "x".repeat(MAX_NODE_NAME + 1);
    for name in ["", "  ", &longer, "bell\u{7}", "0x0000ab12", "hall", "Hall"] {
        assert_eq!(rename(name), Some(ErrorCode::BadArgument), "{name:?}");
    }
    for name in ["pantry", "  pantry ", "kitchen", &longer[1..]] {
        assert_eq!(rename(name), None, "{name:?}");
    }
}
