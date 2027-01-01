//! The remote shell, from the line to the end of its reply.

use super::*;

/// The node's `queued` counts a shell line while it is on the gateway: it goes down when the
/// node takes it (or its first reply chunk proves it did), once, and the node is published
/// again then, not only at the gateway's next listing.
#[test]
fn a_shell_line_counts_as_queued_until_the_node_takes_it() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 9, "u-1", "help");
    let out = e.handle(mqtt_in(
        "tower/nodes/0x0000ab12/shell/req",
        br#"{"id":"u-2","line":"status"}"#,
    ));
    let (req, _) = sent_pushes(&out)[0].clone();
    let _ = reply(
        &mut e,
        req,
        MgmtResult::Ok,
        &postcard::to_stdvec(&QueueId { item: 10 }).unwrap(),
    );
    assert_eq!(e.node_payloads()[0].queued, 2);
    let node_queued = |out: &[Output]| -> Vec<u32> {
        publishes(out, "tower/nodes/0x0000ab12")
            .iter()
            .map(|raw| serde_json::from_slice::<payload::Node>(raw).unwrap().queued)
            .collect()
    };

    // What the front ends are told last says the same as the node's last message.
    let agree = |out: &[Output]| {
        let told = out.iter().rev().find_map(|o| match o {
            Output::Event(Event::Registry(nodes)) => Some(nodes[0].queued),
            _ => None,
        });
        assert_eq!(told, node_queued(out).last().copied(), "{out:?}");
    };

    // The first line's reply begins before its `TxOutcome::Delivered` (the node's ACK was lost):
    // it left the queue.
    let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 0, false, "a");
    assert_eq!(node_queued(&out), [1]);
    agree(&out);
    // Its late report does not count it again.
    let out = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 9,
        outcome: TxOutcome::Delivered,
        ack_rssi: None,
    })));
    assert!(node_queued(&out).is_empty(), "{out:?}");
    assert_eq!(e.node_payloads()[0].queued, 1);
    // The reply ends: the node is published, the second line still queued.
    let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 1, true, "b");
    assert_eq!(node_queued(&out), [1]);

    // The second line delivered, then answered: nothing is queued any more.
    let out = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 10,
        outcome: TxOutcome::Delivered,
        ack_rssi: None,
    })));
    assert_eq!(
        node_queued(&out),
        [0],
        "delivered and awaiting the reply is not queued"
    );
    agree(&out);
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let reply = NodeMsg::Shell(ShellResponse {
        cmd_id: 2,
        chunk: 0,
        end: Some(ShellResult::Ok),
        text: "c",
    });
    let n = radio::encode_node_msg(&reply, &mut env).unwrap();
    let out = e.handle(Input::SerialFrame(SerialMsg::Uplink(Uplink {
        node_addr: 0xAB12,
        counter: 2, // after the first reply's two chunks
        rssi: -60,
        lqi: 30,
        data: env[..n].to_vec(),
    })));
    assert_eq!(node_queued(&out), [0]);
}

#[test]
fn shell_req_roundtrip_queue_and_chunks() {
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Sleeping);
    // 1. MQTT shell request → QueuePush.
    let out = e.handle(Input::MqttIn {
        topic: "tower/nodes/0x0000ab12/shell/req".into(),
        payload: serde_json::to_vec(&payload::ShellReq {
            id: "u-1".into(),
            line: "led on".into(),
            ttl: 0,
        })
        .unwrap(),
        retain: false,
    });
    let (req_id, op) = out.iter().find_map(sent_op).expect("QueuePush goes out");
    assert!(matches!(op, MgmtOp::QueuePush { .. }), "{op:?}");
    // 2. QueueId reply → retained pending mirror.
    let qid = postcard::to_stdvec(&QueueId { item: 9 }).unwrap();
    let out = reply(&mut e, req_id, MgmtResult::Ok, &qid);
    let line = Queued {
        r#ref: Some(9),
        state: QueueState::Queued,
        what: payload::Command::Shell {
            id: "u-1".into(),
            line: "led on".into(),
        },
    };
    assert_eq!(queue_told(&out), [line]);
    // 3. The node's reply chunks → shell/rsp; done clears pending.
    let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
    let n = radio::encode_node_msg(
        &NodeMsg::Shell(ShellResponse {
            cmd_id: 1, // first allocated cmd_id
            chunk: 0,
            end: Some(ShellResult::Ok),
            text: "ok",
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
    let rsp_raw = publishes(&out, "tower/nodes/0x0000ab12/shell/rsp");
    assert_eq!(rsp_raw.len(), 1);
    let rsp: payload::ShellRsp = serde_json::from_slice(rsp_raw[0]).unwrap();
    assert_eq!(
        (rsp.id.as_str(), rsp.text.as_str(), rsp.done),
        ("u-1", "ok", true)
    );
    // Pending mirror emptied.
    assert!(queue_told(&out).is_empty());
}

#[test]
fn shell_lost_chunk_marks_truncated() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 9, "u-1", "/log tail");
    // Chunk 0 arrives cleanly (cmd_id 1 = the first allocated shell cmd_id).
    let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 0, false, "aa");
    let rsp = last_shell_rsp(&out);
    assert_eq!((rsp.chunk, rsp.text.as_str(), rsp.truncated), (0, "aa", false));
    // Chunk 1 was CRC-dropped: chunk 2 (last) opens a gap → truncated, but the text that
    // did arrive is still delivered.
    let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 2, true, "cc");
    let rsp = last_shell_rsp(&out);
    assert_eq!((rsp.chunk, rsp.text.as_str(), rsp.done), (2, "cc", true));
    assert!(
        rsp.truncated,
        "a chunk-index gap must flag the response truncated"
    );
}

