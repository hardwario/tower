//! `tower exec`: one command on the board's shell, its reply, and an exit code for a script.

use std::time::Duration;

use anyhow::Result;
use tower_host::session::{MAX_LINE, ReadOutcome, Transport, read_response, result_tag};
use tower_host::term::device_text;
use tower_protocol::msg::{ShellCommand, ShellResult};
use tower_protocol::{FrameDecoder, MAX_WIRE, MsgType, encode_frame};

use super::attach;
use crate::args::Device;
use crate::exit::{self, BoardError};

/// A per-invocation `cmd_id` for the one-shot `exec`: the low 15 bits of the PID, never 0.
/// A previous `tower exec` (a *different* process) used a different PID, so its late/queued
/// `ShellResponse` (which would otherwise carry the same hardcoded `cmd_id` and satisfy this
/// run's wait) no longer matches. 15 bits keeps clear of the `0` sentinel other paths use.
pub(crate) fn command_id() -> u16 {
    let id = (std::process::id() & 0x7FFF) as u16;
    if id == 0 { 1 } else { id }
}

/// Run a single shell command non-interactively: send it, print its (reassembled) reply, and return an
/// exit code.
pub(crate) fn run(
    device: Device,
    line: &str,
    reset: bool,
    settle: Option<Duration>,
    timeout: Duration,
) -> Result<u8> {
    let mut board = attach(device, reset, settle)?;
    exec_line(&mut *board.sp, &mut board.dec, line, timeout)
}

/// Send one shell command line over an established session, print its reassembled response,
/// and map the read outcome to the process exit code (see the exit-code contract). Split out
/// of [`run`] (which owns port selection + the optional `--reset` boot wait) so this
/// send → read → map core runs unchanged over the real port and over an in-memory transport
/// in tests (the mapping is the part worth pinning and it has no hardware in it).
fn exec_line(
    sp: &mut (impl Transport + ?Sized),
    dec: &mut FrameDecoder,
    line: &str,
    timeout: Duration,
) -> Result<u8> {
    let cmd_id = command_id();
    let mut buf = [0u8; MAX_WIRE];
    let n = encode_frame(MsgType::ShellCommand, 0, &ShellCommand { cmd_id, line }, &mut buf)
        .map_err(|e| anyhow::anyhow!("the command line: {e} (at most {MAX_LINE} bytes)"))?;
    sp.write_all(&buf[..n])?;
    sp.flush()?;
    match read_response(&mut *sp, dec, cmd_id, timeout) {
        ReadOutcome::Response(r) => {
            print_reply(&r.text);
            if r.incomplete {
                // Output was silently truncated by a dropped chunk: fail even if the command
                // itself ended well.
                return Err(BoardError::Incomplete.into());
            }
            if let Some(result) = r.result.filter(|r| *r != ShellResult::Ok) {
                eprintln!("{}", result_tag(result));
                return Ok(exit::COMMAND_FAILED);
            }
            Ok(exit::OK)
        }
        // Frames arrived but every one was refused for its schema tag: that's the lockstep
        // failure (125), not a mute device (124), even without --reset, where the boot-time
        // check above never ran.
        ReadOutcome::Timeout { mismatch: Some(m) } => Err(BoardError::Mismatch(m).into()),
        ReadOutcome::Timeout { mismatch: None } => Err(BoardError::Silent.into()),
        // A hard transport error is a tool error (1), not a mute device (124).
        ReadOutcome::Failed(e) => Err(anyhow::Error::new(e).context("reading the response")),
    }
}

