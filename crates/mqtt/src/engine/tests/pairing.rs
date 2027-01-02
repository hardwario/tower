//! Pairing over the air: the window, its end, and the node that joined.

use super::*;

#[test]
fn ota_pairing_timeout_answers_joined_null() {
    let mut e = engine();
    let out = e.handle(Input::MqttIn {
        topic: "tower/gateway/cmd".into(),
        payload: br#"{"id":"u-ota","op":"pairing_open","params":{"window":5}}"#.to_vec(),
        retain: false,
    });
    let (req_id, op) = out.iter().find_map(sent_op).expect("PairingOpen issued");
    assert!(matches!(op, MgmtOp::PairingOpen { .. }), "{op:?}");
    // The window closed unjoined: the device answers MgmtResult::Timeout. That is a normal
    // outcome for a pairing window, so the RPC succeeds with joined:null (not an error).
    let out = reply(&mut e, req_id, MgmtResult::Timeout, &[]);
    let raw = publishes(&out, "tower/gateway/rsp/u-ota");
    assert_eq!(raw.len(), 1);
    let rsp: Response = serde_json::from_slice(raw[0]).unwrap();
    assert!(rsp.ok, "MgmtResult::Timeout on a pairing window is not an error");
    assert!(rsp.result["joined"].is_null());
}

/// A registered node that asks to pair gets no answer over the radio; its person learns why from
/// the host, for as long as the window is open.
#[test]
fn a_refused_join_is_on_the_pairing_topic_while_the_window_is_open() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let refused = || {
        Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::JoinRefused {
            node_addr: 0xAB12,
        }))
    };
    let pairing = |out: &[Output]| -> Option<payload::Pairing> {
        let p = publishes(out, "tower/gateway/pairing").last().copied()?;
        Some(serde_json::from_slice(p).unwrap())
    };
    assert!(e.handle(refused()).is_empty(), "no window here");
    let req_id = open_ota(&mut e, 30);
    let out = e.handle(refused());
    let p = pairing(&out).expect("published");
    assert_eq!(
        (p.state, p.refused_node(), p.joined),
        (PairingState::Open, Some(0xAB12), None)
    );
    assert!(out.iter().any(|o| matches!(o, Output::Event(Event::Log(l))
        if l == "node 0x0000ab12 (kitchen) asks to pair, but it is registered: remove it first")));
    // It stays there with the countdown, and ends with the window.
    assert_eq!(
        pairing(&e.handle(Input::Tick)).unwrap().refused_node(),
        Some(0xAB12)
    );
    let out = reply(&mut e, req_id, MgmtResult::Timeout, &[]);
    assert_eq!(pairing(&out).unwrap().refused, None);
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-2","op":"pairing_open","params":{}}"#,
    ));
    assert_eq!(
        pairing(&out).unwrap().refused,
        None,
        "the next window starts without it"
    );
}

#[test]
fn ota_join_reaches_the_rpc_the_pairing_topic_and_the_log() {
    let mut e = engine();
    let req_id = open_ota(&mut e, 5);
    let paired = postcard::to_stdvec(&Paired { addr: 0xCD34 }).unwrap();
    let out = reply(&mut e, req_id, MgmtResult::Ok, &paired);
    let rsp = rpc_rsp(&out, "u-ota");
    assert!(rsp.ok);
    assert_eq!(rsp.result["joined"], "0x0000cd34");
    let pairing = publishes(&out, "tower/gateway/pairing");
    let p: payload::Pairing = serde_json::from_slice(pairing.last().unwrap()).unwrap();
    assert_eq!(p.state, PairingState::Idle);
    assert_eq!(p.joined.as_deref(), Some("0x0000cd34"));
    assert!(
        logs(&out).iter().any(|l| l.contains("node 0x0000cd34 paired")),
        "{:?}",
        logs(&out)
    );
}

#[test]
fn ota_window_waits_out_the_pairing_slack() {
    // The gateway may answer up to PAIRING_SLACK_S after the window (a registry commit
    // absorbing an EEPROM compaction): the RPC must still be pending until then.
    let mut e = engine();
    let _ = open_ota(&mut e, 5);
    for _ in 0..(5 + PAIRING_SLACK_S - 1) {
        let out = e.handle(Input::Tick);
        assert!(
            publishes(&out, "tower/gateway/rsp/u-ota").is_empty(),
            "answered too early"
        );
    }
    let out = e.handle(Input::Tick);
    let rsp = rpc_rsp(&out, "u-ota");
    assert!(!rsp.ok, "past the slack the window fails as a device timeout");
}

