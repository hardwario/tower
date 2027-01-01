//! The radio application envelope (`src/radio.rs`): its layout (`RADIO_TAG` then the postcard
//! body), the MTU budget of the largest messages, the guards (a foreign tag, a tail, an over-MTU
//! encode), and a round trip of every `NodeMsg` / `NodeCmd` variant.
//!
//! No byte goldens of the schema: it is identified by `RADIO_TAG`, which follows any change to
//! it (only the node firmware and the host decode it; every end rebuilds from the same checkout).

use tower_protocol::props::Class;
use tower_protocol::radio::*;
use tower_protocol::{Error, ShellResponse, ShellResult};

fn enc_msg(m: &NodeMsg) -> Vec<u8> {
    let mut buf = [0u8; MAX_RADIO_PAYLOAD];
    let n = encode_node_msg(m, &mut buf).unwrap();
    buf[..n].to_vec()
}

fn enc_cmd(c: &NodeCmd) -> Vec<u8> {
    let mut buf = [0u8; MAX_RADIO_PAYLOAD];
    let n = encode_node_cmd(c, &mut buf).unwrap();
    buf[..n].to_vec()
}

/// An envelope is the 2-byte tag (little-endian) followed by exactly the postcard body.
#[test]
fn envelope_is_the_tag_then_the_postcard_body() {
    let m = NodeMsg::Event {
        table_mark: 0x5A17,
        id: 16,
        value: 2,
        count: 42,
    };
    let bytes = enc_msg(&m);
    assert_eq!(ENVELOPE_HDR, 2);
    assert_eq!(bytes[..2], RADIO_TAG.to_le_bytes());
    let mut body = [0u8; MAX_RADIO_PAYLOAD];
    let body = postcard::to_slice(&m, &mut body).unwrap();
    assert_eq!(&bytes[2..], &body[..]);

    let c = NodeCmd::Shell {
        epoch: 7,
        cmd_id: 9,
        line: "/system reboot",
    };
    let bytes = enc_cmd(&c);
    assert_eq!(bytes[..2], RADIO_TAG.to_le_bytes());
    let mut body = [0u8; MAX_RADIO_PAYLOAD];
    let body = postcard::to_slice(&c, &mut body).unwrap();
    assert_eq!(&bytes[2..], &body[..]);
}

// --- capacity: everything fits the radio MTU -------------------------------------

/// A shell chunk at the full `RADIO_SHELL_CHUNK` budget, worst-case metadata.
#[test]
fn max_shell_chunk_fits_the_mtu() {
    let text: String = "x".repeat(RADIO_SHELL_CHUNK);
    let m = NodeMsg::Shell(ShellResponse {
        cmd_id: u16::MAX,
        chunk: u16::MAX,
        end: Some(ShellResult::Failed),
        text: &text,
    });
    let mut buf = [0u8; MAX_RADIO_PAYLOAD];
    encode_node_msg(&m, &mut buf).expect("max shell chunk must fit the radio MTU");
}

/// A `NodeCmd::Shell` line at the `RADIO_SHELL_CHUNK` budget.
#[test]
fn max_shell_line_fits_the_mtu() {
    let line: String = "y".repeat(RADIO_SHELL_CHUNK);
    let c = NodeCmd::Shell {
        epoch: u32::MAX,
        cmd_id: u16::MAX,
        line: &line,
    };
    let mut buf = [0u8; MAX_RADIO_PAYLOAD];
    encode_node_cmd(&c, &mut buf).expect("max shell line must fit the radio MTU");
}

/// A `NodeInfo` at the documented name/version budgets (24 + 8 bytes).
#[test]
fn max_node_info_fits_the_mtu() {
    let name: String = "n".repeat(24);
    let ver: String = "v".repeat(8);
    let m = NodeMsg::Info(NodeInfo {
        firmware_name: &name,
        firmware_version: &ver,
        session_id: u32::MAX,
        class: Class::Sleeping,
        wants_time: true,
        table: u32::MAX,
    });
    let mut buf = [0u8; MAX_RADIO_PAYLOAD];
    encode_node_msg(&m, &mut buf).expect("max NodeInfo must fit the radio MTU");
}

/// The last piece of the longest table there can be.
#[test]
fn max_table_piece_fits_the_mtu() {
    let m = NodeMsg::Table {
        from: (tower_protocol::table::MAX_TABLE - 1) as u16,
        last: true,
        data: &[0xFF; RADIO_TABLE_CHUNK],
    };
    let mut buf = [0u8; MAX_RADIO_PAYLOAD];
    let n = encode_node_msg(&m, &mut buf).expect("a table piece must fit the radio MTU");
    assert_eq!(n, MAX_RADIO_PAYLOAD, "no room is left unused");
}

