//! The engine without hardware or a broker: inputs in, outputs out. Here: the helpers of every test
//! module beside this one, and the tests of the whole (the links, the dongle, what comes in over MQTT).

use tower_host::session::Mismatch;
use tower_protocol::mgmt::{Band, MAX_NODE_NAME, MgmtResult, NodeEntry, Paired, QueueEntry, QueueId};
use tower_protocol::msg::{ShellResponse, ShellResult};
use tower_protocol::props::{self, Class};
use tower_protocol::radio::{self, NodeCmd, NodeMsg};
use tower_protocol::table::{self, NO_TABLE, Table};
use tower_protocol::{Msg, decode_msg};

use super::describing::{TABLE_RETRY_MAX_TICKS, TABLE_RETRY_TICKS, TABLE_SILENT_TICKS};
use super::mgmt::Push;
use super::mgmt::{MGMT_TIMEOUT_TICKS, PAIRING_PICKUP_TICKS};
use super::nodes::auto_name;
use super::queue::{Cmd, CmdKind, DEFAULT_QUEUE_TTL, TIME_TTL_S, WAITING_RETRY_TICKS};
use super::shell::{SHELL_REPLY_TIMEOUT_TICKS, SHELL_TTL_GRACE_TICKS};
use super::*;
use crate::api::Response;
use crate::api::request::PAIRING_SLACK_S;
use crate::payload::{Health, PairingState, QueueState, Queued};
use crate::tables;

mod chaos;
/// The MQTT contract: docs/cli/mqtt-api.md held against this engine, with the helpers below.
mod contract;
mod describing;
mod home_assistant;
mod lost;
mod mgmt;
mod nodes;
mod pairing;
mod queue;
mod rpc;
mod shell;
mod values;

/// The wall clock of the tests.
const NOW: Now = Now {
    unix: 1_798_761_600,
    utc_offset_min: 60,
};

fn engine() -> Engine {
    Engine::new(
        "tower/".into(),
        "/dev/ttyTEST".into(),
        tower_host::mgmt::DeviceInfoOwned {
            role: DeviceRole::Gateway {
                capacity: 32,
                nodes: 0,
            },
            addr: 0x0000_0001,
            band: Band::Eu868,
            channel: 0,
            firmware_name: "radio_gateway".into(),
            firmware_version: "1.2.0".into(),
        },
        NOW,
    )
}

/// Decode the MgmtRequest inside an Output::SerialSend.
fn sent_op(out: &Output) -> Option<(u16, MgmtOp<'static>)> {
    let Output::SerialSend(frame) = out else {
        return None;
    };
    let mut dec = tower_protocol::FrameDecoder::new();
    let inner: Vec<u8> = frame.iter().find_map(|&b| dec.push(b).map(|s| s.to_vec()))?;
    // What a test is over the process forgets: a request may borrow from its frame for good.
    match decode_msg(inner.leak()).ok()?.1 {
        Msg::MgmtRequest(req) => Some((req.req_id, req.op)),
        _ => None,
    }
}

fn publishes<'a>(out: &'a [Output], topic: &str) -> Vec<&'a [u8]> {
    out.iter()
        .filter_map(|o| match o {
            Output::Publish {
                topic: t, payload, ..
            } if t == topic => Some(payload.as_slice()),
            _ => None,
        })
        .collect()
}

/// Answer a request with `result` and its one record (none: empty `data`).
fn reply(e: &mut Engine, req_id: u16, result: MgmtResult, data: &[u8]) -> Vec<Output> {
    e.handle(Input::SerialFrame(SerialMsg::Mgmt {
        req_id,
        chunk: 0,
        end: Some(result),
        data: data.to_vec(),
    }))
}

