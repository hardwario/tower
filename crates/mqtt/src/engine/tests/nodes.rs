//! The mirror of the registry: what a listing, an uplink and a removal do to a node's message, and the names.

use super::*;

/// A node's `last_seen` is a point in time: that of the listing's count, and from an uplink on, the
/// uplink's. It stays where it is while the clock goes on, and over a restart of the dongle, which forgets.
#[test]
fn last_seen_is_the_time_of_the_last_uplink() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    assert_eq!(e.node_payloads()[0].last_seen, Some(NOW.unix - 3));
    let at = |later: u64| Now {
        unix: NOW.unix + later,
        ..NOW
    };
    e.set_time(at(10));
    let _ = e.handle(Input::Tick);
    assert_eq!(e.node_payloads()[0].last_seen, Some(NOW.unix - 3));
    let out = e.handle(click_uplink(0xAB12, 7));
    drain(&mut e, out);
    assert_eq!(e.node_payloads()[0].last_seen, Some(NOW.unix + 10));
    // The dongle counts from there, in whole seconds: the same uplink, a second off.
    e.set_time(at(20));
    let _ = reply_dummy_registry_seen(&mut e, Some(9));
    assert_eq!(e.node_payloads()[0].last_seen, Some(NOW.unix + 10));
    // It restarted: it has heard nothing.
    let _ = reply_dummy_registry_seen(&mut e, None);
    assert_eq!(e.node_payloads()[0].last_seen, Some(NOW.unix + 10));
    // It heard one that this side did not (the link was down).
    e.set_time(at(60));
    let _ = reply_dummy_registry_seen(&mut e, Some(5));
    assert_eq!(e.node_payloads()[0].last_seen, Some(NOW.unix + 55));
}

/// The health is the silence against the node's heartbeat: its own once it reported it, and published by
/// itself when it changes, as nothing comes from a silent node that would say so.
#[test]
fn a_silent_node_turns_late_then_lost() {
    let mut e = engine();
    with_kind(&mut e, 0xAB12, "radio_button");
    let values = [(props::common::HEARTBEAT, 100)].into_iter().collect();
    let out = e.handle(msg_uplink(0xAB12, 2, &report(mark_of("button"), values)));
    let health = |out: &[Output]| -> Vec<Health> {
        publishes(out, "tower/nodes/0x0000ab12")
            .iter()
            .map(|raw| serde_json::from_slice::<payload::Node>(raw).unwrap().health)
            .collect()
    };
    assert_eq!(health(&out), [Health::Good]);
    let mut told = Vec::new();
    for second in 1..=500 {
        e.set_time(Now {
            unix: NOW.unix + second,
            ..NOW
        });
        let changed = health(&e.handle(Input::Tick));
        told.extend(changed.into_iter().map(|h| (second, h)));
    }
    assert_eq!(told, [(201, Health::Late), (401, Health::Lost)]);
}

#[test]
fn node_list_reply_publishes_retained_registry() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Sleeping);
    // The retained node payload carries the name and the sleeping flag.
    let out = reply_dummy_registry(&mut e);
    let raw = publishes(&out, "tower/nodes/0x0000ab12");
    assert!(!raw.is_empty());
    let n: payload::Node = serde_json::from_slice(raw[0]).unwrap();
    assert_eq!(n.name, "kitchen");
    assert_eq!(n.class, payload::Class::Sleeping);
}

/// Re-list helper so assertions read the publish of a fresh merge.
fn reply_dummy_registry(e: &mut Engine) -> Vec<Output> {
    reply_dummy_registry_seen(e, Some(3))
}

fn reply_dummy_registry_seen(e: &mut Engine, seen_s_ago: Option<u32>) -> Vec<Output> {
    let mut out = Vec::new();
    e.list_nodes(&mut out);
    let (req_id, _) = out.iter().find_map(sent_op).unwrap();
    let row = postcard::to_stdvec(&NodeEntry {
        addr: 0xAB12,
        name: "kitchen",
        class: Class::Sleeping,
        table: NO_TABLE,
        seen_s_ago,
        rssi: Some(-60),
        uplinks: 5,
        queued: 0,
        renewing: false,
    });
    reply(e, req_id, MgmtResult::Ok, &row.unwrap())
}