#[test]
fn late_paired_after_the_host_gave_up_is_reported_not_dropped() {
    let mut e = engine();
    let req_id = open_ota(&mut e, 5);
    for _ in 0..(5 + PAIRING_SLACK_S) {
        let _ = e.handle(Input::Tick);
    }
    // The gateway committed a node after all: it is registered, so it must be reported.
    let paired = postcard::to_stdvec(&Paired { addr: 0xCD34 }).unwrap();
    let out = reply(&mut e, req_id, MgmtResult::Ok, &paired);
    assert!(
        logs(&out)
            .iter()
            .any(|l| l.contains("0x0000cd34") && l.contains("after")),
        "{:?}",
        logs(&out)
    );
    let pairing = publishes(&out, "tower/gateway/pairing");
    let p: payload::Pairing = serde_json::from_slice(pairing.last().unwrap()).unwrap();
    assert_eq!(p.joined.as_deref(), Some("0x0000cd34"));
    assert!(
        e.pending_mgmt.iter().any(|p| matches!(p.op, OpKind::NodeList)),
        "the registry mirror is refreshed"
    );
    assert!(e.nodes.iter().any(|n| n.entry.addr == 0xCD34), "mirrored at once");
    // Reported once: a duplicate of the same answer is stale.
    let out = reply(&mut e, req_id, MgmtResult::Ok, &paired);
    assert!(out.is_empty(), "{out:?}");
}

#[test]
fn late_window_expiry_after_the_host_gave_up_is_silent() {
    let mut e = engine();
    let req_id = open_ota(&mut e, 5);
    for _ in 0..(5 + PAIRING_SLACK_S) {
        let _ = e.handle(Input::Tick);
    }
    let out = reply(&mut e, req_id, MgmtResult::Timeout, &[]);
    assert!(out.is_empty(), "the expiry only confirms the timeout: {out:?}");
}

#[test]
fn ota_joined_node_is_mirrored_before_the_list_refresh() {
    // The joined node's first NodeInfo races the NodeList refresh: it must not be
    // dropped as unregistered (that would also skip the auto-name).
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-ota","op":"pairing_open","params":{"window":5}}"#,
    ));
    let (req_id, _) = out.iter().find_map(sent_op).unwrap();
    let joined = postcard::to_stdvec(&Paired { addr: 0xCD34 }).unwrap();
    let _ = reply(&mut e, req_id, MgmtResult::Ok, &joined);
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
        node_addr: 0xCD34,
        counter: 1,
        rssi: -60,
        lqi: 30,
        data: env[..n].to_vec(),
    })));
    // Queued behind the registry refresh the join triggered (one request at a time).
    assert!(
        out.iter().find_map(sent_op).is_none(),
        "the refresh holds the slot"
    );
    let op = queued_ops(&e)
        .into_iter()
        .find(|o| matches!(o, MgmtOp::NodeUpdate { .. }))
        .expect("auto-name NodeUpdate");
    assert!(names(&op, "button:0"), "{op:?}");
}

/// `nodes add --name` renames the node right after the join, while the join's registry
/// refresh (which still lists it unnamed) is in flight; the node's first `NodeInfo` then
/// lands before the rename is answered. Found on the bench: the auto-name went out after
/// the rename and overwrote it.
#[test]
fn a_rename_right_after_the_join_is_not_auto_named_over() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-ota","op":"pairing_open","params":{"window":5}}"#,
    ));
    let (req_id, _) = out.iter().find_map(sent_op).unwrap();
    let joined = postcard::to_stdvec(&Paired { addr: 0xCD34 }).unwrap();
    let out = reply(&mut e, req_id, MgmtResult::Ok, &joined);
    let (list_id, op) = out.iter().find_map(sent_op).expect("the join's registry refresh");
    assert!(matches!(op, MgmtOp::NodeList { .. }), "{op:?}");
    let _ = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-ren","op":"node_rename","params":{"addr":"0x0000cd34","name":"porch"}}"#,
    ));
    // The refresh answers with the registry as it was before the rename.
    let registry = [
        node_entry_record(0xAB12, "kitchen", Class::Listening),
        node_entry_record(0xCD34, "", Class::Listening),
    ];
    let out = reply_all(&mut e, list_id, &registry);
    let (update_id, op) = out.iter().find_map(sent_op).expect("the rename goes out");
    assert!(names(&op, "porch"), "{op:?}");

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
    let _ = e.handle(Input::SerialFrame(SerialMsg::Uplink(Uplink {
        node_addr: 0xCD34,
        counter: 1,
        rssi: -60,
        lqi: 30,
        data: env[..n].to_vec(),
    })));
    assert!(
        !queued_ops(&e).iter().any(|op| names(op, "button:0")),
        "no auto-name behind the rename: {:?}",
        queued_ops(&e)
    );
    // Answer everything that goes out from here (the rename, the flags update the info
    // queued, their refreshes) as the device would; nothing may auto-name the node.
    let mut out = reply(&mut e, update_id, MgmtResult::Ok, &[]);
    assert!(rpc_rsp(&out, "u-ren").ok);
    let registry = [
        node_entry_record(0xAB12, "kitchen", Class::Listening),
        node_entry_record(0xCD34, "porch", Class::Sleeping),
    ];
    for _ in 0..8 {
        let Some((id, op)) = out.iter().find_map(sent_op) else {
            break;
        };
        assert!(!names(&op, "button:0"), "auto-named over the rename: {op:?}");
        let listed = matches!(op, MgmtOp::NodeList { .. });
        out = reply_all(&mut e, id, if listed { &registry } else { &[] });
    }
    let _ = e.handle(Input::SerialFrame(SerialMsg::Uplink(Uplink {
        node_addr: 0xCD34,
        counter: 2,
        rssi: -60,
        lqi: 30,
        data: env[..n].to_vec(),
    })));
    assert!(queued_ops(&e).is_empty(), "{:?}", queued_ops(&e));
    assert_eq!(
        e.nodes
            .iter()
            .find(|n| n.entry.addr == 0xCD34)
            .unwrap()
            .entry
            .name,
        "porch"
    );
}

