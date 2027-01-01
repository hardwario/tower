//! The commands on their way to the nodes: sets, the time, and the gateway's queue they share with the shell.

use super::*;

#[test]
fn a_queue_resync_keeps_the_taf_commands_waiting_for_a_sleeping_node() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_thermostat");
    let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/set/setpoint", b"21.5"));
    let (req, op) = out.iter().find_map(sent_op).expect("the set is queued");
    assert!(matches!(op, MgmtOp::QueuePush { .. }), "{op:?}");
    let qid = postcard::to_stdvec(&QueueId { item: 7 }).unwrap();
    let out = reply(&mut e, req, MgmtResult::Ok, &qid);
    drain(&mut e, out);
    // A resync (a serial blip, a management timeout) lists it with a leftover (item 9).
    let mut out = Vec::new();
    e.reconcile_queue(&[(0xAB12, 7), (0xAB12, 9)], &mut out);
    let ops = all_ops(&e, &out);
    assert!(ops.iter().any(|o| drops(o, 9)), "{ops:?}");
    assert!(!ops.iter().any(|o| drops(o, 7)), "the set stays queued: {ops:?}");
    // Delivered: no longer tracked, so a later listing holding item 7 means a leftover.
    let _ = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 7,
        outcome: TxOutcome::Delivered,
        ack_rssi: None,
    })));
    assert!(e.nodes[0].queue.queued.is_empty());
}

#[test]
fn a_time_sync_lapses_soon_and_replaces_one_still_queued() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_thermostat");
    let mut out = Vec::new();
    e.queue_time(&mut out, 0xAB12);
    let (req, op) = out.iter().find_map(sent_op).expect("the time is queued");
    assert!(
        matches!(
            op,
            MgmtOp::QueuePush {
                ttl_s: TIME_TTL_S,
                ..
            }
        ),
        "{op:?}"
    );
    let qid = postcard::to_stdvec(&QueueId { item: 11 }).unwrap();
    let out = reply(&mut e, req, MgmtResult::Ok, &qid);
    drain(&mut e, out);
    // The node asked again (another `NodeInfo`) before the first was delivered.
    let mut out = Vec::new();
    e.queue_time(&mut out, 0xAB12);
    let ops = all_ops(&e, &out);
    assert!(
        ops.iter().any(|o| drops(o, 11)),
        "the older time is dropped: {ops:?}"
    );
    assert_eq!(
        ops.iter()
            .filter(|o| matches!(o, MgmtOp::QueuePush { .. }))
            .count(),
        1,
        "{ops:?}"
    );
}

/// The gateway holds two commands per node. A third `set` used to be dropped without a word
/// when the gateway refused it as full (after the bridge had logged it as queued): it waits
/// on the host now and follows when the node takes one of the queued ones.
#[test]
fn a_set_the_gateway_has_no_room_for_waits_and_follows() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let set = |e: &mut Engine, prop: &str, body: &str| {
        e.handle(mqtt_in(
            &format!("tower/nodes/0x0000ab12/set/{prop}"),
            body.as_bytes(),
        ))
    };
    let qid = |item: u16| postcard::to_stdvec(&QueueId { item }).unwrap();

    // Two sets fill the node's queue on the gateway.
    let out = set(&mut e, "power-relay", "on");
    let (req, _) = sent_pushes(&out)[0].clone();
    assert_eq!(sent_pushes(&out).len(), 1);
    let out = reply(&mut e, req, MgmtResult::Ok, &qid(1));
    assert_eq!(
        sets(&out),
        ["0x0000ab12: set power-relay = true: queued for the node"]
    );
    assert!(sent_pushes(&out).is_empty());
    let out = set(&mut e, "strip", "on");
    let (req, _) = sent_pushes(&out)[0].clone();
    let _ = reply(&mut e, req, MgmtResult::Ok, &qid(2));

    // The third is refused as full: it waits, and the log says so.
    let out = set(&mut e, "strip-brightness", "40");
    let (req, _) = sent_pushes(&out)[0].clone();
    let out = reply(&mut e, req, MgmtResult::Full, &[]);
    let waits = "0x0000ab12: set strip-brightness = 40: waits (no room left on the gateway)";
    assert_eq!(sets(&out), [waits]);
    assert!(sent_pushes(&out).is_empty(), "no retry before the queue has room");
    assert_eq!(e.nodes[0].queue.waiting.len(), 1);

    // A fourth joins it without asking the gateway (it must not overtake the third).
    let out = set(&mut e, "strip-speed", "200");
    assert!(sent_pushes(&out).is_empty());
    assert!(sets(&out)[0].starts_with("0x0000ab12: set strip-speed = 200: waits"));
    // The node payload counts them all: the two the gateway took and the two waiting here.
    assert_eq!(e.node_payloads()[0].queued, 4);

    // The node takes the first queued item: the oldest waiting set is pushed...
    let out = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 1,
        outcome: TxOutcome::Delivered,
        ack_rssi: None,
    })));
    let pushed = sent_pushes(&out);
    assert_eq!(pushed.len(), 1, "one waiting set goes out: {pushed:?}");
    assert_eq!(e.nodes[0].queue.waiting.len(), 1);
    // ... and once the gateway took it, the next one is tried: refused, it waits on.
    let out = reply(&mut e, pushed[0].0, MgmtResult::Ok, &qid(3));
    let pushed = sent_pushes(&out);
    assert_eq!(pushed.len(), 1, "the next waiting set is tried");
    let out = reply(&mut e, pushed[0].0, MgmtResult::Full, &[]);
    assert!(sets(&out).is_empty(), "said once, when it began to wait: {out:?}");
    assert!(sent_pushes(&out).is_empty());
    assert_eq!(e.nodes[0].queue.waiting.len(), 1);
    assert_eq!(e.nodes[0].queue.waiting[0].set(), Some(props::actuator::SPEED));
    // Two on the gateway (strip, brightness) and one waiting: one item left, one came.
    assert_eq!(e.node_payloads()[0].queued, 3);
}

