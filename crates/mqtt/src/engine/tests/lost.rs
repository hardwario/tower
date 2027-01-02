//! What the bridge does when something is lost on the way: the gateway restarts with commands and
//! requests in it, an answer never comes, the broker forgets. (The MQTT link itself is tested in
//! `mqtt.rs`.)

use super::*;

const NODE: &str = "0x0000ab12";

fn set(e: &mut Engine, prop: &str, body: &str) -> Vec<Output> {
    e.handle(mqtt_in(
        &format!("tower/nodes/{NODE}/set/{prop}"),
        body.as_bytes(),
    ))
}

fn rpc(e: &mut Engine, body: &str) -> Vec<Output> {
    e.handle(mqtt_in("tower/gateway/cmd", body.as_bytes()))
}

fn qid(item: u16) -> Vec<u8> {
    postcard::to_stdvec(&QueueId { item }).unwrap()
}

/// A report of the relay's state.
fn relay_is(value: i32) -> NodeMsg<'static> {
    report(
        mark_of("actuator"),
        [(props::actuator::POWER_RELAY, value)].into_iter().collect(),
    )
}

/// The gateway starts again, as its `Hello` tells it.
fn restart(e: &mut Engine, session_id: u32) -> Vec<Output> {
    e.handle(Input::SerialFrame(SerialMsg::Hello {
        firmware_name: "radio_gateway".into(),
        firmware_version: "v0.1.0".into(),
        session_id,
    }))
}

/// Answer what the engine asks like a gateway that takes every command, numbering them from
/// `item`; the pushes it took, in order.
fn serve(e: &mut Engine, mut item: u16) -> Vec<String> {
    let mut pushed = Vec::new();
    for _ in 0..32 {
        let Some(p) = e.pending_mgmt.iter().find(|p| p.frame.is_none()) else {
            return pushed;
        };
        let req = p.req_id;
        let records = match &p.op {
            OpKind::QueuePush { push, .. } => {
                pushed.push(match push {
                    Push::Shell(_) => "shell".into(),
                    Push::Cmd(cmd) => label(cmd),
                });
                item += 1;
                vec![qid(item - 1)]
            }
            OpKind::NodeList => registry_of(e),
            _ => Vec::new(),
        };
        let _ = reply_all(e, req, &records);
    }
    panic!("the engine kept sending requests: {:?}", queued_ops(e));
}

/// The newer value reaches the node last, whatever happens to the older one on its way: refused for
/// lack of room, or its answer lost, it does not come back after the newer one was taken.
#[test]
fn an_older_set_never_overtakes_a_newer_one() {
    for lost in [false, true] {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_actuator");
        let out = set(&mut e, "strip-brightness", "10");
        let (older, _) = sent_pushes(&out)[0].clone();
        let out = set(&mut e, "strip-brightness", "90");
        assert!(
            sent_pushes(&out).is_empty(),
            "the gateway's inbox takes one request at a time"
        );
        // The older one fails, one way or the other, and the newer one goes out.
        let mut out = Vec::new();
        if lost {
            while sent_pushes(&out).is_empty() {
                out.extend(e.handle(Input::Tick));
            }
        } else {
            out = reply(&mut e, older, MgmtResult::Full, &[]);
        }
        let (newer, op) = sent_pushes(&out)[0].clone();
        let _ = reply(&mut e, newer, MgmtResult::Ok, &qid(1));
        assert_eq!(
            e.nodes[0].queue.queued[0].cmd.set(),
            Some(props::actuator::BRIGHTNESS),
            "{op:?}"
        );
        assert!(e.nodes[0].queue.waiting.is_empty(), "lost: {lost}");
        // Nothing follows it later.
        for _ in 0..=2 * WAITING_RETRY_TICKS {
            assert!(sent_pushes(&e.handle(Input::Tick)).is_empty());
        }
    }
}

