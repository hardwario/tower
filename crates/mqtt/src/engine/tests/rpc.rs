//! The requests on `gateway/cmd`.

use super::*;

#[test]
fn unknown_rpc_answers_error_on_rsp_topic() {
    let mut e = engine();
    let out = e.handle(Input::MqttIn {
        topic: "tower/gateway/cmd".into(),
        payload: serde_json::to_vec(&RpcRequest {
            id: "u-9".into(),
            op: "frobnicate".into(),
            params: serde_json::Value::Null,
        })
        .unwrap(),
        retain: false,
    });
    let raw = publishes(&out, "tower/gateway/rsp/u-9");
    assert_eq!(raw.len(), 1);
    let rsp: Response = serde_json::from_slice(raw[0]).unwrap();
    assert_eq!(code(&rsp.error), Some(ErrorCode::UnknownOp));
}

/// A renewal is asked for (the answer says so, no more), shows in the node's message until the
/// dongle reports its end, and the end is told before the node's message says that it is over.
#[test]
fn a_key_renewal_shows_until_the_dongle_reports_its_end() {
    const NODE: &str = "tower/nodes/0x0000ab12";
    let renewing = |out: &[Output]| -> Vec<bool> {
        publishes(out, NODE)
            .iter()
            .map(|p| serde_json::from_slice::<payload::Node>(p).unwrap().renewing)
            .collect()
    };
    let ended = |e: &mut Engine, node_addr: u32| {
        e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::KeyRenewed {
            node_addr,
        })))
    };
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let ask = |e: &mut Engine, id: &str, result: MgmtResult| {
        let request = format!(r#"{{"id":"{id}","op":"node_key_renew","params":{{"addr":"kitchen"}}}}"#);
        let out = e.handle(Input::MqttIn {
            topic: "tower/gateway/cmd".into(),
            payload: request.into_bytes(),
            retain: false,
        });
        let (req_id, op) = out.iter().find_map(sent_op).expect("NodeKeyRenew issued");
        assert!(matches!(op, MgmtOp::NodeKeyRenew { addr: 0xAB12 }), "{op:?}");
        assert!(renewing(&out).is_empty(), "nothing is known before the answer");
        reply(e, req_id, result, &[])
    };
    // Refused: the node's message says nothing new.
    assert!(renewing(&ask(&mut e, "u-1", MgmtResult::NotFound)).is_empty());
    assert_eq!(renewing(&ask(&mut e, "u-2", MgmtResult::Ok)), [true]);
    // Of a node the registry does not have: nothing to say.
    assert!(ended(&mut e, 0xFFFF).is_empty());
    let out = ended(&mut e, 0xAB12);
    assert_eq!(renewing(&out), [false]);
    let at = |topic: &str| {
        out.iter()
            .position(|o| matches!(o, Output::Publish { topic: t, .. } if t == topic))
            .unwrap_or_else(|| panic!("{topic} is published"))
    };
    assert!(at("tower/nodes/0x0000ab12/key-renewed") < at(NODE));
}

#[test]
fn a_revealed_key_comes_in_hex_with_its_counters() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(Input::MqttIn {
        topic: "tower/gateway/cmd".into(),
        payload: br#"{"id":"u-rk","op":"node_key_reveal","params":{"addr":"0x0000ab12"}}"#.to_vec(),
        retain: false,
    });
    let (req_id, op) = out.iter().find_map(sent_op).expect("NodeKeyReveal issued");
    assert!(matches!(op, MgmtOp::NodeKeyReveal { .. }), "{op:?}");
    let key = [
        0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef, 0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07,
    ];
    let rec = postcard::to_stdvec(&tower_protocol::mgmt::NodeKey {
        addr: 0xAB12,
        key,
        tx_floor: 3073,
        rx_floor: 42,
    })
    .unwrap();
    let out = reply(&mut e, req_id, MgmtResult::Ok, &rec);
    let raw = publishes(&out, "tower/gateway/rsp/u-rk");
    assert_eq!(raw.len(), 1);
    let rsp: Response = serde_json::from_slice(raw[0]).unwrap();
    assert!(rsp.ok);
    assert_eq!(rsp.result["addr"], "0x0000ab12");
    assert_eq!(rsp.result["key"], "0123456789abcdef0001020304050607");
    // The counter history travels with the key.
    assert_eq!(rsp.result["tx_floor"], 3073);
    assert_eq!(rsp.result["rx_floor"], 42);
}