/// A cancelled window stays the dongle's until it answers the cancelled `PairingOpen`: a new
/// `pairing_open` is refused until then, and once that answer is in, a new window opens and
/// shows on `gateway/pairing`.
#[test]
fn a_window_from_before_is_closed() {
    let mut e = engine();
    let closes = |ops: &[MgmtOp<'_>]| {
        ops.iter()
            .filter(|op| matches!(op, MgmtOp::PairingCancel))
            .count()
    };
    let out = e.start();
    assert_eq!(closes(&all_ops(&e, &out)), 1, "one of a bridge that ran before");
    answer_all(&mut e, &[node_entry_record(0xAB12, "kitchen", Class::Listening)]);

    let _ = open_ota(&mut e, 600);
    let out = e.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    assert_eq!(
        code(&rpc_rsp(&out, "u-ota").error),
        Some(ErrorCode::GatewayOffline)
    );
    assert_eq!(last_pairing(&out).state, PairingState::Idle);
    let out = e.handle(Input::SerialUp);
    assert_eq!(closes(&all_ops(&e, &out)), 1, "one of before the link dropped");
}

/// A bridge that stops closes its pairing window, as nobody would see who joins, and answers who opened it.
#[test]
fn a_stopped_bridge_closes_its_window() {
    let paired = || {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
        e
    };
    let out = paired().handle(Input::Stop(Leave::Everything));
    assert!(out.iter().find_map(sent_op).is_none(), "none is open: {out:?}");
    let mut e = paired();
    let _ = open_ota(&mut e, 600);
    let out = e.handle(Input::Stop(Leave::Everything));
    let (_, op) = out.iter().find_map(sent_op).expect("the window is cancelled");
    assert!(matches!(op, MgmtOp::PairingCancel), "{op:?}");
    assert_eq!(last_pairing(&out).state, PairingState::Idle);
    assert_eq!(
        code(&rpc_rsp(&out, "u-ota").error),
        Some(ErrorCode::GatewayOffline)
    );
}

/// The last `gateway/pairing` message in `out`.
fn last_pairing(out: &[Output]) -> payload::Pairing {
    let raw = publishes(out, "tower/gateway/pairing");
    serde_json::from_slice(raw.last().expect("a pairing message")).unwrap()
}

#[test]
fn a_new_pairing_window_waits_for_the_cancelled_one_to_close() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-a","op":"pairing_open","params":{"window":30}}"#,
    ));
    let (open_a, _) = out.iter().find_map(sent_op).unwrap();
    let _ = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-c","op":"pairing_cancel"}"#,
    ));
    let mut cancel = None;
    for _ in 0..PAIRING_PICKUP_TICKS {
        cancel = cancel.or(e.handle(Input::Tick).iter().find_map(sent_op));
    }
    let (cancel, op) = cancel.expect("the cancel goes out after the pickup");
    assert!(matches!(op, MgmtOp::PairingCancel { .. }), "{op:?}");
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-b","op":"pairing_open","params":{"window":30}}"#,
    ));
    assert!(!rpc_rsp(&out, "u-b").ok, "window A is still open on the dongle");
    // The dongle takes the cancel: window A resolves unjoined, then the cancel is acked.
    let out = reply(&mut e, open_a, MgmtResult::Timeout, &[]);
    assert!(rpc_rsp(&out, "u-a").result["joined"].is_null());
    let out = reply(&mut e, cancel, MgmtResult::Ok, &[]);
    assert!(rpc_rsp(&out, "u-c").ok);
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-b2","op":"pairing_open","params":{"window":30}}"#,
    ));
    assert!(
        out.iter()
            .filter_map(sent_op)
            .any(|(_, op)| matches!(op, MgmtOp::PairingOpen { .. }))
    );
    let pairing = publishes(&out, "tower/gateway/pairing");
    let p: payload::Pairing = serde_json::from_slice(pairing.last().unwrap()).unwrap();
    assert_eq!((p.state, p.remaining), (PairingState::Open, Some(30)));
}