/// A restarted gateway numbers its queue from the start: an item number kept from before would name
/// another command, and "a newer value replaces the queued one" would take that one back.
#[test]
fn a_restart_forgets_the_old_queue_numbers() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let out = set(&mut e, "strip", "on");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(1));
    assert_eq!(e.node_payloads()[0].queued, 1);

    let out = restart(&mut e, 8);
    let waits = "0x0000ab12: set strip = true: waits (the gateway restarted before it answered)";
    assert_eq!(sets(&out), [waits]);
    // The value to set goes to the gateway again, by itself.
    assert_eq!(serve(&mut e, 1), ["strip = true"]);
    assert_eq!(e.node_payloads()[0].queued, 1);

    // Another restart, and this time the user sets something else first, then the same again.
    let _ = restart(&mut e, 9);
    let _ = set(&mut e, "power-relay", "on");
    let _ = set(&mut e, "strip", "on");
    let pushed = serve(&mut e, 1);
    assert_eq!(pushed.len(), 2, "both, once each: {pushed:?}");
    let mut labels: Vec<String> = e.nodes[0].queue.queued.iter().map(|q| label(&q.cmd)).collect();
    labels.sort();
    assert_eq!(labels, ["power-relay = true", "strip = true"]);
}

/// The user replaced a set that was in the gateway's queue, and the gateway restarts before the
/// request that drops the older one goes out: it names item 1, which is another command by now.
#[test]
fn a_restart_ends_the_drops_of_old_items() {
    for by_rpc in [false, true] {
        let mut e = engine();
        with_kind(&mut e, 0xAB12, "radio_actuator");
        let out = set(&mut e, "strip-brightness", "97");
        let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(1));
        // The gateway's inbox is taken, so what follows waits here.
        let _ = rpc(&mut e, r#"{"id":"u-l","op":"node_list"}"#);
        let _ = set(&mut e, "power-relay", "on");
        if by_rpc {
            let _ = rpc(
                &mut e,
                r#"{"id":"u-d","op":"queue_drop","params":{"addr":"0x0000ab12","ref":1}}"#,
            );
        } else {
            let _ = set(&mut e, "strip-brightness", "87");
        }
        assert!(
            queued_ops(&e)
                .iter()
                .any(|op| matches!(op, MgmtOp::QueueDrop { .. }))
        );
        let out = restart(&mut e, 8);
        assert!(
            !queued_ops(&e)
                .iter()
                .any(|op| matches!(op, MgmtOp::QueueDrop { .. }))
        );
        if by_rpc {
            let why = code(&rpc_rsp(&out, "u-d").error);
            assert_eq!(why, Some(ErrorCode::GatewayRestarted));
            assert_eq!(serve(&mut e, 1), ["power-relay = true"]);
        } else {
            assert_eq!(serve(&mut e, 1), ["power-relay = true", "strip-brightness = 87"]);
        }
    }
}

/// The sets keep their order over a restart, whether they were in the gateway's queue, on their way
/// to it or behind that.
#[test]
fn a_restart_keeps_the_order_of_the_sets() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let out = set(&mut e, "strip", "on");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(1));
    let _ = set(&mut e, "strip-effect", "fire");
    let _ = set(&mut e, "power-relay", "on");
    let _ = restart(&mut e, 8);
    assert_eq!(
        serve(&mut e, 1),
        ["strip = true", "strip-effect = fire", "power-relay = true"]
    );
}

/// A dongle plugged out and in has lost its queue, and its `Hello` came before the port was open
/// again: the listing that lacks a set is all there is to see of it.
#[test]
fn a_replugged_gateway_gets_the_sets_again() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let out = set(&mut e, "strip", "on");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(1));
    let _ = e.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    let _ = e.handle(Input::SerialUp);
    assert_eq!(serve(&mut e, 1), ["strip = true"]);
    // A listing at any other time: the node has taken it, and only the report of that was lost.
    e.sync_queue(&mut Vec::new());
    assert_eq!(serve(&mut e, 1), Vec::<String>::new());
    assert!(e.nodes[0].queue.queued.is_empty());
}

/// What the gateway was asked and had not answered fails with its restart, at once: a caller does
/// not wait for its timeout, and a set goes again.
#[test]
fn a_restart_ends_the_requests_the_gateway_had_taken() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let _ = rpc(
        &mut e,
        r#"{"id":"u-k","op":"node_key_renew","params":{"addr":"0x0000ab12"}}"#,
    );
    let _ = set(&mut e, "power-relay", "on"); // behind it
    let out = restart(&mut e, 8);
    let rsp = rpc_rsp(&out, "u-k");
    assert_eq!(
        (rsp.ok, code(&rsp.error)),
        (false, Some(ErrorCode::GatewayRestarted))
    );
    assert_eq!(
        serve(&mut e, 1),
        ["power-relay = true"],
        "one not yet sent goes to it as it is now"
    );

    // A set that it had taken and not answered goes again too.
    let out = set(&mut e, "strip", "on");
    assert_eq!(sent_pushes(&out).len(), 1);
    let _ = restart(&mut e, 9);
    assert_eq!(serve(&mut e, 1), ["power-relay = true", "strip = true"]);
}