/// Answer a listing as the dongle does: a frame per record, the last one with the result.
fn reply_all(e: &mut Engine, req_id: u16, records: &[Vec<u8>]) -> Vec<Output> {
    let Some((last, before)) = records.split_last() else {
        return reply(e, req_id, MgmtResult::Ok, &[]);
    };
    let mut out = Vec::new();
    for (chunk, record) in before.iter().enumerate() {
        out.extend(e.handle(Input::SerialFrame(SerialMsg::Mgmt {
            req_id,
            chunk: chunk as u16,
            end: None,
            data: record.clone(),
        })));
    }
    out.extend(e.handle(Input::SerialFrame(SerialMsg::Mgmt {
        req_id,
        chunk: before.len() as u16,
        end: Some(MgmtResult::Ok),
        data: last.clone(),
    })));
    out
}

/// The requests waiting for the dongle's request slot, decoded, oldest first.
fn queued_ops(e: &Engine) -> Vec<MgmtOp<'static>> {
    e.pending_mgmt
        .iter()
        .filter_map(|p| p.frame.clone())
        .filter_map(|f| sent_op(&Output::SerialSend(f)))
        .map(|(_, op)| op)
        .collect()
}

fn node_entry_record(id: u32, name: &str, class: Class) -> Vec<u8> {
    stored_record(id, name, class, NO_TABLE)
}

/// The fingerprint of a standard app's table, by its kind or its firmware name; of any other app
/// `NO_TABLE`.
fn table_of(app: &str) -> u32 {
    let kind = app.strip_prefix("radio_").unwrap_or(app);
    Table::standard_named(kind).map_or(NO_TABLE, |t| t.fingerprint)
}

/// What every value of the standard app `app` carries of its table.
fn mark_of(app: &str) -> u16 {
    table::table_mark(table_of(app))
}

fn report(table_mark: u16, values: heapless::Vec<(u8, i32), { radio::MAX_REPORT }>) -> NodeMsg<'static> {
    NodeMsg::Report { table_mark, values }
}

/// A registry row with the table's fingerprint that an earlier bridge stored.
fn stored_record(id: u32, name: &str, class: Class, table: u32) -> Vec<u8> {
    postcard::to_stdvec(&NodeEntry {
        addr: id,
        name,
        class,
        table,
        seen_s_ago: Some(3),
        rssi: Some(-60),
        uplinks: 5,
        queued: 0,
        renewing: false,
    })
    .unwrap()
}

/// Install one node into the engine mirror via a NodeList round-trip, then answer the
/// startup queue sync (sent once the NodeList answer frees the request slot) with an empty
/// queue and the request to close a pairing window, so the slot is free for the test's own requests.
fn with_node(e: &mut Engine, id: u32, name: &str, class: Class) {
    let start = e.start();
    let (req_id, op) = start.iter().find_map(sent_op).expect("start issues NodeList");
    assert!(matches!(op, MgmtOp::NodeList { .. }));
    let out = reply(e, req_id, MgmtResult::Ok, &node_entry_record(id, name, class));
    assert!(!publishes(&out, &format!("tower/nodes/{}", topics::node_hex(id))).is_empty());
    let (sync, op) = out.iter().find_map(sent_op).expect("then the queue sync");
    assert!(matches!(op, MgmtOp::QueueList { .. }), "{op:?}");
    let out = reply(e, sync, MgmtResult::Ok, &[]);
    let (close, op) = out.iter().find_map(sent_op).expect("then the pairing window");
    assert!(matches!(op, MgmtOp::PairingCancel), "{op:?}");
    let _ = reply(e, close, MgmtResult::Ok, &[]);
}

/// An uplink carrying `msg` from `src`.
fn msg_uplink(src: u32, counter: u32, msg: &NodeMsg<'_>) -> Input {
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_msg(msg, &mut env).unwrap();
    Input::SerialFrame(SerialMsg::Uplink(Uplink {
        node_addr: src,
        counter,
        rssi: -67,
        lqi: 30,
        data: env[..n].to_vec(),
    }))
}