#[test]
fn a_reply_to_an_unconfirmed_downlink_drops_it_from_the_queue() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
    // The node's ACK of the downlink was lost: the gateway keeps the item for a retry.
    let out = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 9,
        outcome: TxOutcome::NotDelivered,
        ack_rssi: None,
    })));
    assert!(drops_queued(&e, &out).is_empty());
    // Its reply proves the delivery: the item is dropped, once, and the reply still
    // completes the dialog.
    let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 0, false, "aa");
    let dropped = drops_queued(&e, &out);
    assert_eq!(dropped.len(), 1, "{dropped:?}");
    assert!(
        matches!(
            dropped[0],
            MgmtOp::QueueDrop {
                node_addr: 0xAB12,
                item: Some(9)
            }
        ),
        "{dropped:?}"
    );
    assert_eq!(last_shell_rsp(&out).text, "aa");
    let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 1, true, "bb");
    assert!(drops_queued(&e, &out).is_empty(), "the drop is not repeated");
    let rsp = last_shell_rsp(&out);
    assert!(rsp.done && !rsp.truncated);
}

#[test]
fn a_reply_to_a_confirmed_downlink_drops_nothing() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
    let _ = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 9,
        outcome: TxOutcome::Delivered,
        ack_rssi: Some(-50),
    })));
    let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 0, true, "aa");
    assert!(drops_queued(&e, &out).is_empty(), "the gateway already popped it");
}

#[test]
fn tx_expired_fails_pending_shell_and_clears_it() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
    // The gateway reports the queue item's TTL expired before it could be delivered.
    let out = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 9,
        outcome: TxOutcome::Expired,
        ack_rssi: None,
    })));
    let rsp = last_shell_rsp(&out);
    assert!(rsp.done);
    assert_eq!(code(&rsp.error), Some(ErrorCode::Expired));
    // The pending mirror is cleared.
    assert!(queue_told(&out).is_empty());
}

#[test]
fn tx_delivered_then_reply_timeout() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 9, "u-1", "/x");
    // Delivered (node ACKed): the pending stays; we now await the node's shell reply.
    let out = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 9,
        outcome: TxOutcome::Delivered,
        ack_rssi: Some(-50),
    })));
    assert!(
        publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").is_empty(),
        "delivery alone must not answer the dialog"
    );
    // No reply within SHELL_REPLY_TIMEOUT_TICKS → a terminal timeout error.
    let mut timed_out = None;
    for _ in 0..=SHELL_REPLY_TIMEOUT_TICKS {
        let out = e.handle(Input::Tick);
        if !publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").is_empty() {
            timed_out = Some(last_shell_rsp(&out));
        }
    }
    let rsp = timed_out.expect("a delivered-but-unanswered command must time out");
    assert!(rsp.done);
    assert_eq!(code(&rsp.error), Some(ErrorCode::NoAnswer));
}

