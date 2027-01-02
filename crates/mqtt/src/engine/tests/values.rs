//! The values of the nodes: what is published of a report or an event, and what of a set is refused.

use super::*;

#[test]
fn states_left_by_an_earlier_run_are_cleared() {
    // A fresh bridge on a broker that still holds another app's retained states for the node:
    // its first `NodeInfo` clears every state that is not one of its kind's.
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(info_uplink(0xAB12, 1, "radio_thermostat"));
    assert_eq!(
        publishes(&out, "tower/nodes/0x0000ab12/setting/motion-holdoff"),
        [&b""[..]]
    );
    assert_eq!(
        publishes(&out, "tower/nodes/0x0000ab12/state/power-relay"),
        [&b""[..]]
    );
    assert!(publishes(&out, "tower/nodes/0x0000ab12/state/setpoint").is_empty());
    drain(&mut e, out);
    // Removed: every state of every kind is cleared, published by this run or not.
    let removed = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"r1","op":"node_remove","params":{"addr":"0x0000ab12"}}"#,
    ));
    let (req_id, _) = removed.iter().find_map(sent_op).expect("NodeRemove goes out");
    let out = reply(&mut e, req_id, MgmtResult::Ok, &[]);
    for leaf in [
        "state/setpoint",
        "setting/motion-holdoff",
        "state/power-relay",
        "setting/heartbeat",
    ] {
        let topic = format!("tower/nodes/0x0000ab12/{leaf}");
        assert_eq!(publishes(&out, &topic), [&b""[..]], "{topic}");
    }
}

#[test]
fn reflashed_node_drops_the_old_apps_states() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_motion");
    let mut items = heapless::Vec::new();
    items.push((props::motion::HOLDOFF, 10)).unwrap();
    let out = e.handle(msg_uplink(0xAB12, 2, &report(mark_of("motion"), items)));
    assert_eq!(
        publishes(&out, "tower/nodes/0x0000ab12/setting/motion-holdoff").len(),
        1
    );
    // The same board, now a thermostat: `motion-holdoff` is not one of its properties.
    let out = e.handle(info_uplink(0xAB12, 3, "radio_thermostat"));
    let cleared = publishes(&out, "tower/nodes/0x0000ab12/setting/motion-holdoff");
    assert_eq!(cleared, [&b""[..]], "the old app's state is cleared");
    // A heartbeat of the same app keeps what it has.
    let out = e.handle(info_uplink(0xAB12, 4, "radio_thermostat"));
    assert!(publishes(&out, "tower/nodes/0x0000ab12/setting/motion-holdoff").is_empty());
}

#[test]
fn event_uplink_maps_to_its_topic() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_button");
    let ev = NodeMsg::Event {
        table_mark: mark_of("button"),
        id: props::common::BUTTON,
        value: 2,
        count: 7,
    };
    let out = e.handle(msg_uplink(0xAB12, 42, &ev));
    let raw = publishes(&out, "tower/nodes/0x0000ab12/event/button");
    assert_eq!(raw.len(), 1);
    let ev: payload::PropEvent = serde_json::from_slice(raw[0]).unwrap();
    assert_eq!((ev.value.as_str(), ev.count, ev.counter), (Some("click"), 7, 42));
    assert!(
        out.iter().any(
            |o| matches!(o, Output::Publish { topic, retain: false, .. } if topic.ends_with("/event/button"))
        ),
        "events are not retained"
    );
    // The graph feed got an RX mark too.
    assert!(
        out.iter()
            .any(|o| matches!(o, Output::Event(Event::Radio(RadioSample::Rx { .. }))))
    );
}

#[test]
fn report_uplink_maps_to_retained_state_topics() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_thermostat");
    let mut items = heapless::Vec::new();
    items
        .extend_from_slice(&[
            (props::common::TEMPERATURE_SYSTEM, 2150),
            (props::thermostat::SETPOINT, 215),
            (props::thermostat::MODE, 1),
            (props::thermostat::DEMAND, 1),
        ])
        .unwrap();
    let out = e.handle(msg_uplink(0xAB12, 3, &report(mark_of("thermostat"), items)));
    let value = |topic: &str| {
        let raw = publishes(&out, topic);
        assert_eq!(raw.len(), 1, "{topic}");
        serde_json::from_slice::<payload::State>(raw[0])
            .unwrap()
            .value
            .to_string()
    };
    // A grouped state (`temperature/system`) is two topic levels.
    assert_eq!(value("tower/nodes/0x0000ab12/state/temperature/system"), "21.5");
    assert_eq!(value("tower/nodes/0x0000ab12/state/setpoint"), "21.5");
    assert_eq!(value("tower/nodes/0x0000ab12/state/mode"), "\"manual\"");
    assert_eq!(value("tower/nodes/0x0000ab12/state/demand"), "true");
    assert!(
        out.iter()
            .filter(|o| matches!(o, Output::Publish { topic, .. } if topic.contains("/state/")))
            .all(|o| matches!(o, Output::Publish { retain: true, .. })),
        "states are retained"
    );
    // Removing the node clears every retained state it had.
    let removed = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"r1","op":"node_remove","params":{"addr":"0x0000ab12"}}"#,
    ));
    let (req_id, op) = removed.iter().find_map(sent_op).expect("NodeRemove goes out");
    assert!(matches!(op, MgmtOp::NodeRemove { .. }), "{op:?}");
    let out = reply(&mut e, req_id, MgmtResult::Ok, &[]);
    for leaf in ["temperature/system", "setpoint", "mode", "demand"] {
        let topic = format!("tower/nodes/0x0000ab12/state/{leaf}");
        assert!(
            out.iter().any(|o| matches!(o, Output::Publish { topic: t, payload, retain: true } if *t == topic && payload.is_empty())),
            "{topic} cleared"
        );
    }
}