/// Answer every management request in flight (and those it releases) with an OK, so
/// the dongle's one-deep inbox is free for the next one.
fn drain(e: &mut Engine, mut out: Vec<Output>) {
    for _ in 0..16 {
        let sent: Vec<(u16, MgmtOp<'static>)> = out.iter().filter_map(sent_op).collect();
        if sent.is_empty() {
            return;
        }
        out = Vec::new();
        for (id, op) in sent {
            // A listing answers with the mirror as it stands (an empty one would remove the
            // nodes).
            let records = match op {
                MgmtOp::NodeList => registry_of(e),
                MgmtOp::QueuePush { .. } => vec![postcard::to_stdvec(&QueueId { item: 1000 + id }).unwrap()],
                _ => Vec::new(),
            };
            out.extend(reply_all(e, id, &records));
        }
    }
}

/// The registry as the engine mirrors it, a record per node: what a `NodeList` lists.
fn registry_of(e: &Engine) -> Vec<Vec<u8>> {
    e.nodes
        .iter()
        .map(|n| stored_record(n.entry.addr, &n.entry.name, n.entry.class, n.entry.table))
        .collect()
}

/// A registered node whose kind the bridge knows (its `NodeInfo` seen), with the requests
/// that triggered answered.
fn with_kind(e: &mut Engine, id: u32, fw: &str) {
    with_node(e, id, "kitchen", Class::Listening);
    let out = e.handle(info_uplink(id, 1, fw));
    drain(e, out);
}

/// Every request the engine issued: sent now (in `out`) or waiting for the request slot.
fn all_ops(e: &Engine, out: &[Output]) -> Vec<MgmtOp<'static>> {
    out.iter()
        .filter_map(sent_op)
        .map(|(_, op)| op)
        .chain(queued_ops(e))
        .collect()
}

/// `QueuePush` ops one call issued: sent at once (in `out`), or newly waiting for the
/// dongle's one-deep inbox (`waiting` is the count before the call, updated).
fn pushes(e: &Engine, out: &[Output], waiting: &mut usize) -> usize {
    let now = queued_ops(e)
        .iter()
        .filter(|op| matches!(op, MgmtOp::QueuePush { .. }))
        .count();
    let sent = out
        .iter()
        .filter_map(sent_op)
        .filter(|(_, op)| matches!(op, MgmtOp::QueuePush { .. }))
        .count();
    let new = sent + now.saturating_sub(*waiting);
    *waiting = now;
    new
}

/// The `QueuePush` ops in `out` (sent now), as `(req_id, op)`.
fn sent_pushes(out: &[Output]) -> Vec<(u16, MgmtOp<'static>)> {
    out.iter()
        .filter_map(sent_op)
        .filter(|(_, op)| matches!(op, MgmtOp::QueuePush { .. }))
        .collect()
}

fn logged(out: &[Output], needle: &str) -> bool {
    out.iter()
        .any(|o| matches!(o, Output::Event(Event::Log(l)) if l.contains(needle)))
}

fn mqtt_in(topic: &str, payload: &[u8]) -> Input {
    Input::MqttIn {
        topic: topic.into(),
        payload: payload.to_vec(),
        retain: false,
    }
}

fn logs(out: &[Output]) -> Vec<&str> {
    out.iter()
        .filter_map(|o| match o {
            Output::Event(Event::Log(l)) => Some(l.as_str()),
            _ => None,
        })
        .collect()
}

/// A command as the tests name it: `strip = true`, `Describe`.
fn label(cmd: &Cmd) -> String {
    match &cmd.kind {
        CmdKind::Set(set) => format!("{} = {}", set.prop, payload::value_text(&set.value)),
        kind => format!("{kind:?}"),
    }
}

/// Whether `op` names a node `name`.
fn names(op: &MgmtOp<'_>, name: &str) -> bool {
    matches!(op, MgmtOp::NodeUpdate { name: Some(n), .. } if *n == name)
}

/// Whether `op` drops `item` from the gateway's queue.
fn drops(op: &MgmtOp<'_>, item: u16) -> bool {
    matches!(op, MgmtOp::QueueDrop { item: Some(i), .. } if *i == item)
}

/// Why not, as a program reads it.
fn code(error: &Option<Error>) -> Option<ErrorCode> {
    error.as_ref().map(|e| e.code)
}