#[test]
fn unanswered_enqueue_fails_the_shell_dialog() {
    // QueuePush carries no RPC id; its timeout used to vanish silently.
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
    let out = e.handle(mqtt_in(
        "tower/nodes/0x0000ab12/shell/req",
        br#"{"id":"u-q","line":"x"}"#,
    ));
    assert!(out.iter().find_map(sent_op).is_some());
    let mut failed = None;
    for _ in 0..=MGMT_TIMEOUT_TICKS {
        let out = e.handle(Input::Tick);
        if !publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").is_empty() {
            failed = Some(last_shell_rsp(&out));
        }
    }
    let rsp = failed.expect("a terminal shell/rsp error");
    assert_eq!(rsp.id, "u-q");
    assert!(rsp.done);
    let error = rsp.error.unwrap();
    assert_eq!(error.code, ErrorCode::NoAnswer);
    assert!(error.message.starts_with("not queued: "), "{error}");
    assert!(
        e.pending_mgmt.iter().any(|p| matches!(p.op, OpKind::QueueSync)),
        "a queue resync follows, to drop the item if only the reply was lost"
    );
}

#[test]
fn undelivered_pending_expires_without_a_report() {
    // No TxOutcome::Expired ever arrives (missed reboot / link drop): the TTL backstop fires.
    let mut e = engine();
    with_node(&mut e, 0xAB12, "kitchen", Class::Sleeping);
    let out = e.handle(mqtt_in(
        "tower/nodes/0x0000ab12/shell/req",
        br#"{"id":"u-t","line":"x","ttl":5}"#,
    ));
    let (req_id, _) = out.iter().find_map(sent_op).unwrap();
    let _ = reply(
        &mut e,
        req_id,
        MgmtResult::Ok,
        &postcard::to_stdvec(&QueueId { item: 4 }).unwrap(),
    );
    let mut failed = None;
    for _ in 0..(5 + SHELL_TTL_GRACE_TICKS + 1) {
        let out = e.handle(Input::Tick);
        if !publishes(&out, "tower/nodes/0x0000ab12/shell/rsp").is_empty() {
            failed = Some(last_shell_rsp(&out));
        }
    }
    let rsp = failed.expect("the pending entry must not live forever");
    assert_eq!(code(&rsp.error), Some(ErrorCode::Expired));
}

/// A long streamed reply keeps its dialog alive: every arriving chunk restarts the reply
/// timeout, which only ends a reply the node has gone quiet on.
#[test]
fn a_streaming_reply_is_not_cut_while_its_chunks_keep_coming() {
    let mut e = engine();
    queue_shell(&mut e, 0xAB12, 9, "u-1", "/log tail");
    let _ = e.handle(Input::SerialFrame(SerialMsg::Gateway(GatewayEvent::Downlink {
        node_addr: 0xAB12,
        item: 9,
        outcome: TxOutcome::Delivered,
        ack_rssi: None,
    })));
    let rsp = "tower/nodes/0x0000ab12/shell/rsp";
    for chunk in 0..3 {
        for _ in 0..SHELL_REPLY_TIMEOUT_TICKS - 1 {
            assert!(
                publishes(&e.handle(Input::Tick), rsp).is_empty(),
                "cut mid-stream"
            );
        }
        let out = shell_chunk_uplink(&mut e, 0xAB12, 1, chunk, false, "aa");
        assert!(last_shell_rsp(&out).error.is_none());
    }
    let out = shell_chunk_uplink(&mut e, 0xAB12, 1, 3, true, "bb");
    let last = last_shell_rsp(&out);
    assert!(last.done && last.error.is_none() && !last.truncated, "{last:?}");
}

/// A refused enqueue ends the dialog with why the dongle did not take it.
#[test]
fn a_refused_enqueue_ends_the_dialog() {
    for (result, why) in [
        (MgmtResult::Full, ErrorCode::Full),
        (MgmtResult::Busy, ErrorCode::Busy),
        (MgmtResult::NotFound, ErrorCode::UnknownNode),
    ] {
        let mut e = engine();
        with_node(&mut e, 0xAB12, "kitchen", Class::Listening);
        let out = e.handle(mqtt_in(
            "tower/nodes/0x0000ab12/shell/req",
            br#"{"id":"u-q","line":"x"}"#,
        ));
        let (req_id, _) = out.iter().find_map(sent_op).unwrap();
        let out = reply(&mut e, req_id, result, &[]);
        let rsp = last_shell_rsp(&out);
        assert!(rsp.done);
        assert_eq!((rsp.ok, code(&rsp.error)), (Some(false), Some(why)));
    }
}