/// `node_add` hands a key's counter floors to the gateway. Both are asked for, a freshly minted key's
/// zeros too: a moved key without them would repeat its nonces.
#[test]
fn node_add_carries_the_counter_floors() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let add = |e: &mut Engine, id: &str, floors: &str| {
        let request = format!(
            r#"{{"id":"{id}","op":"node_add","params":{{"addr":"0x0000ef56","key":"00112233445566778899aabbccddeeff"{floors}}}}}"#
        );
        e.handle(mqtt_in("tower/gateway/cmd", request.as_bytes()))
    };
    let out = add(&mut e, "u-a", r#","tx_floor":3073,"rx_floor":42"#);
    let (_, op) = out.iter().find_map(sent_op).expect("NodeAdd issued");
    assert!(
        matches!(
            op,
            MgmtOp::NodeAdd {
                tx_floor: 3073,
                rx_floor: 42,
                ..
            }
        ),
        "{op:?}"
    );
    for (i, bad) in [
        "",
        r#","tx_floor":0"#,
        r#","tx_floor":"12","rx_floor":0"#,
        r#","tx_floor":-1,"rx_floor":0"#,
        r#","tx_floor":4294967296,"rx_floor":0"#,
        r#","tx_floor":1.5,"rx_floor":0"#,
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("u-b{i}");
        let out = add(&mut e, &id, bad);
        assert!(out.iter().find_map(sent_op).is_none(), "{bad} must be refused");
        assert_eq!(
            code(&rpc_rsp(&out, &id).error),
            Some(ErrorCode::BadArgument),
            "{bad}"
        );
    }
}

#[test]
fn describe_rpc_reports_band_and_channel() {
    // `nodes add --cable` provisions the node with these; without them it defaulted
    // to band 0 / channel 0 and could never reach a us915 or channel-1/2 gateway.
    let mut e = engine();
    e.gateway.band = Band::Us915;
    e.gateway.channel = 2;
    let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-d","op":"describe"}"#));
    let (req_id, _) = out.iter().find_map(sent_op).expect("Describe issued");
    // A reply that doesn't parse leaves the startup describe authoritative.
    let out = reply(&mut e, req_id, MgmtResult::Ok, &[]);
    let rsp = rpc_rsp(&out, "u-d");
    assert_eq!(rsp.result["addr"], "0x00000001");
    assert_eq!(
        (rsp.result["band"].as_str(), rsp.result["channel"].as_u64()),
        (Some("us915"), Some(2))
    );
}

#[test]
fn rpc_responses_route_by_origin_not_id() {
    let mut e = engine();
    // An MQTT client minting a TUI-looking id still gets its answer on MQTT…
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"tui-cbl-0","op":"frobnicate"}"#,
    ));
    assert!(!rpc_rsp(&out, "tui-cbl-0").ok);
    assert!(!out.iter().any(|o| matches!(o, Output::Event(Event::Rpc(_)))));
    // …and a frontend RPC with any id comes back as an event, never published.
    let out = e.handle(Input::Frontend(FrontendCmd::Rpc {
        id: "anything".into(),
        request: crate::api::Request::NodeRemove {
            addr: "nobody".into(),
        },
    }));
    assert!(
        out.iter()
            .any(|o| matches!(o, Output::Event(Event::Rpc(r)) if r.id == "anything"))
    );
    assert!(!out.iter().any(|o| matches!(o, Output::Publish { .. })));
}