/// What became of the sets, as the log tells it.
fn sets(out: &[Output]) -> Vec<String> {
    out.iter()
        .filter_map(|o| match o {
            Output::Event(Event::Set(news)) => Some(news.to_string()),
            _ => None,
        })
        .collect()
}

/// The node's queue, as the last message in `out` lists it.
fn queue_told(out: &[Output]) -> Vec<Queued> {
    let told = publishes(out, "tower/nodes/0x0000ab12/queue");
    serde_json::from_slice(told.last().expect("the queue is published")).unwrap()
}

fn rpc_rsp(out: &[Output], id: &str) -> Response {
    let raw = publishes(out, &format!("tower/gateway/rsp/{id}"));
    assert_eq!(raw.len(), 1, "one response for {id}");
    serde_json::from_slice(raw[0]).unwrap()
}

/// Deliver one `NodeMsg::Shell` reply chunk from `src` as an uplink.
fn shell_chunk_uplink(
    e: &mut Engine,
    src: u32,
    cmd_id: u16,
    chunk: u16,
    last: bool,
    text: &str,
) -> Vec<Output> {
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_msg(
        &NodeMsg::Shell(ShellResponse {
            cmd_id,
            chunk,
            end: last.then_some(ShellResult::Ok),
            text,
        }),
        &mut env,
    )
    .unwrap();
    e.handle(Input::SerialFrame(SerialMsg::Uplink(Uplink {
        node_addr: src,
        counter: chunk as u32,
        rssi: -60,
        lqi: 30,
        data: env[..n].to_vec(),
    })))
}

/// The last `ShellRsp` published to any `.../shell/rsp` topic in `out`.
fn last_shell_rsp(out: &[Output]) -> payload::ShellRsp {
    let raw = out
        .iter()
        .rev()
        .find_map(|o| match o {
            Output::Publish { topic, payload, .. } if topic.ends_with("/shell/rsp") => Some(payload.clone()),
            _ => None,
        })
        .expect("a shell/rsp publish");
    serde_json::from_slice(&raw).unwrap()
}

/// Install a node and queue one shell command against it; returns the queue `item`.
fn queue_shell(e: &mut Engine, id: u32, item: u16, rpc: &str, line: &str) {
    with_node(e, id, "kitchen", Class::Sleeping);
    let req = format!(r#"{{"id":"{rpc}","line":"{line}"}}"#);
    let out = e.handle(Input::MqttIn {
        topic: format!("tower/nodes/{}/shell/req", topics::node_hex(id)),
        payload: req.into_bytes(),
        retain: false,
    });
    let (req_id, op) = out.iter().find_map(sent_op).expect("QueuePush goes out");
    assert!(matches!(op, MgmtOp::QueuePush { .. }), "{op:?}");
    let qid = postcard::to_stdvec(&QueueId { item }).unwrap();
    let _ = reply(e, req_id, MgmtResult::Ok, &qid);
}

/// Whether `out`, or the requests waiting for the dongle's slot, carry a `QueueDrop`.
fn drops_queued(e: &Engine, out: &[Output]) -> Vec<MgmtOp<'static>> {
    out.iter()
        .filter_map(sent_op)
        .map(|(_, op)| op)
        .chain(queued_ops(e))
        .filter(|op| matches!(op, MgmtOp::QueueDrop { .. }))
        .collect()
}