/// The pairing window dies with the gateway: it shows as closed, its caller hears of it, and a new
/// one opens at once (it was refused for the rest of the window, up to ten minutes).
#[test]
fn a_restart_closes_the_pairing_window() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let _ = open_ota(&mut e, 600);
    let out = restart(&mut e, 8);
    assert!(!rpc_rsp(&out, "u-ota").ok);
    let raw = publishes(&out, "tower/gateway/pairing");
    let p: payload::Pairing = serde_json::from_slice(raw.last().unwrap()).unwrap();
    assert_eq!(p.state, PairingState::Idle);
    let _ = serve(&mut e, 1);
    let out = rpc(
        &mut e,
        r#"{"id":"u-new","op":"pairing_open","params":{"window":60}}"#,
    );
    assert!(
        out.iter()
            .filter_map(sent_op)
            .any(|(_, op)| matches!(op, MgmtOp::PairingOpen { .. }))
    );
}

/// `queue_drop` without a `ref` takes back everything not yet delivered: also the sets that wait in
/// the bridge, and one the gateway was just asked to queue.
#[test]
fn a_dropped_queue_leaves_nothing_behind() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    for (item, prop) in [(1, "power-relay"), (2, "strip")] {
        let out = set(&mut e, prop, "on");
        let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(item));
    }
    let out = set(&mut e, "strip-brightness", "40");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Full, &[]);
    assert_eq!(e.nodes[0].queue.waiting.len(), 1);

    let _ = rpc(
        &mut e,
        r#"{"id":"u-d","op":"queue_drop","params":{"addr":"0x0000ab12"}}"#,
    );
    let queue = &e.nodes[0].queue;
    assert!(queue.waiting.is_empty() && queue.queued.is_empty());
    assert_eq!(serve(&mut e, 3), Vec::<String>::new());
    for _ in 0..=2 * WAITING_RETRY_TICKS {
        assert!(
            sent_pushes(&e.handle(Input::Tick)).is_empty(),
            "nothing runs later"
        );
    }

    // One on its way to the gateway: taken back as soon as its number is known.
    let out = set(&mut e, "strip-speed", "200");
    let (req, _) = sent_pushes(&out)[0].clone();
    let _ = rpc(
        &mut e,
        r#"{"id":"u-e","op":"queue_drop","params":{"addr":"0x0000ab12"}}"#,
    );
    let out = reply(&mut e, req, MgmtResult::Ok, &qid(9));
    assert!(e.nodes[0].queue.queued.is_empty());
    let ops = all_ops(&e, &out);
    assert!(ops.iter().any(|op| drops(op, 9)), "{ops:?}");
}

/// A set that only waits in the bridge is dropped too: the gateway has nothing queued and says so,
/// which is no error, as of a queue that was empty all along; the node's `queued` is right at once.
#[test]
fn dropping_a_queue_the_gateway_has_nothing_of_is_no_error() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let queued = |out: &[Output]| {
        let raw = publishes(out, "tower/nodes/0x0000ab12");
        raw.last()
            .map(|raw| serde_json::from_slice::<payload::Node>(raw).unwrap().queued)
    };
    for waits in [true, false] {
        if waits {
            let out = set(&mut e, "strip-brightness", "40");
            let out = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Full, &[]);
            assert_eq!(queued(&out), Some(1));
        }
        let id = format!("u-{waits}");
        let drop = format!(r#"{{"id":"{id}","op":"queue_drop","params":{{"addr":"{NODE}"}}}}"#);
        let out = rpc(&mut e, &drop);
        assert_eq!(queued(&out), waits.then_some(0));
        let (req, _) = out.iter().find_map(sent_op).unwrap();
        let out = reply(&mut e, req, MgmtResult::NotFound, &[]);
        assert!(rpc_rsp(&out, &id).ok);
        let _ = serve(&mut e, 1);
    }
}