/// A bridge that starts with a table in the gateway's registry (stored by an earlier run, T23)
/// knows it before the node's next `NodeInfo`: the node's retained info names it, a set is
/// checked and queued, a value is published without a `Describe`, and the `NodeInfo` that
/// follows writes nothing (the table and the flags are what the registry holds).
#[test]
fn a_restarted_bridge_takes_the_table_from_the_registry() {
    let mut e = engine();
    let start = e.start();
    let (req, _) = start.iter().find_map(sent_op).expect("start issues NodeList");
    let row = stored_record(0xAB12, "hall", Class::Sleeping, table_of("thermostat"));
    let out = reply(&mut e, req, MgmtResult::Ok, &row);
    let info: serde_json::Value =
        serde_json::from_slice(publishes(&out, "tower/nodes/0x0000ab12")[0]).unwrap();
    assert_eq!(info["kind"], "thermostat");
    drain(&mut e, out);

    let mut waiting = queued_ops(&e).len();
    let out = e.handle(mqtt_in("tower/nodes/0x0000ab12/set/setpoint", b"21.5"));
    assert_eq!(pushes(&e, &out, &mut waiting), 1, "the set is checked and queued");
    drain(&mut e, out);

    let mut items = heapless::Vec::new();
    items.push((props::thermostat::SETPOINT, 215)).unwrap();
    let out = e.handle(msg_uplink(0xAB12, 3, &report(mark_of("thermostat"), items)));
    assert_eq!(publishes(&out, "tower/nodes/0x0000ab12/state/setpoint").len(), 1);
    assert_eq!(pushes(&e, &out, &mut waiting), 0, "no Describe");

    let out = e.handle(info_uplink(0xAB12, 4, "radio_thermostat"));
    assert!(
        all_ops(&e, &out)
            .iter()
            .all(|op| !matches!(op, MgmtOp::NodeUpdate { .. })),
        "nothing to store"
    );
}

/// The table's fingerprint is stored in the registry with the node's first `NodeInfo`, not again
/// with the next ones (an EEPROM write per heartbeat), again after the board runs another app
/// (one without a table stores `NO_TABLE`), and again after a write the gateway refused.
#[test]
fn the_table_is_stored_when_it_changes() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Sleeping);
    let stores = |op: &MgmtOp<'_>, app: &str| matches!(op, MgmtOp::NodeUpdate { table: Some(t), .. } if *t == table_of(app));
    let table_writes = |e: &Engine, out: &[Output]| -> Vec<MgmtOp<'static>> {
        all_ops(e, out)
            .into_iter()
            .filter(|op| matches!(op, MgmtOp::NodeUpdate { .. }))
            .collect()
    };
    let out = e.handle(info_uplink(0xAB12, 1, "radio_motion"));
    let w = table_writes(&e, &out);
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(
        matches!(w[0], MgmtOp::NodeUpdate { class: None, .. }) && stores(&w[0], "motion"),
        "{w:?}"
    );
    drain(&mut e, out);
    let out = e.handle(info_uplink(0xAB12, 2, "radio_motion"));
    assert!(table_writes(&e, &out).is_empty(), "stored once");

    let out = e.handle(info_uplink(0xAB12, 3, "radio_button"));
    let w = table_writes(&e, &out);
    assert!(w.len() == 1 && stores(&w[0], "button"), "{w:?}");
    drain(&mut e, out);
    let out = e.handle(info_uplink(0xAB12, 4, "radio_greenhouse"));
    let w = table_writes(&e, &out);
    assert!(w.len() == 1 && stores(&w[0], "greenhouse"), "{w:?}");
    drain(&mut e, out);

    // Refused: the bridge lists the registry again, and the next `NodeInfo` writes again.
    let out = e.handle(info_uplink(0xAB12, 5, "radio_climate"));
    let (req, op) = out.iter().find_map(sent_op).expect("the table is written");
    assert!(stores(&op, "climate"), "{op:?}");
    let out = reply(&mut e, req, MgmtResult::Storage, &[]);
    let (req, op) = out.iter().find_map(sent_op).expect("a fresh listing");
    assert!(matches!(op, MgmtOp::NodeList { .. }), "{op:?}");
    let row = stored_record(0xAB12, "kitchen", Class::Sleeping, NO_TABLE);
    let out = reply(&mut e, req, MgmtResult::Ok, &row);
    drain(&mut e, out);
    let out = e.handle(info_uplink(0xAB12, 6, "radio_climate"));
    let w = table_writes(&e, &out);
    assert!(w.len() == 1 && stores(&w[0], "climate"), "{w:?}");
}