/// A value from a node that has not said which table it has waits; the node is asked for its
/// `NodeInfo`, which releases the value.
#[test]
fn values_before_the_table_wait_for_describe() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let ev = NodeMsg::Event {
        table_mark: mark_of("motion"),
        id: props::motion::MOTION,
        value: 1,
        count: 1,
    };
    let out = e.handle(msg_uplink(0xAB12, 5, &ev));
    assert!(publishes(&out, "tower/nodes/0x0000ab12/event/motion").is_empty());
    let (_, op) = out.iter().find_map(sent_op).expect("a Describe is queued");
    assert!(matches!(op, MgmtOp::QueuePush { .. }), "{op:?}");
    // A second unknown value does not queue another Describe.
    let out = e.handle(msg_uplink(0xAB12, 6, &ev));
    assert!(out.iter().find_map(sent_op).is_none());
    let out = e.handle(info_uplink(0xAB12, 7, "radio_motion"));
    assert_eq!(publishes(&out, "tower/nodes/0x0000ab12/event/motion").len(), 2);
}

#[test]
fn set_requests_are_validated_and_queued() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_actuator");
    let set = |e: &mut Engine, prop: &str, body: &str| {
        e.handle(mqtt_in(
            &format!("tower/nodes/0x0000ab12/set/{prop}"),
            body.as_bytes(),
        ))
    };
    let mut waiting = 0;
    let out = set(&mut e, "power-relay", "on");
    assert_eq!(pushes(&e, &out, &mut waiting), 1, "the set is queued");
    for (prop, body) in [
        ("power-relay", "maybe"),
        ("band", "us915"),
        ("tilt", "1"),
        ("nonsense", "1"),
        ("strip-brightness", "101"),
    ] {
        let out = set(&mut e, prop, body);
        assert_eq!(
            pushes(&e, &out, &mut waiting),
            0,
            "{prop} = {body} must be refused"
        );
        assert!(sets(&out)[0].contains("not done"), "{prop}");
    }
    let out = set(&mut e, "strip-effect", "\"fire\"");
    assert_eq!(pushes(&e, &out, &mut waiting), 1);
    // An unknown node.
    let out = e.handle(mqtt_in("tower/nodes/0x00000001/set/power-relay", b"on"));
    assert_eq!(pushes(&e, &out, &mut waiting), 0);
}

/// Of nodes that were paired before the bridge began: a node says all it has with its heartbeat only, so each
/// is asked for it after its first word, one at a time, and not once it said what it is, as its values
/// follow.
#[test]
fn a_node_is_asked_for_what_it_did_not_say() {
    /// What node `id` says, and whether it is asked to describe itself.
    fn asked(e: &mut Engine, said: Input) -> bool {
        let out = e.handle(said);
        let pushed = sent_pushes(&out);
        drain(e, out);
        pushed.iter().any(|(_, op)| match op {
            MgmtOp::QueuePush { data, .. } => radio::decode_node_cmd(data) == Ok(NodeCmd::Describe),
            _ => false,
        })
    }
    let value = |id: u32, counter: u32| {
        let values = [(props::common::TEMPERATURE_SYSTEM, 2150)].into_iter().collect();
        msg_uplink(id, counter, &report(mark_of("climate"), values))
    };
    let (a, b, c) = (0xAB10, 0xAB11, 0xAB12);
    let mut e = engine();
    let start = e.start();
    let (list, _) = start.iter().find_map(sent_op).expect("start issues NodeList");
    let registry = [(a, "attic"), (b, "hall"), (c, "cellar")]
        .map(|(id, name)| stored_record(id, name, Class::Sleeping, table_of("radio_climate")));
    let out = reply_all(&mut e, list, &registry);
    drain(&mut e, out);

    assert!(asked(&mut e, value(a, 1)));
    assert!(!asked(&mut e, value(a, 2)), "it is on its way");
    assert!(!asked(&mut e, value(b, 1)), "the gateway's queue is short");
    assert!(!asked(&mut e, info_uplink(a, 3, "radio_climate")));
    assert!(!asked(&mut e, value(a, 4)), "it says all it has");
    assert!(asked(&mut e, value(b, 2)), "its turn");
    assert!(!asked(&mut e, info_uplink(c, 1, "radio_climate")));
    assert!(!asked(&mut e, info_uplink(b, 3, "radio_climate")));
    assert!(!asked(&mut e, value(c, 2)), "it began to by itself");
}