/// A set of a property still in the gateway's queue replaces it there: only the last value
/// matters, and the older one would hold one of the node's two places.
#[test]
fn a_newer_set_replaces_the_queued_one_of_its_property() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let set = |e: &mut Engine, body: &str| {
        e.handle(mqtt_in("tower/nodes/0x0000ab12/set/power-relay", body.as_bytes()))
    };
    let qid = |item: u16| postcard::to_stdvec(&QueueId { item }).unwrap();
    let out = set(&mut e, "on");
    let (req, _) = sent_pushes(&out)[0].clone();
    let out = reply(&mut e, req, MgmtResult::Ok, &qid(1));
    let published = |out: &[Output]| {
        out.iter()
            .any(|o| matches!(o, Output::Publish { topic, .. } if topic == "tower/nodes/0x0000ab12"))
    };
    assert!(published(&out), "the node's queued count is published");
    assert_eq!(e.node_payloads()[0].queued, 1);

    // The drop goes first (the dongle takes one request at a time), then the push.
    let out = set(&mut e, "off");
    let dropped = drops_queued(&e, &out);
    assert!(dropped.iter().any(|op| drops(op, 1)), "{dropped:?}");
    let (drop_req, _) = out
        .iter()
        .filter_map(sent_op)
        .find(|(_, op)| matches!(op, MgmtOp::QueueDrop { .. }))
        .unwrap();
    let out = reply(&mut e, drop_req, MgmtResult::Ok, &[]);
    let (req, _) = sent_pushes(&out)[0].clone();
    let _ = reply(&mut e, req, MgmtResult::Ok, &qid(2));
    assert_eq!(e.node_payloads()[0].queued, 1, "one place, the newer value");

    // Delivered: the count goes down at once, not at the gateway's next listing.
    let out = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 2,
        outcome: TxOutcome::Delivered,
        ack_rssi: None,
    })));
    assert!(published(&out));
    assert_eq!(e.node_payloads()[0].queued, 0);
}