/// A reply of the board's shell as it is, its last line closed.
pub(super) fn print_reply(text: &str) {
    let text = device_text(text);
    print!("{text}");
    if !text.is_empty() && !text.ends_with('\n') {
        println!();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exit::code;
    use std::io::ErrorKind;
    use tower_host::mock::MockPort;
    use tower_host::session::MAX_RESPONSE_BYTES;
    use tower_host::session::testing::{SHORT, foreign_frame, foreign_hello, hello, shell_resp};
    use tower_protocol::msg::ShellResponse;

    #[test]
    fn command_id_is_nonzero_and_15_bit() {
        let id = command_id();
        assert_ne!(id, 0, "cmd_id 0 is a reserved sentinel");
        assert!(id <= 0x7FFF, "cmd_id must fit the low 15 bits");
        // Deterministic within a process (same PID) so the send and the wait agree on it.
        assert_eq!(id, command_id());
    }

    #[test]
    fn exec_line_success_result_zero_is_exit_ok() {
        let cmd_id = command_id();
        let mut sp = MockPort::new(shell_resp(cmd_id, ShellResult::Ok, 0, true, "ok\n"));
        let mut dec = FrameDecoder::new();
        assert_eq!(exec_line(&mut sp, &mut dec, "/x", SHORT).unwrap(), exit::OK);
        // The command line was actually put on the wire before we read.
        assert!(!sp.written().lock().unwrap().is_empty());
    }

    #[test]
    fn exec_line_incomplete_response_is_exit_error() {
        // A dropped middle chunk (0 then 2) marks the response incomplete → 1,
        // even though the command itself ended well.
        let cmd_id = command_id();
        let mut bytes = shell_resp(cmd_id, ShellResult::Ok, 0, false, "a");
        bytes.extend(shell_resp(cmd_id, ShellResult::Ok, 2, true, "c"));
        let mut sp = MockPort::new(bytes);
        let mut dec = FrameDecoder::new();
        let e = exec_line(&mut sp, &mut dec, "/x", SHORT).unwrap_err();
        assert_eq!(code(&e), exit::ERROR);
    }

    #[test]
    fn a_command_that_failed_on_the_device_has_one_exit_code() {
        for result in [ShellResult::NotFound, ShellResult::Denied, ShellResult::Failed] {
            let cmd_id = command_id();
            let mut sp = MockPort::new(shell_resp(cmd_id, result, 0, true, "boom\n"));
            let mut dec = FrameDecoder::new();
            assert_eq!(
                exec_line(&mut sp, &mut dec, "/x", SHORT).unwrap(),
                exit::COMMAND_FAILED,
                "{result:?}"
            );
        }
    }

    #[test]
    fn exec_line_mute_device_is_device_timeout() {
        let mut sp = MockPort::default();
        let mut dec = FrameDecoder::new();
        let e = exec_line(&mut sp, &mut dec, "/x", SHORT).unwrap_err();
        assert_eq!(code(&e), exit::NO_ANSWER);
    }

    #[test]
    fn exec_line_foreign_device_is_protocol_mismatch() {
        // A device built from another checkout: its response (which would decode against the
        // wrong schema) is never interpreted, and the outcome is the lockstep exit code (125).
        let mut bytes = foreign_hello();
        bytes.extend(foreign_frame(
            MsgType::ShellResponse,
            1,
            &ShellResponse {
                cmd_id: command_id(),
                chunk: 0,
                end: Some(ShellResult::Ok),
                text: "would mis-decode",
            },
        ));
        let mut sp = MockPort::new(bytes);
        let mut dec = FrameDecoder::new();
        let e = exec_line(&mut sp, &mut dec, "/x", SHORT).unwrap_err();
        assert_eq!(code(&e), exit::PROTOCOL_MISMATCH);
        // A matching Hello in the same position is harmless.
        let mut bytes = hello();
        bytes.extend(shell_resp(command_id(), ShellResult::Ok, 0, true, "ok"));
        let mut sp = MockPort::new(bytes);
        let mut dec = FrameDecoder::new();
        assert_eq!(exec_line(&mut sp, &mut dec, "/x", SHORT).unwrap(), exit::OK);
    }

    #[test]
    fn exec_line_hard_io_error_is_a_tool_error() {
        // It used to come back as "no response (timeout)" → 124, sending CI after a mute firmware when
        // the cable was the problem.
        let mut dead = MockPort::default().failing(ErrorKind::BrokenPipe);
        let e = exec_line(&mut dead, &mut FrameDecoder::new(), "/x", SHORT).unwrap_err();
        assert_eq!(code(&e), exit::ERROR);
    }

    #[test]
    fn endless_response_is_capped_and_flagged() {
        // Every matching chunk re-arms the idle timeout, so a device streaming without `last`
        // used to grow the buffer forever. Now it stops at the cap, flagged incomplete → exec 1.
        let cmd_id = command_id();
        let piece = "x".repeat(200);
        let mut bytes = Vec::new();
        for i in 0..(MAX_RESPONSE_BYTES / piece.len() + 2) {
            bytes.extend(shell_resp(cmd_id, ShellResult::Ok, i as u16, false, &piece));
        }
        let r = read_response(
            &mut MockPort::new(bytes.clone()),
            &mut FrameDecoder::new(),
            cmd_id,
            SHORT,
        )
        .unwrap();
        assert!(r.incomplete);
        assert!(r.text.len() <= MAX_RESPONSE_BYTES);
        let e = exec_line(&mut MockPort::new(bytes), &mut FrameDecoder::new(), "/x", SHORT).unwrap_err();
        assert_eq!(code(&e), exit::ERROR);
    }
}
