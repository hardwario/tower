//! The wire values the schema tags cannot see.
//!
//! `CONSOLE_TAG` and `RADIO_TAG` follow the schema (docs/protocol.md): a field added, a variant moved or
//! renamed. A limit both ends hold to, or a part of the framing, is not in it: change one and both
//! tags stay where they are. So these values are pinned here, written out as numbers: changing one is a
//! wire change like any other (every end rebuilt from the same checkout), and it has to be made on
//! purpose.

use tower_protocol::MsgType;
use tower_protocol::mgmt::{Band, MAX_CHANNEL, MAX_NODE_NAME};
use tower_protocol::radio::{ENVELOPE_HDR, MAX_RADIO_PAYLOAD, MAX_REPORT, RADIO_SHELL_CHUNK};

/// The limits a request is checked against.
#[test]
fn limits() {
    assert_eq!(MAX_CHANNEL, 2);
    assert_eq!(MAX_NODE_NAME, 16);
}

/// The names of the bands and the values of the `band` setting are one list in one order.
#[test]
fn bands() {
    for (i, name) in tower_protocol::props::BANDS.iter().enumerate() {
        let band = Band::from_index(i as i32).unwrap();
        assert_eq!((band.name(), Band::from_name(name)), (*name, Some(band)));
    }
    assert_eq!(Band::ALL.len(), tower_protocol::props::BANDS.len());
    assert_eq!(Band::from_index(2), None);
    assert_eq!(Band::from_index(-1), None);
    assert_eq!(Band::from_name("EU868"), None);
}

/// The type byte of every console frame: target to host from 0, host to target from 16.
#[test]
fn message_type_bytes() {
    let bytes: Vec<(MsgType, u8)> = MsgType::ALL.iter().map(|&t| (t, t as u8)).collect();
    assert_eq!(
        bytes,
        [
            (MsgType::Hello, 0),
            (MsgType::Log, 1),
            (MsgType::Print, 2),
            (MsgType::Event, 3),
            (MsgType::ShellResponse, 4),
            (MsgType::ShellCompletions, 5),
            (MsgType::Dropped, 6),
            (MsgType::MgmtResponse, 7),
            (MsgType::Uplink, 8),
            (MsgType::GatewayEvent, 9),
            (MsgType::ShellCommand, 16),
            (MsgType::ShellComplete, 17),
            (MsgType::MgmtRequest, 18),
        ]
    );
    for (t, byte) in bytes {
        assert_eq!(MsgType::from_u8(byte), Some(t));
    }
}

/// The radio envelope's budget: what a node and the host size their buffers and chunk their
/// shell output by.
#[test]
fn radio_envelope_budget() {
    assert_eq!(ENVELOPE_HDR, 2);
    assert_eq!(MAX_RADIO_PAYLOAD, 74);
    assert_eq!(RADIO_SHELL_CHUNK, 56);
    assert_eq!(MAX_REPORT, 10);
}