/// A set behind waiting ones waits too, but its property's set still queued on the gateway
/// is dropped all the same (the node would take the older value, then the newer), and the
/// place it frees goes to the oldest waiting set.
#[test]
fn a_waiting_set_replaces_the_queued_one_of_its_property() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let set = |e: &mut Engine, prop: &str, body: &str| {
        e.handle(mqtt_in(
            &format!("tower/nodes/0x0000ab12/set/{prop}"),
            body.as_bytes(),
        ))
    };
    let qid = |item: u16| postcard::to_stdvec(&QueueId { item }).unwrap();
    let out = set(&mut e, "power-relay", "on");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(1));
    let out = set(&mut e, "strip", "on");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(2));
    let out = set(&mut e, "strip-brightness", "40");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Full, &[]);
    assert_eq!(e.nodes[0].queue.waiting.len(), 1);

    let out = set(&mut e, "power-relay", "off");
    let dropped = drops_queued(&e, &out);
    assert!(dropped.iter().any(|op| drops(op, 1)), "{dropped:?}");
    assert!(sent_pushes(&out).is_empty(), "it waits behind brightness");
    assert_eq!(e.nodes[0].queue.waiting.len(), 2);
    // On the gateway: strip; here: brightness, then power-relay off.
    assert_eq!(e.node_payloads()[0].queued, 3);

    // The drop answered: the freed place goes to the oldest waiting set.
    let (drop_req, _) = out
        .iter()
        .filter_map(sent_op)
        .find(|(_, op)| matches!(op, MgmtOp::QueueDrop { .. }))
        .unwrap();
    let out = reply(&mut e, drop_req, MgmtResult::Ok, &[]);
    let pushed = sent_pushes(&out);
    assert_eq!(pushed.len(), 1, "{out:?}");
    assert_eq!(
        e.nodes[0].queue.waiting[0].set(),
        Some(props::actuator::POWER_RELAY)
    );
}

/// A set taken back never reaches the node, wherever it waits: in the gateway's queue, in the
/// bridge, or on its way to the gateway, which is told once its answer names the item.
#[test]
fn a_set_is_taken_back_from_wherever_it_waits() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let set = |e: &mut Engine, prop: &str, body: &str| {
        e.handle(mqtt_in(
            &format!("tower/nodes/0x0000ab12/set/{prop}"),
            body.as_bytes(),
        ))
    };
    let take_back = |e: &mut Engine, prop: &str| {
        e.handle(Input::Frontend(FrontendCmd::TakeBack {
            node: 0xAB12,
            prop: prop.into(),
        }))
    };
    // The inbox of the dongle is one request deep: answer what is asked of it.
    let answer_drops = |e: &mut Engine, out: Vec<Output>, item: u16| {
        let sent: Vec<_> = out.iter().filter_map(sent_op).collect();
        let [(req, op)] = &sent[..] else {
            panic!("one request: {sent:?}")
        };
        assert!(drops(op, item), "{op:?}");
        let _ = reply(e, *req, MgmtResult::Ok, &[]);
    };
    let qid = |item: u16| postcard::to_stdvec(&QueueId { item }).unwrap();

    let out = set(&mut e, "power-relay", "on");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Ok, &qid(1));
    assert_eq!(e.node_payloads()[0].queued, 1);
    let out = take_back(&mut e, "power-relay");
    assert_eq!(e.node_payloads()[0].queued, 0);
    answer_drops(&mut e, out, 1);

    // Asked for while the gateway has not answered yet: accepted, and dropped then.
    let out = set(&mut e, "strip", "on");
    let push = sent_pushes(&out)[0].0;
    let out = take_back(&mut e, "strip");
    assert!(out.iter().find_map(sent_op).is_none(), "{out:?}");
    let out = reply(&mut e, push, MgmtResult::Ok, &qid(2));
    assert_eq!(e.node_payloads()[0].queued, 0);
    answer_drops(&mut e, out, 2);
    // And refused for lack of room: it does not wait here either.
    let out = set(&mut e, "strip", "on");
    let _ = take_back(&mut e, "strip");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Full, &[]);
    assert!(e.nodes[0].queue.waiting.is_empty());

    let out = set(&mut e, "strip-brightness", "40");
    let _ = reply(&mut e, sent_pushes(&out)[0].0, MgmtResult::Full, &[]);
    assert_eq!(e.node_payloads()[0].queued, 1);
    for other in ["strip", "nonsense"] {
        // Nothing of it waits: nothing is done, and nothing is said.
        assert!(take_back(&mut e, other).is_empty(), "{other}");
        assert_eq!(e.node_payloads()[0].queued, 1, "{other}");
    }
    let out = take_back(&mut e, "strip-brightness");
    assert_eq!(e.node_payloads()[0].queued, 0);
    assert!(!publishes(&out, "tower/nodes/0x0000ab12").is_empty());
}