#[test]
fn unnamed_node_is_auto_named_from_info() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "", Class::Listening);
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_msg(
        &NodeMsg::Info(radio::NodeInfo {
            firmware_name: "radio_button",
            firmware_version: "v0.1.0",
            session_id: 1,
            table: table_of("radio_button"),
            class: Class::Sleeping,
            wants_time: false,
        }),
        &mut env,
    )
    .unwrap();
    let out = e.handle(Input::SerialFrame(SerialMsg::Uplink(Uplink {
        node_addr: 0xAB12,
        counter: 1,
        rssi: -60,
        lqi: 30,
        data: env[..n].to_vec(),
    })));
    let op = out.iter().find_map(sent_op).expect("a NodeUpdate goes out");
    assert!(names(&op.1, "button:0"), "{op:?}");
}

fn click_uplink(src: u32, counter: u32) -> Input {
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_msg(
        &NodeMsg::Event {
            table_mark: mark_of("motion"),
            id: props::common::BUTTON,
            value: 2,
            count: 1,
        },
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

/// Replays across a gateway reboot: the dongle's lanes are persisted lazily, so it may
/// forward an already-seen counter again; the host publishes each counter once, in order,
/// and a re-key (`node_add`) lets a restarted counter through.
#[test]
fn uplink_at_or_below_the_last_counter_is_dropped() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    // Every accepted uplink shows on the raw feed, whatever the node's kind.
    let button = "tower/nodes/0x0000ab12/uplink";
    let first = e.handle(click_uplink(0xAB12, 40));
    assert_eq!(publishes(&first, button).len(), 1);
    // The first value of an unknown kind queued a Describe: answer it.
    drain(&mut e, first);
    assert!(publishes(&e.handle(click_uplink(0xAB12, 40)), button).is_empty());
    assert!(publishes(&e.handle(click_uplink(0xAB12, 12)), button).is_empty());
    // A node reboot jumps its counter to the next reserved block: still published.
    assert_eq!(publishes(&e.handle(click_uplink(0xAB12, 1065)), button).len(), 1);
    // Re-keyed: the node may restart at 1.
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-rk2","op":"node_add","params":{"addr":"0x0000ab12","key":"00112233445566778899aabbccddeeff","tx_floor":0,"rx_floor":0,"name":"kitchen"}}"#,
    ));
    let (req_id, _) = out.iter().find_map(sent_op).expect("NodeAdd issued");
    reply(&mut e, req_id, MgmtResult::Ok, &[]);
    assert_eq!(publishes(&e.handle(click_uplink(0xAB12, 1)), button).len(), 1);
}

#[test]
fn node_remove_clears_retained_topics() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(Input::MqttIn {
        topic: "tower/gateway/cmd".into(),
        payload: br#"{"id":"u-rm","op":"node_remove","params":{"addr":"0x0000ab12"}}"#.to_vec(),
        retain: false,
    });
    let (req_id, op) = out.iter().find_map(sent_op).expect("NodeRemove issued");
    assert!(matches!(op, MgmtOp::NodeRemove { .. }), "{op:?}");
    let out = reply(&mut e, req_id, MgmtResult::Ok, &[]);
    // An empty retained payload clears the node and its pending queue for any subscriber that
    // held the retained value (its `state/*` topics too: `report_uplink_maps_to_retained_state_topics`).
    for topic in ["tower/nodes/0x0000ab12", "tower/nodes/0x0000ab12/queue"] {
        let cleared = out.iter().any(|o| {
            matches!(o, Output::Publish { topic: t, payload, retain: true }
                if t == topic && payload.is_empty())
        });
        assert!(cleared, "missing empty retained publish for {topic}");
    }
    let rsp: Response = serde_json::from_slice(publishes(&out, "tower/gateway/rsp/u-rm")[0]).unwrap();
    assert!(rsp.ok);
}