/// Open an OTA window of `window` s over MQTT (RPC id `u-ota`); the PairingOpen's req_id.
fn open_ota(e: &mut Engine, window: u16) -> u16 {
    let cmd = format!(r#"{{"id":"u-ota","op":"pairing_open","params":{{"window":{window}}}}}"#);
    let out = e.handle(mqtt_in("tower/gateway/cmd", cmd.as_bytes()));
    let (req_id, op) = out.iter().find_map(sent_op).expect("PairingOpen issued");
    assert!(matches!(op, MgmtOp::PairingOpen { .. }), "{op:?}");
    req_id
}

/// A `NodeInfo` heartbeat from `src`, running firmware `fw`, as an uplink.
fn info_uplink(src: u32, counter: u32, fw: &str) -> Input {
    info_naming(src, counter, fw, table_of(fw))
}

/// The same with the table it names.
fn info_naming(src: u32, counter: u32, fw: &str, table: u32) -> Input {
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_msg(
        &NodeMsg::Info(radio::NodeInfo {
            firmware_name: fw,
            firmware_version: "v0.1.0",
            session_id: 1,
            table,
            class: Class::Sleeping,
            wants_time: false,
        }),
        &mut env,
    )
    .unwrap();
    Input::SerialFrame(SerialMsg::Uplink(Uplink {
        node_addr: src,
        counter,
        rssi: -60,
        lqi: 30,
        data: env[..n].to_vec(),
    }))
}

/// One chunk of a successful management answer.
fn mgmt_chunk(req_id: u16, chunk: u16, last: bool, data: &[u8]) -> Input {
    Input::SerialFrame(SerialMsg::Mgmt {
        req_id,
        chunk,
        end: last.then_some(MgmtResult::Ok),
        data: data.to_vec(),
    })
}

/// Answer every request the engine sends, in order, as the device would: a `NodeList` with
/// `registry`, anything else with an empty success. Bounded, so a request loop fails the test.
fn answer_all(e: &mut Engine, registry: &[Vec<u8>]) {
    for _ in 0..16 {
        let Some(p) = e.pending_mgmt.iter().find(|p| p.frame.is_none()) else {
            return;
        };
        let (req_id, list) = (p.req_id, matches!(p.op, OpKind::NodeList));
        let _ = reply_all(e, req_id, if list { registry } else { &[] });
    }
    panic!("the engine kept sending requests: {:?}", queued_ops(e));
}

#[test]
fn the_ids_start_at_random() {
    // Cross-restart dedup fix: production stamps a random 32-bit epoch on every
    // downlink shell command, so a fresh host reusing low cmd_ids is not mistaken
    // for a re-delivery the node already ran, and starts its cmd_ids at a random
    // point, so a late reply to the previous process's #1 isn't credited to ours. Its
    // requests to the gateway likewise.
    let mut e = engine();
    assert_eq!(e.shell_epoch, 0, "tests keep the deterministic epoch");
    assert_eq!(e.next_cmd, 1, "tests keep the deterministic first cmd_id");
    assert_eq!(e.next_req, 1, "tests keep the deterministic first req_id");
    let (mut epoch_moved, mut cmd_moved, mut req_moved) = (false, false, false);
    for _ in 0..4 {
        e.randomize_ids();
        epoch_moved |= e.shell_epoch != 0;
        cmd_moved |= e.next_cmd != 1;
        req_moved |= e.next_req != 1;
        assert!(e.next_cmd != 0 && e.next_req != 0, "0 is never used");
    }
    assert!(epoch_moved, "a random epoch should differ from 0");
    assert!(cmd_moved, "a random first cmd_id should differ from 1");
    assert!(req_moved, "a random first req_id should differ from 1");
}

#[test]
fn a_dongle_back_on_another_port_is_named_there() {
    let mut e = engine();
    let _ = e.handle(Input::SerialDown { error: "gone".into() });
    let out = e.handle(Input::SerialMoved {
        port: "/dev/ttyTEST2".into(),
    });
    assert!(
        out.contains(&Output::Event(Event::SerialPort("/dev/ttyTEST2".into()))),
        "{out:?}"
    );
    assert!(
        out.iter().any(|o| matches!(o, Output::Event(Event::Log(l))
            if l.contains("/dev/ttyTEST2") && l.contains("/dev/ttyTEST"))),
        "{out:?}"
    );
    let out = e.handle(Input::SerialUp);
    let status: serde_json::Value =
        serde_json::from_slice(publishes(&out, "tower/gateway/status")[0]).unwrap();
    assert_eq!(status["serial_port"], "/dev/ttyTEST2");
    assert_eq!(status["state"], "online");
}

#[test]
fn status_carries_the_firmware_version_from_describe() {
    // The startup Describe (`DeviceInfo.firmware_version`) seeds the version, so
    // the retained status (what `tower gateway status` prints) has it before, and without,
    // any boot Hello; the startup probe usually consumes that Hello anyway.
    let mut e = engine();
    let out = e.handle(Input::SerialUp);
    let raw = publishes(&out, &topics::gateway_status("tower/"));
    let st: payload::Status = serde_json::from_slice(raw[0]).unwrap();
    assert_eq!(st.firmware_version, "1.2.0");
    assert_eq!(st.session_id, None, "no Hello seen yet");
}

#[test]
fn a_dongle_from_another_checkout_is_logged_as_a_schema_mismatch() {
    // A mid-session reflash to a firmware from another checkout: the serial thread maps its
    // frames to `Foreign` (never decoded); the engine says so, naming the firmware.
    let mut e = engine();
    let out = e.handle(Input::SerialFrame(SerialMsg::Foreign(Mismatch {
        tag: 0xBEEF,
        device: Some("radio_gateway v0.0.9".into()),
    })));
    assert!(out.iter().any(|o| matches!(
        o,
        Output::Event(Event::Log(l)) if l.contains("SCHEMA MISMATCH")
            && l.contains("0xbeef")
            && l.contains("radio_gateway v0.0.9")
            && l.contains("same checkout")
    )));
}

#[test]
fn start_subscribes_and_lists() {
    let mut e = engine();
    let out = e.start();
    let subs: Vec<&String> = out
        .iter()
        .filter_map(|o| match o {
            Output::Subscribe(f) => Some(f),
            _ => None,
        })
        .collect();
    assert!(subs.iter().any(|f| *f == "tower/gateway/cmd"));
    assert!(subs.iter().any(|f| *f == "tower/nodes/+/shell/req"));
    assert!(out.iter().find_map(sent_op).is_some(), "a NodeList goes out");
}

#[test]
fn first_hello_after_attach_is_a_reboot() {
    // Reality: the boot Hello of the session we attached to is consumed by the startup
    // `describe` probe, so the engine starts with NO pinned session. The first Hello it
    // ever sees therefore already means "the dongle rebooted since attach"; the old
    // test hid the bug by injecting a pinning Hello first.
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 3, "u-2", "/x");
    let out = e.handle(Input::SerialFrame(SerialMsg::Hello {
        firmware_name: "radio_gateway".into(),
        firmware_version: "v0.1.0".into(),
        session_id: 8,
    }));
    let rsp = last_shell_rsp(&out);
    assert!(rsp.error.is_some(), "the lost queue item fails loudly");
    let ops: Vec<MgmtOp<'static>> = out.iter().filter_map(sent_op).map(|(_, op)| op).collect();
    assert!(ops.iter().any(|o| matches!(o, MgmtOp::Describe { .. })));
    assert!(
        queued_ops(&e)
            .iter()
            .any(|o| matches!(o, MgmtOp::NodeList { .. })),
        "next in line"
    );
    // The same session again (a console restart without a reboot) is benign…
    let out = e.handle(Input::SerialFrame(SerialMsg::Hello {
        firmware_name: "radio_gateway".into(),
        firmware_version: "v0.1.0".into(),
        session_id: 8,
    }));
    assert!(out.iter().find_map(sent_op).is_none(), "no resync");
    // …a new one is the next reboot.
    let out = e.handle(Input::SerialFrame(SerialMsg::Hello {
        firmware_name: "radio_gateway".into(),
        firmware_version: "v0.1.0".into(),
        session_id: 9,
    }));
    let ops = all_ops(&e, &out);
    assert!(
        ops.iter()
            .filter(|o| matches!(o, MgmtOp::Describe { .. }))
            .count()
            == 1
            && matches!(ops.last().unwrap(), MgmtOp::QueueList { .. }),
        "{ops:?}"
    );
}