/// A full `Report` of the widest values, and the widest `Event`, `Set` and `Time`.
#[test]
fn max_report_and_commands_fit_the_mtu() {
    let mut items = heapless::Vec::new();
    for id in 0..MAX_REPORT as u8 {
        items.push((u8::MAX - id, i32::MIN)).unwrap();
    }
    let mut buf = [0u8; MAX_RADIO_PAYLOAD];
    encode_node_msg(
        &NodeMsg::Report {
            table_mark: u16::MAX,
            values: items,
        },
        &mut buf,
    )
    .expect("a full report must fit the radio MTU");
    let e = NodeMsg::Event {
        table_mark: u16::MAX,
        id: u8::MAX,
        value: i32::MIN,
        count: u32::MAX,
    };
    encode_node_msg(&e, &mut buf).expect("an event must fit");
    encode_node_cmd(
        &NodeCmd::Set {
            table_mark: u16::MAX,
            id: u8::MAX,
            value: i32::MIN,
        },
        &mut buf,
    )
    .expect("a set must fit");
    let t = NodeCmd::Time {
        unix: u32::MAX,
        utc_offset_min: i16::MIN,
    };
    encode_node_cmd(&t, &mut buf).expect("a time sync must fit");
}

// --- envelope guards --------------------------------------------------------------

/// A foreign tag surfaces as `SchemaMismatch { got }`, never a mis-decode; too short for the tag
/// is `TooShort`.
#[test]
fn foreign_tag_is_rejected() {
    let mut bytes = enc_msg(&NodeMsg::Event {
        table_mark: 0x5A17,
        id: 0,
        value: 1,
        count: 1,
    });
    let forged = RADIO_TAG ^ 0x0100;
    bytes[..2].copy_from_slice(&forged.to_le_bytes());
    assert_eq!(
        decode_node_msg(&bytes),
        Err(Error::SchemaMismatch { got: forged })
    );
    let mut cmd = enc_cmd(&NodeCmd::Shell {
        epoch: 1,
        cmd_id: 2,
        line: "x",
    });
    cmd[..2].copy_from_slice(&forged.to_le_bytes());
    assert_eq!(decode_node_cmd(&cmd), Err(Error::SchemaMismatch { got: forged }));
    assert_eq!(decode_node_msg(&[]), Err(Error::TooShort));
    assert_eq!(
        decode_node_msg(&RADIO_TAG.to_le_bytes()[..1]),
        Err(Error::TooShort)
    );
    let mut tiny = [0u8; 1];
    assert_eq!(
        encode_node_msg(
            &NodeMsg::Report {
                table_mark: 0,
                values: heapless::Vec::new()
            },
            &mut tiny
        ),
        Err(Error::Overflow)
    );
}

/// An envelope from the last tree that led with a one-byte schema version (there a
/// `NodeMsg::Button { Click, 42 }` was `[0x02, 0x01, 0x02, 0x2a]`) is refused on its tag.
#[test]
fn a_version_byte_envelope_from_an_older_tree_is_refused() {
    let old = [0x02, 0x01, 0x02, 0x2a];
    assert_ne!(RADIO_TAG, 0x0102);
    assert_eq!(decode_node_msg(&old), Err(Error::SchemaMismatch { got: 0x0102 }));
}

/// Trailing bytes after a valid body are `Malformed` for both directions: postcard's
/// `from_bytes` would silently ignore them, half-reading a node built from another schema. The
/// net layer delivers the exact payload length, so a legitimate envelope never has a tail.
#[test]
fn trailing_bytes_are_malformed() {
    let mut msg = enc_msg(&NodeMsg::Event {
        table_mark: 0x5A17,
        id: 16,
        value: 3,
        count: 7,
    });
    assert!(decode_node_msg(&msg).is_ok());
    msg.push(0);
    assert_eq!(decode_node_msg(&msg), Err(Error::Malformed));

    let mut cmd = enc_cmd(&NodeCmd::Shell {
        epoch: 42,
        cmd_id: 3,
        line: "/led on",
    });
    assert!(decode_node_cmd(&cmd).is_ok());
    cmd.push(0);
    assert_eq!(decode_node_cmd(&cmd), Err(Error::Malformed));
}

/// An oversize encode is rejected, not truncated, even into a roomier buffer.
#[test]
fn over_mtu_encode_is_rejected() {
    let text: String = "z".repeat(MAX_RADIO_PAYLOAD); // envelope overhead pushes it past
    let m = NodeMsg::Shell(ShellResponse {
        cmd_id: 0,
        chunk: 0,
        end: Some(ShellResult::Ok),
        text: &text,
    });
    let mut big = [0u8; 256];
    assert_eq!(encode_node_msg(&m, &mut big), Err(Error::Encode));
}