/// `queue_list` lists every node's queue without an `addr`, and refuses one that names no
/// node instead of falling back to "all".
#[test]
fn queue_list_refuses_an_unknown_node() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"q-1","op":"queue_list","params":{"addr":"cellar"}}"#,
    ));
    let rsp = rpc_rsp(&out, "q-1");
    assert!(
        !rsp.ok && code(&rsp.error) == Some(ErrorCode::UnknownNode),
        "{rsp:?}"
    );
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"q-2","op":"queue_list","params":{"addr":"kitchen"}}"#,
    ));
    let (_, op) = out.iter().find_map(sent_op).expect("a named node is listed");
    assert!(
        matches!(
            op,
            MgmtOp::QueueList {
                node_addr: Some(0xAB12)
            }
        ),
        "{op:?}"
    );
}

/// `reboot` pulses the dongle's reset line and answers at once; the new session's `Hello` does
/// the rest. While the serial link is down it is refused, and nothing is pulsed.
#[test]
fn reboot_pulses_the_reset_line_only_while_the_link_is_up() {
    let mut e = engine();
    let _ = e.start();
    let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"r-1","op":"reboot"}"#));
    assert!(out.contains(&Output::SerialReset), "{out:?}");
    assert!(rpc_rsp(&out, "r-1").ok);
    let _ = e.handle(Input::SerialDown { error: "gone".into() });
    let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"r-2","op":"reboot"}"#));
    assert!(!out.contains(&Output::SerialReset), "{out:?}");
    let rsp = rpc_rsp(&out, "r-2");
    assert!(
        !rsp.ok && code(&rsp.error) == Some(ErrorCode::GatewayOffline),
        "{rsp:?}"
    );
}

/// A rename refused up front (the serial link is down) never reaches the dongle, so the
/// mirror keeps the old name.
#[test]
fn a_rename_refused_while_the_serial_link_is_down_is_not_mirrored() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let _ = e.handle(Input::SerialDown { error: "gone".into() });
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-ren","op":"node_rename","params":{"addr":"0x0000ab12","name":"porch"}}"#,
    ));
    assert!(!rpc_rsp(&out, "u-ren").ok);
    assert_eq!(e.nodes[0].entry.name, "kitchen");
    assert!(
        publishes(&out, "tower/nodes/0x0000ab12").is_empty(),
        "nothing renamed to publish"
    );
}

/// A rename needs the node in the mirror. The dongle's `NodeUpdate` replaces the flags, so the
/// host sends the node's flags with `unnamed` cleared (sent without flags, the node stayed
/// unnamed and its next heartbeat auto-named over the rename), and the duplicate-name check
/// needs the other names. Until the startup listing lands, the node is an `unknown node`.
#[test]
fn a_rename_needs_the_node_mirrored_and_clears_unnamed() {
    let mut e = engine();
    let start = e.start();
    let (list_id, _) = start.iter().find_map(sent_op).unwrap();
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-ren","op":"node_rename","params":{"addr":"0x0000cd34","name":"porch"}}"#,
    ));
    assert_eq!(code(&rpc_rsp(&out, "u-ren").error), Some(ErrorCode::UnknownNode));
    assert!(
        !queued_ops(&e)
            .iter()
            .any(|o| matches!(o, MgmtOp::NodeUpdate { .. })),
        "{:?}",
        queued_ops(&e)
    );
    let record = node_entry_record(0xCD34, "", Class::Sleeping);
    let out = reply(&mut e, list_id, MgmtResult::Ok, &record);
    drain(&mut e, out);
    let out = e.handle(mqtt_in(
        "tower/gateway/cmd",
        br#"{"id":"u-ren2","op":"node_rename","params":{"addr":"0x0000cd34","name":"porch"}}"#,
    ));
    let (_, op) = out.iter().find_map(sent_op).expect("the rename goes out");
    assert!(
        names(&op, "porch") && matches!(op, MgmtOp::NodeUpdate { class: None, .. }),
        "{op:?}"
    );
}