#[test]
fn node_names_must_be_unique_printable_and_not_addresses() {
    let mut e = engine();
    let start = e.start();
    let (req_id, _) = start.iter().find_map(sent_op).unwrap();
    let recs = [
        node_entry_record(0xAB12, "kitchen", Class::Listening),
        node_entry_record(0xCD34, "garage", Class::Listening),
    ];
    let _ = reply_all(&mut e, req_id, &recs);
    for (i, name) in [
        "kitchen",
        " kitchen ",
        "bad\u{1b}[2J",
        "rtl\u{202E}x",
        "0x00000001",
        "",
        "   ",
    ]
    .iter()
    .enumerate()
    {
        let id = format!("u-n{i}");
        let req = serde_json::json!({
            "id": id, "op": "node_rename", "params": { "addr": "0x0000cd34", "name": name }
        });
        let out = e.handle(mqtt_in("tower/gateway/cmd", &serde_json::to_vec(&req).unwrap()));
        assert!(out.iter().find_map(sent_op).is_none(), "{name:?} must be refused");
        assert!(!rpc_rsp(&out, &id).ok);
    }
    // Renaming a node to its own current name is fine; so is a fresh printable name.
    for name in ["garage", "dílna 2"] {
        let req = serde_json::json!({
            "id": "u-ok", "op": "node_rename", "params": { "addr": "0x0000cd34", "name": name }
        });
        let mut e2 = engine();
        e2.nodes = e.nodes.clone();
        e2.registry_synced = true;
        let out = e2.handle(mqtt_in("tower/gateway/cmd", &serde_json::to_vec(&req).unwrap()));
        assert!(out.iter().find_map(sent_op).is_some(), "{name:?} is valid");
    }
    // node_add validates the same way.
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-add","op":"node_add","params":{"addr":"0x0000ef56","key":"00112233445566778899aabbccddeeff","tx_floor":0,"rx_floor":0,"name":"garage"}}"#,
    ));
    assert!(
        rpc_rsp(&out, "u-add")
            .error
            .unwrap()
            .message
            .contains("already used")
    );
}

/// A name is stored in NFC, and one that would look the same as another node's (another
/// case, the decomposed form macOS types) is refused naming the other; a long one says its
/// length in bytes.
#[test]
fn a_name_that_looks_like_another_is_refused() {
    let mut e = engine();
    let start = e.start();
    let (req_id, _) = start.iter().find_map(sent_op).unwrap();
    let recs = [
        node_entry_record(0xAB12, "kuchyň", Class::Listening),
        node_entry_record(0xCD34, "garage", Class::Listening),
    ];
    let _ = reply_all(&mut e, req_id, &recs);
    let rename = |e: &mut Engine, id: &str, name: &str| {
        let req = serde_json::json!({
            "id": id, "op": "node_rename", "params": { "addr": "0x0000cd34", "name": name }
        });
        e.handle(mqtt_in("tower/gateway/cmd", &serde_json::to_vec(&req).unwrap()))
    };
    // The decomposed form is the same name once stored; another case looks the same.
    let out = rename(&mut e, "u-nfd", "kuchyn\u{30C}");
    let error = rpc_rsp(&out, "u-nfd").error.unwrap();
    assert_eq!(error.code, ErrorCode::BadArgument);
    assert_eq!(error.message, "name \"kuchyň\" is already used by 0x0000ab12");
    let out = rename(&mut e, "u-case", "Kuchyn\u{30C}");
    let error = rpc_rsp(&out, "u-case").error.unwrap();
    assert!(
        error.message.contains("is too close to \"kuchyň\" of 0x0000ab12"),
        "{error}"
    );
    let out = rename(&mut e, "u-long", "pracovní stůl u okna");
    assert_eq!(
        rpc_rsp(&out, "u-long").error.unwrap().message,
        "name is 22 bytes, at most 16 (a letter such as č or ů takes 2)"
    );
    // A decomposed name of its own is stored composed.
    let _ = rename(&mut e, "u-ok", "dílna\u{30C}");
    assert_eq!(
        e.nodes[1].entry.name, "díln\u{1CE}",
        "a + caron is ǎ, one character"
    );
}

fn button_uplink(src: u32) -> Input {
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_msg(
        &NodeMsg::Event {
            table_mark: mark_of("motion"),
            id: props::common::BUTTON,
            value: 2,
            count: 1,
        },
        &mut env,
    )
    .unwrap();
    Input::SerialFrame(SerialMsg::Uplink(Uplink {
        node_addr: src,
        counter: 1,
        rssi: -60,
        lqi: 30,
        data: env[..n].to_vec(),
    }))
}