/// A queue is dropped while the gateway is unplugged: what waits goes at once, and what the gateway
/// holds of it when it comes back. An item that nobody knows is not found.
#[test]
fn a_queue_is_dropped_while_the_gateway_is_away() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let _ = set(&mut e, "power-relay", "on");
    let _ = serve(&mut e, 7);
    let _ = e.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    let drop = |id: &str, item: &str| {
        format!(r#"{{"id":"{id}","op":"queue_drop","params":{{"addr":"{NODE}"{item}}}}}"#)
    };
    let out = rpc(&mut e, &drop("u-none", r#","ref":9"#));
    assert_eq!(code(&rpc_rsp(&out, "u-none").error), Some(ErrorCode::NotFound));
    assert_eq!(e.node_payloads()[0].queued, 1);
    let out = rpc(&mut e, &drop("u-all", ""));
    assert!(rpc_rsp(&out, "u-all").ok);
    assert_eq!(e.node_payloads()[0].queued, 0);

    let held = postcard::to_stdvec(&QueueEntry {
        node_addr: 0xAB12,
        item: 7,
        age_s: 100,
        ttl_s: 3600,
        data: &[1, 2, 3],
    })
    .unwrap();
    let out = e.handle(Input::SerialUp);
    let mut dropped = drops_queued(&e, &out);
    for _ in 0..8 {
        let Some(p) = e.pending_mgmt.iter().find(|p| p.frame.is_none()) else {
            break;
        };
        let (req, records) = match &p.op {
            OpKind::QueueSync => (p.req_id, vec![held.clone()]),
            OpKind::NodeList => (p.req_id, registry_of(&e)),
            _ => (p.req_id, Vec::new()),
        };
        let out = reply_all(&mut e, req, &records);
        dropped.extend(drops_queued(&e, &out));
    }
    assert!(dropped.iter().any(|op| drops(op, 7)), "{dropped:?}");
}

/// A command the node takes while the drop is on its way: it is not in the queue any more, and the
/// node's `queued` says so.
#[test]
fn a_command_taken_during_the_drop_is_not_counted() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let out = set(&mut e, "strip", "on");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(1));
    let out = rpc(
        &mut e,
        r#"{"id":"u-d","op":"queue_drop","params":{"addr":"0x0000ab12","ref":1}}"#,
    );
    let (req, _) = out.iter().find_map(sent_op).unwrap();
    let _ = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 1,
        outcome: TxOutcome::Delivered,
        ack_rssi: None,
    })));
    let out = reply(&mut e, req, MgmtResult::NotFound, &[]);
    assert!(!rpc_rsp(&out, "u-d").ok, "too late to drop it");
    let _ = serve(&mut e, 2);
    assert_eq!(e.node_payloads()[0].queued, 0);
}

/// A shell line on its way to the gateway when the whole queue is dropped goes with it, and whoever
/// sent it hears that.
#[test]
fn a_dropped_queue_ends_the_shell_line_on_its_way() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let out = e.handle(mqtt_in(
        "tower/nodes/0x0000ab12/shell/req",
        br#"{"id":"s-1","line":"help"}"#,
    ));
    let (push, _) = sent_pushes(&out)[0].clone();
    let _ = rpc(
        &mut e,
        r#"{"id":"u-d","op":"queue_drop","params":{"addr":"0x0000ab12"}}"#,
    );
    let out = reply(&mut e, push, MgmtResult::Ok, &qid(1));
    let (drop, op) = out.iter().find_map(sent_op).unwrap();
    assert!(matches!(op, MgmtOp::QueueDrop { .. }), "{op:?}");
    let out = reply(&mut e, drop, MgmtResult::Ok, &[]);
    assert_eq!(code(&last_shell_rsp(&out).error), Some(ErrorCode::Dequeued));
    assert!(e.nodes[0].shell.is_empty());
}

/// `queue_drop` with a `ref` takes back that one command: a gateway that restarts gets the others again,
/// and not it.
#[test]
fn a_dropped_command_does_not_come_back_with_a_restart() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    for (item, prop) in [(1, "power-relay"), (2, "strip")] {
        let out = set(&mut e, prop, "on");
        let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(item));
    }
    let _ = rpc(
        &mut e,
        r#"{"id":"u-d","op":"queue_drop","params":{"addr":"0x0000ab12","ref":1}}"#,
    );
    let _ = serve(&mut e, 3);
    let _ = restart(&mut e, 8);
    assert_eq!(serve(&mut e, 1), ["strip = true"]);
}

