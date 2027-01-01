//! The requests to the dongle: one at a time, and what becomes of those nobody answers.

use super::*;

#[test]
fn mgmt_timeout_fails_the_rpc() {
    let mut e = engine();
    let out = e.handle(Input::MqttIn {
        topic: "tower/gateway/cmd".into(),
        payload: br#"{"id":"u-3","op":"node_list"}"#.to_vec(),
        retain: false,
    });
    assert!(out.iter().find_map(sent_op).is_some());
    let mut failed = false;
    for _ in 0..(MGMT_TIMEOUT_TICKS + 1) {
        let out = e.handle(Input::Tick);
        if !publishes(&out, "tower/gateway/rsp/u-3").is_empty() {
            failed = true;
        }
    }
    assert!(failed, "the pending RPC must fail after the timeout ticks");
}

#[test]
fn serial_down_fails_requests_immediately() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let _ = e.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    let out = e.handle(mqtt_in(
        "tower/nodes/0x0000ab12/shell/req",
        br#"{"id":"u-s","line":"x"}"#,
    ));
    assert!(
        !out.iter().any(|o| matches!(o, Output::SerialSend(_))),
        "frame would be dropped"
    );
    let rsp = last_shell_rsp(&out);
    assert_eq!(code(&rsp.error), Some(ErrorCode::GatewayOffline));
    let out = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-l","op":"node_list"}"#));
    assert_eq!(code(&rpc_rsp(&out, "u-l").error), Some(ErrorCode::GatewayOffline));
}

/// The dongle takes management requests through a one-deep inbox, so the engine sends one
/// at a time: the next goes out when the previous is answered or times out, a `PairingOpen`
/// (answered only when its window ends) frees the slot after `PAIRING_PICKUP_TICKS`, and a
/// serial drop fails what never went out.
#[test]
fn management_requests_go_out_one_at_a_time() {
    let mut e = engine();
    let start = e.start();
    let sent: Vec<(u16, MgmtOp<'static>)> = start.iter().filter_map(sent_op).collect();
    assert_eq!(sent.len(), 1, "{sent:?}");
    let rpc = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-q","op":"describe"}"#));
    assert!(rpc.iter().find_map(sent_op).is_none());
    // The rest wait in issue order and leave one by one, on answers or timeouts.
    let waiting = queued_ops(&e).len();
    assert_eq!(waiting, 3, "{:?}", queued_ops(&e));
    let out = reply(&mut e, sent[0].0, MgmtResult::Ok, &[]);
    assert_eq!(out.iter().filter_map(sent_op).count(), 1);
    assert_eq!(queued_ops(&e).len(), waiting - 1);
    for _ in 0..MGMT_TIMEOUT_TICKS {
        let _ = e.handle(Input::Tick);
    }
    assert_eq!(queued_ops(&e).len(), waiting - 2, "a timeout frees the slot too");
    // Drain the rest, then a PairingOpen holds the slot only for its pickup time.
    while let Some(p) = e.pending_mgmt.iter().find(|p| p.frame.is_none()) {
        let req = p.req_id;
        let _ = reply(&mut e, req, MgmtResult::Ok, &[]);
    }
    let _ = open_ota(&mut e, 30);
    let list = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-l","op":"node_list"}"#));
    assert!(list.iter().find_map(sent_op).is_none(), "waits for the pickup");
    let mut sent_after = None;
    for t in 1..=PAIRING_PICKUP_TICKS {
        let out = e.handle(Input::Tick);
        if out
            .iter()
            .filter_map(sent_op)
            .any(|(_, op)| matches!(op, MgmtOp::NodeList { .. }))
        {
            sent_after = Some(t);
            break;
        }
    }
    assert_eq!(sent_after, Some(PAIRING_PICKUP_TICKS));
    // A serial drop fails the requests that never went out, at once.
    let rpc = e.handle(mqtt_in("tower/gateway/cmd", br#"{"id":"u-d","op":"describe"}"#));
    assert!(
        rpc.iter().find_map(sent_op).is_none(),
        "queued behind the NodeList"
    );
    let out = e.handle(Input::SerialDown {
        error: "unplugged".into(),
    });
    assert!(
        !rpc_rsp(&out, "u-d").ok,
        "failed at the drop, not after a timeout"
    );
}