#[test]
fn ambient_stat_publishes_and_feeds_the_graph() {
    let mut e = engine();
    let out = e.handle(Input::SerialFrame(SerialMsg::Gateway(
        GatewayEvent::ChannelRssi {
            channel: 0,
            rssi: -98,
        },
    )));
    assert!(!publishes(&out, "tower/radio/rssi").is_empty());
    assert!(out.iter().any(|o| matches!(
        o,
        Output::Event(Event::Radio(RadioSample::Ambient { rssi: -98, .. }))
    )));
}

#[test]
fn mqtt_reconnect_republishes_retained_world() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(Input::MqttUp);
    assert!(!publishes(&out, "tower/gateway/status").is_empty());
    assert!(!publishes(&out, "tower/nodes/0x0000ab12").is_empty());
    assert!(!publishes(&out, "tower/nodes/0x0000ab12/queue").is_empty());
    assert!(
        out.iter()
            .any(|o| matches!(o, Output::Subscribe(f) if f == "tower/gateway/cmd"))
    );
}

#[test]
fn retained_command_is_ignored_and_cleared() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    for topic in ["tower/gateway/cmd", "tower/nodes/0x0000ab12/shell/req"] {
        let out = e.handle(Input::MqttIn {
            topic: topic.into(),
            payload: br#"{"id":"u-r","op":"node_remove","line":"x","params":{"addr":"0x0000ab12"}}"#.to_vec(),
            retain: true,
        });
        assert!(
            out.iter().find_map(sent_op).is_none(),
            "a retained replay never runs"
        );
        assert!(
            out.iter().any(
                |o| matches!(o, Output::Publish { topic: t, payload, retain: true }
                if t == topic && payload.is_empty())
            ),
            "the stored copy is cleared on {topic}"
        );
    }
    // The clear echoing back (an empty live publish) is silently ignored.
    assert!(e.handle(mqtt_in("tower/gateway/cmd", b"")).is_empty());
}