/// A `node_remove` whose answer was lost, sent again: the gateway does not know the node any more,
/// and this side learns that from it.
#[test]
fn a_node_the_gateway_does_not_know_is_looked_up() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let out = rpc(
        &mut e,
        r#"{"id":"u-r","op":"node_remove","params":{"addr":"0x0000ab12"}}"#,
    );
    let (req, _) = out.iter().find_map(sent_op).unwrap();
    let out = reply(&mut e, req, MgmtResult::NotFound, &[]);
    assert_eq!(code(&rpc_rsp(&out, "u-r").error), Some(ErrorCode::UnknownNode));
    let (list, op) = out.iter().find_map(sent_op).unwrap();
    assert!(matches!(op, MgmtOp::NodeList), "{op:?}");
    let _ = reply(&mut e, list, MgmtResult::Ok, &[]);
    assert!(e.nodes.is_empty());
}

/// A node paired over the air again (it was reset, and its counter starts over) is heard at once,
/// although this side still had it from before.
#[test]
fn a_node_paired_again_starts_a_new_count() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let report = |n| msg_uplink(0xAB12, n, &relay_is(1));
    let out = e.handle(report(5000));
    drain(&mut e, out);
    let window = open_ota(&mut e, 60);
    let joined = postcard::to_stdvec(&Paired { addr: 0xAB12 }).unwrap();
    let out = reply(&mut e, window, MgmtResult::Ok, &joined);
    drain(&mut e, out);
    let out = e.handle(report(3));
    assert!(!logged(&out, "already published"), "{out:?}");
}

/// A node is asked to describe itself until the request is really on its way: one refused while the
/// serial link is down does not count as asked.
#[test]
fn a_describe_that_could_not_go_out_is_asked_again() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let _ = e.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    let out = set(&mut e, "power-relay", "on");
    assert!(sets(&out)[0].contains("it cannot be asked now"), "{out:?}");
    let out = e.handle(Input::SerialUp);
    drain(&mut e, out);
    let out = set(&mut e, "power-relay", "on");
    assert!(
        sets(&out)[0].contains("it has been asked to describe itself"),
        "{out:?}"
    );
    assert_eq!(sent_pushes(&out).len(), 1, "the Describe");
}

/// Every value goes to the broker again when the link comes back: one that restarted without a disk
/// has none, and the value published while the link was breaking may not have arrived.
#[test]
fn a_new_broker_link_gets_every_value() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let _ = e.handle(msg_uplink(0xAB12, 10, &relay_is(0)));
    let _ = e.handle(msg_uplink(0xAB12, 11, &relay_is(1)));
    let _ = e.handle(Input::MqttDown {
        error: "broker gone".into(),
    });
    let out = e.handle(Input::MqttUp);
    let raw = publishes(&out, "tower/nodes/0x0000ab12/state/power-relay");
    assert_eq!(raw.len(), 1, "once, the last one");
    let state: payload::State = serde_json::from_slice(raw[0]).unwrap();
    assert_eq!(state.value, true);
}

/// A node added again keeps its name when the caller says nothing of one, and the caller learns that
/// it replaced a key: undoing that would remove a node that was there before.
#[test]
fn a_node_added_again_keeps_its_name() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let add = |name: &str| {
        format!(
            r#"{{"id":"u-a","op":"node_add","params":{{"addr":"0x0000ab12","key":"00112233445566778899aabbccddeeff","tx_floor":0,"rx_floor":0{name}}}}}"#
        )
    };
    let out = rpc(&mut e, &add(""));
    let (req, op) = out.iter().find_map(sent_op).unwrap();
    assert!(matches!(op, MgmtOp::NodeAdd { name: "kitchen", .. }), "{op:?}");
    let out = reply(&mut e, req, MgmtResult::Ok, &[]);
    assert_eq!(rpc_rsp(&out, "u-a").result["replaced"], true);
    drain(&mut e, out);
    let out = rpc(&mut e, &add(r#","name":"hall""#).replace("u-a", "u-b"));
    let (_, op) = out.iter().find_map(sent_op).unwrap();
    assert!(matches!(op, MgmtOp::NodeAdd { name: "hall", .. }), "{op:?}");
}