#[test]
fn unregistered_uplinks_are_dropped_not_published() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(button_uplink(0xCD34));
    assert!(
        !out.iter().any(|o| matches!(o, Output::Publish { .. })),
        "nothing about an unregistered sender reaches MQTT"
    );
    assert!(logs(&out).iter().any(|l| l.contains("unregistered")));
    assert!(
        out.iter()
            .filter_map(sent_op)
            .any(|(_, op)| matches!(op, MgmtOp::NodeList { .. })),
        "the first drop re-lists in case the mirror is stale"
    );
    // Bounded noise: the 2nd..9th drops are silent, the 10th logs again.
    for _ in 2..10 {
        assert!(logs(&e.handle(button_uplink(0xCD34))).is_empty());
    }
    assert!(logs(&e.handle(button_uplink(0xCD34)))[0].contains("10 so far"));
}

#[test]
fn uplinks_before_the_first_registry_sync_are_held_then_replayed() {
    let mut e = engine();
    let start = e.start();
    let (req_id, _) = start.iter().find_map(sent_op).unwrap();
    let out = e.handle(button_uplink(0xAB12));
    assert!(out.is_empty(), "held, not dropped, before the mirror exists");
    let out = reply(
        &mut e,
        req_id,
        MgmtResult::Ok,
        &node_entry_record(0xAB12, "k", Class::Listening),
    );
    assert_eq!(
        publishes(&out, "tower/nodes/0x0000ab12/uplink").len(),
        1,
        "replayed once the registry landed"
    );
}

/// A `NodeList` answer with a lost middle chunk can't prove a node absent: nothing is merged
/// (no node vanishes, no retained topic is cleared, the startup sync stays pending), the RPC
/// fails, and the registry is listed again.
#[test]
fn a_node_list_with_a_lost_chunk_is_not_merged() {
    let mut e = engine();
    let registry = [
        node_entry_record(0xAB12, "kitchen", Class::Listening),
        node_entry_record(0xCD34, "porch", Class::Listening),
    ];
    // Chunks 0 and 2 of a three-chunk answer; chunk 1 (a node between them) was lost.
    let gapped = |e: &mut Engine, req_id: u16| {
        let _ = e.handle(mgmt_chunk(req_id, 0, false, &registry[0]));
        e.handle(mgmt_chunk(req_id, 2, true, &registry[1]))
    };
    let start = e.start();
    let (list_id, _) = start.iter().find_map(sent_op).unwrap();
    let out = gapped(&mut e, list_id);
    assert!(!e.registry_synced, "the startup sync has not landed");
    assert!(e.nodes.is_empty(), "{:?}", e.nodes);
    assert!(
        queued_ops(&e)
            .iter()
            .any(|o| matches!(o, MgmtOp::NodeList { .. })),
        "{:?}",
        queued_ops(&e)
    );
    let (sync, op) = out.iter().find_map(sent_op).expect("the queue sync goes out");
    assert!(matches!(op, MgmtOp::QueueList { .. }), "{op:?}");
    let out = reply(&mut e, sync, MgmtResult::Ok, &[]);
    let (close, op) = out.iter().find_map(sent_op).expect("then the pairing window");
    assert!(matches!(op, MgmtOp::PairingCancel), "{op:?}");
    let out = reply(&mut e, close, MgmtResult::Ok, &[]);
    let (relist, _) = out
        .iter()
        .find_map(sent_op)
        .expect("the registry is listed again");
    let _ = reply_all(&mut e, relist, &registry);
    assert!(e.registry_synced);

    let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-l","op":"node_list"}"#));
    let (list_id, _) = out.iter().find_map(sent_op).unwrap();
    let out = gapped(&mut e, list_id);
    let names: Vec<(u32, &str)> = e
        .nodes
        .iter()
        .map(|n| (n.entry.addr, n.entry.name.as_str()))
        .collect();
    assert_eq!(names, [(0xAB12, "kitchen"), (0xCD34, "porch")]);
    assert!(
        !out.iter()
            .any(|o| matches!(o, Output::Publish { payload, .. } if payload.is_empty())),
        "no retained topic is cleared: {out:?}"
    );
    assert!(!rpc_rsp(&out, "u-l").ok);
    assert!(
        out.iter()
            .filter_map(sent_op)
            .any(|(_, op)| matches!(op, MgmtOp::NodeList { .. })),
        "the registry is listed again"
    );
}