/// The MTU is inclusive: an envelope of exactly `MAX_RADIO_PAYLOAD` bytes is encoded (and
/// decodes back), one byte more is refused, both ways and whatever the buffer's size.
#[test]
fn an_envelope_of_exactly_the_mtu_is_accepted() {
    let chunk = |len: usize| "m".repeat(len);
    let mut big = [0u8; 256];
    // The longest shell chunk text that still encodes: its envelope is the MTU to the byte.
    let mut longest = 0;
    for len in 0..=MAX_RADIO_PAYLOAD {
        let text = chunk(len);
        let m = NodeMsg::Shell(ShellResponse {
            cmd_id: 1,
            chunk: 0,
            end: Some(ShellResult::Ok),
            text: &text,
        });
        match encode_node_msg(&m, &mut big) {
            Ok(n) => {
                assert!(n <= MAX_RADIO_PAYLOAD);
                assert_eq!(decode_node_msg(&big[..n]).unwrap(), m);
                longest = n;
            }
            Err(e) => {
                assert_eq!(e, Error::Encode);
                break;
            }
        }
    }
    assert_eq!(longest, MAX_RADIO_PAYLOAD, "the bound is inclusive");

    let mut longest = 0;
    for len in 0..=MAX_RADIO_PAYLOAD {
        let line = chunk(len);
        let c = NodeCmd::Shell {
            epoch: 1,
            cmd_id: 1,
            line: &line,
        };
        match encode_node_cmd(&c, &mut big) {
            Ok(n) => {
                assert_eq!(decode_node_cmd(&big[..n]).unwrap(), c);
                longest = n;
            }
            Err(e) => {
                assert_eq!(e, Error::Encode);
                break;
            }
        }
    }
    assert_eq!(longest, MAX_RADIO_PAYLOAD);
}

/// The two-byte tag is the whole header. A buffer with room for the tag alone is not too small
/// for it (the body then fails to encode); an envelope that is the tag alone is long enough to
/// have its tag checked: a foreign one is a schema mismatch, ours is a body that is missing.
#[test]
fn a_tag_only_envelope_is_checked_like_any_other() {
    let mut room_for_the_tag = [0u8; ENVELOPE_HDR];
    assert_eq!(
        encode_node_msg(
            &NodeMsg::Report {
                table_mark: 0,
                values: heapless::Vec::new()
            },
            &mut room_for_the_tag
        ),
        Err(Error::Encode)
    );
    assert_eq!(
        encode_node_cmd(&NodeCmd::Describe, &mut room_for_the_tag),
        Err(Error::Encode)
    );
    let forged = RADIO_TAG ^ 0x0001;
    assert_eq!(
        decode_node_msg(&forged.to_le_bytes()),
        Err(Error::SchemaMismatch { got: forged })
    );
    assert_eq!(
        decode_node_cmd(&forged.to_le_bytes()),
        Err(Error::SchemaMismatch { got: forged })
    );
    assert_eq!(decode_node_msg(&RADIO_TAG.to_le_bytes()), Err(Error::Malformed));
    assert_eq!(decode_node_cmd(&RADIO_TAG.to_le_bytes()), Err(Error::Malformed));
}

/// Every variant round-trips through encode → decode.
#[test]
fn every_variant_roundtrips() {
    let mut report = heapless::Vec::new();
    report
        .extend_from_slice(&[(0, -1234), (17, 1), (20, 2_000_000)])
        .unwrap();
    let msgs = [
        NodeMsg::Info(NodeInfo {
            firmware_name: "radio_button",
            firmware_version: "v0.1.0",
            session_id: 3,
            class: Class::Sleeping,
            wants_time: false,
            table: 0,
        }),
        NodeMsg::Info(NodeInfo {
            firmware_name: "radio_actuator",
            firmware_version: "v1.2.3",
            session_id: 77,
            class: Class::Listening,
            wants_time: true,
            table: 0x1234_5678,
        }),
        NodeMsg::Report {
            table_mark: 0x5A17,
            values: report,
        },
        NodeMsg::Report {
            table_mark: 0,
            values: heapless::Vec::new(),
        },
        NodeMsg::Event {
            table_mark: 0x5A17,
            id: 16,
            value: 2,
            count: 3,
        },
        NodeMsg::Event {
            table_mark: 0x5A17,
            id: 17,
            value: -1,
            count: u32::MAX,
        },
        NodeMsg::Shell(ShellResponse {
            cmd_id: 300,
            chunk: 2,
            end: None,
            text: "hi",
        }),
        NodeMsg::Table {
            from: 0,
            last: false,
            data: &[7; RADIO_TABLE_CHUNK],
        },
        NodeMsg::Table {
            from: 640,
            last: true,
            data: &[],
        },
    ];
    for m in &msgs {
        let mut buf = [0u8; MAX_RADIO_PAYLOAD];
        let n = encode_node_msg(m, &mut buf).unwrap();
        assert_eq!(&decode_node_msg(&buf[..n]).unwrap(), m);
    }
    let cmds = [
        NodeCmd::Shell {
            epoch: 42,
            cmd_id: 3,
            line: "/led on",
        },
        NodeCmd::Set {
            table_mark: 0x5A17,
            id: 16,
            value: 1,
        },
        NodeCmd::Set {
            table_mark: 0x5A17,
            id: 3,
            value: -50,
        },
        NodeCmd::Time {
            unix: 1_794_200_000,
            utc_offset_min: 60,
        },
        NodeCmd::Describe,
        NodeCmd::Table { from: 0 },
        NodeCmd::Table { from: 1_300 },
    ];
    for c in &cmds {
        let mut buf = [0u8; MAX_RADIO_PAYLOAD];
        let n = encode_node_cmd(c, &mut buf).unwrap();
        assert_eq!(&decode_node_cmd(&buf[..n]).unwrap(), c);
    }
}