#[test]
fn malformed_and_oversized_requests_are_refused() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let long = "x".repeat(payload::MAX_REQUEST_ID + 1);
    for id in ["a/b", "+", long.as_str()] {
        let rpc = format!(r#"{{"id":"{id}","op":"node_list"}}"#);
        let out = e.handle(mqtt_in("tower/gateway/cmd", rpc.as_bytes()));
        assert!(out.iter().find_map(sent_op).is_none(), "{id:?} must not run");
        assert!(
            !out.iter().any(|o| matches!(o, Output::Publish { .. })),
            "no response topic can be built from {id:?}"
        );
        let sh = format!(r#"{{"id":"{id}","line":"x"}}"#);
        let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/shell/req", sh.as_bytes()));
        assert!(out.iter().find_map(sent_op).is_none());
        assert!(!out.iter().any(|o| matches!(o, Output::Publish { .. })));
    }
    let big = format!(
        r#"{{"id":"u-big","op":"node_list","pad":"{}"}}"#,
        "y".repeat(5000)
    );
    let out = e.handle(mqtt_in("tower/gateway/cmd", big.as_bytes()));
    assert!(
        out.iter().find_map(sent_op).is_none(),
        "oversized command refused"
    );
    assert!(logs(&out).iter().any(|l| l.contains("oversized")));
}

#[test]
fn duplicate_request_id_runs_once() {
    // QoS-1 is at-least-once: a redelivered request must not run twice.
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let req = br#"{"id":"u-dup","line":"led on"}"#;
    let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/shell/req", req));
    assert!(out.iter().find_map(sent_op).is_some());
    let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/shell/req", req));
    assert!(out.iter().find_map(sent_op).is_none(), "redelivery dropped");
    assert!(logs(&out).iter().any(|l| l.contains("duplicate")));
}

#[test]
fn broker_errors_are_reported_even_before_the_first_connect() {
    let mut e = engine();
    let out = e.handle(Input::MqttDown {
        error: "connection refused: bad user name or password".into(),
    });
    assert!(logs(&out)[0].contains("cannot connect to the broker: connection refused"));
    let _ = e.handle(Input::MqttUp);
    let out = e.handle(Input::MqttDown { error: "eof".into() });
    assert!(logs(&out)[0].starts_with("mqtt lost"));
}