/// Only the last value of a property matters: a newer set replaces the waiting one, in its
/// place in the order.
#[test]
fn a_newer_set_replaces_the_waiting_one_of_its_property() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let set = |e: &mut Engine, prop: &str, body: &str| {
        e.handle(mqtt_in(
            &format!("tower/nodes/0x0000ab12/set/{prop}"),
            body.as_bytes(),
        ))
    };
    let out = set(&mut e, "strip-brightness", "10");
    let (req, _) = sent_pushes(&out)[0].clone();
    let _ = reply(&mut e, req, MgmtResult::Full, &[]);
    let _ = set(&mut e, "strip-speed", "200");
    for v in ["20", "30", "40"] {
        let out = set(&mut e, "strip-brightness", v);
        assert!(sent_pushes(&out).is_empty());
    }
    let labels: Vec<String> = e.nodes[0].queue.waiting.iter().map(label).collect();
    assert_eq!(labels, ["strip-brightness = 40", "strip-speed = 200"]);
}

/// Two pushes under way when the queue fills come back refused one after the other, the
/// second after a later set already waits: the waiting order is still the order asked for.
#[test]
fn waiting_sets_keep_the_order_they_were_asked_for_in() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let set = |e: &mut Engine, prop: &str, body: &str| {
        e.handle(mqtt_in(
            &format!("tower/nodes/0x0000ab12/set/{prop}"),
            body.as_bytes(),
        ))
    };
    // Both issued before any answer: the first is sent, the second waits for the request slot.
    let out = set(&mut e, "power-relay", "on");
    let (first, _) = sent_pushes(&out)[0].clone();
    let out = set(&mut e, "strip", "on");
    assert!(sent_pushes(&out).is_empty(), "one request at a time");
    // The first is refused: it waits, and the second request goes out.
    let out = reply(&mut e, first, MgmtResult::Full, &[]);
    let (second, _) = sent_pushes(&out)[0].clone();
    // A third set arrives meanwhile and joins the waiting one.
    let _ = set(&mut e, "strip-speed", "200");
    // The second is refused too: it goes between the two, where it was asked for.
    let _ = reply(&mut e, second, MgmtResult::Full, &[]);
    let labels: Vec<String> = e.nodes[0].queue.waiting.iter().map(label).collect();
    assert_eq!(
        labels,
        ["power-relay = true", "strip = true", "strip-speed = 200"]
    );
}

/// A waiting set whose queue report was lost is tried again after a while; a refusal of
/// another kind is logged and the set is gone; a time sync never waits (it would arrive late).
#[test]
fn waiting_sets_are_retried_and_other_refusals_are_logged() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let set = |e: &mut Engine, prop: &str, body: &str| {
        e.handle(mqtt_in(
            &format!("tower/nodes/0x0000ab12/set/{prop}"),
            body.as_bytes(),
        ))
    };
    let out = set(&mut e, "power-relay", "on");
    let (req, _) = sent_pushes(&out)[0].clone();
    let _ = reply(&mut e, req, MgmtResult::Full, &[]);
    let mut retried = None;
    for _ in 0..WAITING_RETRY_TICKS + 1 {
        let out = e.handle(Input::Tick);
        if let Some((req, _)) = sent_pushes(&out).first() {
            retried = Some(*req);
            break;
        }
    }
    let req = retried.expect("a blind retry within WAITING_RETRY_TICKS");
    // The node is gone from the gateway meanwhile: logged, not kept.
    let out = reply(&mut e, req, MgmtResult::NotFound, &[]);
    let gone = "0x0000ab12: set power-relay = true: not done: no such node on this gateway";
    assert_eq!(sets(&out), [gone]);
    assert!(e.nodes[0].queue.waiting.is_empty());

    // A time sync refused as full is logged and dropped.
    let mut out = Vec::new();
    e.queue_time(&mut out, 0xAB12);
    let (req, _) = sent_pushes(&out)[0].clone();
    let out = reply(&mut e, req, MgmtResult::Full, &[]);
    assert!(
        logged(&out, "time sync for node 0x0000ab12 not queued"),
        "{out:?}"
    );
    assert!(e.nodes[0].queue.waiting.is_empty());
}

/// Sets waiting on the host were checked against the node's app: a board flashed with
/// another one drops them.
#[test]
fn waiting_sets_are_dropped_when_the_app_changes() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/set/power-relay", b"on"));
    let (req, _) = sent_pushes(&out)[0].clone();
    let _ = reply(&mut e, req, MgmtResult::Full, &[]);
    assert_eq!(e.nodes[0].queue.waiting.len(), 1);
    let out = e.handle(info_uplink(0xAB12, 9, "radio_climate"));
    let gone = "0x0000ab12: set power-relay = true: not done: the node runs another app now";
    assert_eq!(sets(&out), [gone]);
    assert!(e.nodes[0].queue.waiting.is_empty());
}