/// A removal the bridge learns of only from a listing (a `node_remove` whose answer timed out
/// although the dongle did remove the node) cleans up as the removal's answer does: each
/// pending shell dialog ends with its one `done`, and every retained topic of the node clears.
#[test]
fn a_removal_seen_only_in_a_listing_cleans_up_like_node_remove() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 3, "u-2", "/x");
    let _ = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-rm","op":"node_remove","params":{"addr":"0x0000ab12"}}"#,
    ));
    let mut out = Vec::new();
    for _ in 0..=MGMT_TIMEOUT_TICKS {
        out.extend(e.handle(Input::Tick));
    }
    assert!(!rpc_rsp(&out, "u-rm").ok, "the removal's answer was lost");
    // The bridge asks for the listing by itself.
    let (list_id, op) = out.iter().filter_map(sent_op).next_back().unwrap();
    assert!(matches!(op, MgmtOp::NodeList { .. }), "{op:?}");
    let out = reply(&mut e, list_id, MgmtResult::Ok, &[]);
    assert!(e.nodes.is_empty());
    assert_eq!(publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").len(), 1);
    let rsp = last_shell_rsp(&out);
    assert_eq!(rsp.id, "u-2");
    assert!(
        rsp.done && code(&rsp.error) == Some(ErrorCode::NodeGone),
        "{rsp:?}"
    );
    for topic in ["tower/nodes/0x0000ab12", "tower/nodes/0x0000ab12/queue"] {
        assert!(
            out.iter().any(
                |o| matches!(o, Output::Publish { topic: t, payload, retain: true }
                if t == topic && payload.is_empty())
            ),
            "missing empty retained publish for {topic}"
        );
    }
}

/// An auto-name still waiting for the request slot when the serial link drops is never sent,
/// though the mirror took it: the reconnect lists the registry, which restores the device's
/// truth (still unnamed), so the next heartbeat names the node for real.
#[test]
fn an_auto_name_lost_at_a_serial_drop_is_undone_by_the_reconnect() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "", Class::Listening);
    // A request in flight holds the slot, so the auto-name waits.
    let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-d","op":"describe"}"#));
    let (held, _) = out.iter().find_map(sent_op).unwrap();
    let _ = e.handle(info_uplink(0xAB12, 1, "radio_button"));
    assert!(
        queued_ops(&e).iter().any(|op| names(op, "button:0")),
        "{:?}",
        queued_ops(&e)
    );
    let _ = e.handle(Input::SerialDown { error: "gone".into() });
    let _ = e.handle(Input::SerialUp);
    let _ = reply(&mut e, held, MgmtResult::Ok, &[]);
    answer_all(&mut e, &[node_entry_record(0xAB12, "", Class::Listening)]);
    let n = &e.nodes[0].entry;
    assert!(n.name.is_empty(), "the device's truth: {n:?}");
    let out = e.handle(info_uplink(0xAB12, 2, "radio_button"));
    assert!(
        out.iter()
            .filter_map(sent_op)
            .any(|(_, op)| names(&op, "button:0")),
        "named again"
    );
}

/// An auto-name fits the dongle's name limit: a long kind is clipped (on a char boundary) so
/// `kind:n` stays within `MAX_NODE_NAME`; the dongle refused a longer one, and the node, still
/// unnamed, was named again on every heartbeat.
/// The name the bridge gives looks like no other one either, as a name from a person has to.
#[test]
fn an_auto_name_does_not_look_like_another() {
    let mut e = engine();
    let start = e.start();
    let (list, _) = start.iter().find_map(sent_op).unwrap();
    let registry = [
        node_entry_record(0xCD34, "Button:0", Class::Sleeping),
        node_entry_record(0xAB12, "", Class::Sleeping),
    ];
    let _ = reply_all(&mut e, list, &registry);
    answer_all(&mut e, &registry);
    let out = e.handle(info_uplink(0xAB12, 1, "radio_button"));
    let (_, op) = out.iter().find_map(sent_op).expect("a NodeUpdate goes out");
    assert!(names(&op, "button:1"), "{op:?}");
}

#[test]
fn auto_names_fit_the_name_limit() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "", Class::Listening);
    let out = e.handle(info_uplink(0xAB12, 1, "radio_greenhouse_monitor"));
    let (_, op) = out.iter().find_map(sent_op).expect("the auto-name goes out");
    assert!(names(&op, "greenhouse-mon:0"), "{op:?}");
    assert_eq!(e.nodes[0].entry.name, "greenhouse-mon:0");
    for n in [0, 9, 10, 12345] {
        let name = auto_name("ěěěěěěěěěě", n);
        assert!(name.len() <= MAX_NODE_NAME, "{name}");
        assert!(name.ends_with(&format!("ě:{n}")), "{name}");
    }
}
