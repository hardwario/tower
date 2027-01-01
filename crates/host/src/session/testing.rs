//! What a board says, frame by frame, for the tests of whoever reads it.

use std::time::Duration;

use serde::Serialize;
use tower_protocol::msg::{Hello, Level, Log, ShellResponse, ShellResult};
use tower_protocol::{CONSOLE_TAG, MAX_WIRE, MsgType, encode_frame, encode_frame_with_tag};

use super::Mismatch;

pub fn frame<T: Serialize>(mt: MsgType, seq: u16, payload: &T) -> Vec<u8> {
    let mut buf = [0u8; MAX_WIRE];
    let n = encode_frame(mt, seq, payload, &mut buf).unwrap();
    buf[..n].to_vec()
}

pub fn shell_resp(cmd_id: u16, result: ShellResult, chunk: u16, last: bool, text: &str) -> Vec<u8> {
    frame(
        MsgType::ShellResponse,
        0,
        &ShellResponse {
            cmd_id,
            chunk,
            end: last.then_some(result),
            text,
        },
    )
}

pub fn hello() -> Vec<u8> {
    frame(
        MsgType::Hello,
        0,
        &Hello {
            firmware_name: "app",
            firmware_version: "test",
            session_id: 1,
        },
    )
}

/// The console schema tag of a device built from another checkout.
pub const FOREIGN: u16 = CONSOLE_TAG ^ 0x0F0F;

/// A frame from a device built from another checkout: CRC intact, another schema tag, so
/// `decode_frame` refuses it (`SchemaMismatch`) before its payload is read.
pub fn foreign_frame<T: Serialize>(mt: MsgType, seq: u16, payload: &T) -> Vec<u8> {
    let mut buf = [0u8; MAX_WIRE];
    let n = encode_frame_with_tag(FOREIGN, mt, seq, payload, &mut buf).unwrap();
    buf[..n].to_vec()
}

/// The boot `Hello` of a device built from another checkout (it still names the firmware).
pub fn foreign_hello() -> Vec<u8> {
    foreign_frame(
        MsgType::Hello,
        0,
        &Hello {
            firmware_name: "app",
            firmware_version: "v0.0.9",
            session_id: 1,
        },
    )
}

/// The mismatch [`foreign_hello`] reveals.
pub fn foreign_mismatch() -> Mismatch {
    Mismatch {
        tag: FOREIGN,
        device: Some("app v0.0.9".into()),
    }
}

pub fn log_frame(seq: u16, msg: &str) -> Vec<u8> {
    frame(
        MsgType::Log,
        seq,
        &Log {
            level: Level::Info,
            uptime_us: 0,
            module: "t",
            message: msg,
        },
    )
}

/// A wait that a test can afford.
pub const SHORT: Duration = Duration::from_millis(200);