/// A set that the gateway is being asked to queue when the node says that it runs another app: the new
/// one would not know it, so it is taken back as the waiting ones are.
#[test]
fn a_set_on_its_way_is_dropped_when_the_app_changes() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/set/power-relay", b"on"));
    let (req, _) = sent_pushes(&out)[0].clone();
    let out = e.handle(info_uplink(0xAB12, 9, "radio_climate"));
    let gone = "0x0000ab12: set power-relay = true: not done: the node runs another app now";
    assert_eq!(sets(&out), [gone]);
    let qid = postcard::to_stdvec(&QueueId { item: 1 }).unwrap();
    let out = reply(&mut e, req, MgmtResult::Ok, &qid);
    let dropped = drops_queued(&e, &out);
    assert!(dropped.iter().any(|op| drops(op, 1)), "{dropped:?}");
    assert!(sets(&out).is_empty(), "told once: {out:?}");
}

/// The gateway keeps a set for an hour, a node may sleep for longer: the set is queued again until the
/// node is lost.
#[test]
fn an_expired_set_waits_on_until_the_node_is_lost() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let expired = |e: &mut Engine, item: u16| {
        e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
            node_addr: 0xAB12,
            item,
            outcome: TxOutcome::Expired,
            ack_rssi: None,
        })))
    };
    let taken = |e: &mut Engine, out: &[Output], item: u16| {
        let (req, _) = sent_pushes(out)[0].clone();
        let _ = reply(
            e,
            req,
            MgmtResult::Ok,
            &postcard::to_stdvec(&QueueId { item }).unwrap(),
        );
    };
    let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/set/power-relay", b"on"));
    taken(&mut e, &out, 1);
    let out = expired(&mut e, 1);
    assert!(
        publishes(&out, "tower/nodes/0x0000ab12/rejected/power-relay").is_empty(),
        "{out:?}"
    );
    taken(&mut e, &out, 2);
    assert_eq!(e.node_payloads()[0].queued, 1);

    e.set_time(Now {
        unix: NOW.unix + 7 * 24 * 3600,
        ..NOW
    });
    let out = expired(&mut e, 2);
    assert!(sent_pushes(&out).is_empty(), "{out:?}");
    assert_eq!(
        publishes(&out, "tower/nodes/0x0000ab12/rejected/power-relay").len(),
        1
    );
    assert_eq!(e.node_payloads()[0].queued, 0);
}

/// Two sets of a property right after each other: the older one is still on its way to the gateway's
/// queue when the newer comes. It is dropped there, and its sender is told.
#[test]
fn a_newer_set_replaces_the_one_on_its_way() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let set = |e: &mut Engine, body: &str| {
        e.handle(mqtt_in("tower/nodes/0x0000ab12/set/power-relay", body.as_bytes()))
    };
    let qid = |item: u16| postcard::to_stdvec(&QueueId { item }).unwrap();
    let out = set(&mut e, "on");
    let (first, _) = sent_pushes(&out)[0].clone();
    let out = set(&mut e, "off");
    assert_eq!(
        sets(&out),
        ["0x0000ab12: set power-relay = true: a newer value takes its place"]
    );
    let out = reply(&mut e, first, MgmtResult::Ok, &qid(1));
    let dropped = drops_queued(&e, &out);
    assert!(dropped.iter().any(|op| drops(op, 1)), "{dropped:?}");
    drain(&mut e, out);
    assert_eq!(e.node_payloads()[0].queued, 1, "the newer value alone");
}

#[test]
fn a_node_that_wants_time_gets_a_sync() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_msg(
        &NodeMsg::Info(radio::NodeInfo {
            firmware_name: "radio_thermostat",
            firmware_version: "v0.1.0",
            session_id: 1,
            table: table_of("radio_thermostat"),
            class: Class::Sleeping,
            wants_time: true,
        }),
        &mut env,
    )
    .unwrap();
    let out = e.handle(Input::SerialFrame(SerialMsg::Uplink(Uplink {
        node_addr: 0xAB12,
        counter: 2,
        rssi: -60,
        lqi: 30,
        data: env[..n].to_vec(),
    })));
    assert!(pushes(&e, &out, &mut 0) >= 1);
    assert!(
        out.iter()
            .any(|o| matches!(o, Output::Event(Event::Log(l)) if l.contains("time sync")))
    );
}

#[test]
fn startup_queue_sync_purges_a_previous_hosts_items() {
    let mut e = engine();
    let start = e.start();
    let ops: Vec<(u16, MgmtOp<'static>)> = start.iter().filter_map(sent_op).collect();
    assert_eq!(ops.len(), 1, "one request at a time: {ops:?}");
    let out = reply(
        &mut e,
        ops[0].0,
        MgmtResult::Ok,
        &node_entry_record(0xAB12, "k", Class::Listening),
    );
    let sync = out
        .iter()
        .find_map(sent_op)
        .expect("the queue sync follows the NodeList");
    assert!(matches!(sync.1, MgmtOp::QueueList { .. }), "{sync:?}");
    let ops = [ops[0].clone(), sync];
    // The device still holds item 5 for 0xAB12 from a previous `tower gateway`.
    let stale = postcard::to_stdvec(&QueueEntry {
        node_addr: 0xAB12,
        item: 5,
        age_s: 100,
        ttl_s: 3600,
        data: &[1, 2, 3],
    })
    .unwrap();
    let out = reply(&mut e, ops[1].0, MgmtResult::Ok, &stale);
    let dropped = drops_queued(&e, &out);
    assert!(dropped.iter().any(|o| drops(o, 5)), "{dropped:?}");
    assert!(logs(&out).iter().any(|l| l.contains("stale")));
}

#[test]
fn resync_after_serial_drop_fails_lost_commands() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
    let _ = e.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    let out = e.handle(Input::SerialUp);
    let (probe, op) = out.iter().find_map(sent_op).expect("SerialUp probes the dongle");
    assert!(matches!(op, MgmtOp::Describe { .. }), "{op:?}");
    // Its answer frees the request slot for the queue sync.
    let out = reply(&mut e, probe, MgmtResult::Ok, &[]);
    let sync = out
        .iter()
        .filter_map(sent_op)
        .find(|(_, op)| matches!(op, MgmtOp::QueueList { .. }))
        .expect("SerialUp reconciles the queue");
    // The gateway no longer holds item 9: the command was lost; say so.
    let out = reply(&mut e, sync.0, MgmtResult::Ok, &[]);
    let rsp = last_shell_rsp(&out);
    assert_eq!(rsp.id, "u-1");
    assert_eq!(code(&rsp.error), Some(ErrorCode::Lost));
    assert!(queue_told(&out).is_empty(), "the retained mirror is corrected");
}

#[test]
fn queue_drop_without_ref_prunes_the_whole_mirror() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-qd","op":"queue_drop","params":{"addr":"0x0000ab12"}}"#,
    ));
    assert!(
        out.iter()
            .filter_map(sent_op)
            .any(|(_, op)| matches!(op, MgmtOp::QueueDrop { item: None, .. }))
    );
    assert!(queue_told(&out).is_empty(), "no phantoms");
    assert_eq!(code(&last_shell_rsp(&out).error), Some(ErrorCode::Dequeued));
}

#[test]
fn queue_drop_rejects_out_of_range_refs() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    for (i, r) in ["65545", "0", "-1", "\"9\""].iter().enumerate() {
        let id = format!("u-r{i}");
        let req = format!(r#"{{"id":"{id}","op":"queue_drop","params":{{"addr":"0x0000ab12","ref":{r}}}}}"#);
        let out = e.handle(mqtt_in("tower/gateway/cmd", req.as_bytes()));
        assert!(
            out.iter().find_map(sent_op).is_none(),
            "ref {r} must not truncate into a drop"
        );
        assert!(code(&rpc_rsp(&out, &id).error) == Some(ErrorCode::BadArgument));
    }
}

/// An unanswered `queue_drop` may not have reached the dongle, whose item would then still run
/// with nobody listening (its dialog already ended `dequeued`): the queue is resynced, as after
/// an unanswered enqueue, so such an item is dropped as stale.
#[test]
fn an_unanswered_queue_drop_resyncs_the_queue() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 3, "u-2", "/x");
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-d","op":"queue_drop","params":{"addr":"0x0000ab12","ref":3}}"#,
    ));
    assert_eq!(code(&last_shell_rsp(&out).error), Some(ErrorCode::Dequeued));
    let mut out = Vec::new();
    for _ in 0..=MGMT_TIMEOUT_TICKS {
        out.extend(e.handle(Input::Tick));
    }
    assert!(!rpc_rsp(&out, "u-d").ok);
    assert!(
        e.pending_mgmt.iter().any(|p| matches!(p.op, OpKind::QueueSync)),
        "a queue resync follows"
    );
}
