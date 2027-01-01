//! `tower complete`: what Tab would offer for a partial line, for scripts and for looking at it.

use std::time::Duration;

use anyhow::Result;
use tower_host::session::{CompletionOutcome, Transport, request_completions};
use tower_host::term::sanitize_line;
use tower_protocol::FrameDecoder;

use super::attach;
use crate::args::Device;
use crate::exit::BoardError;

pub(crate) fn run(device: Device, line: &str) -> Result<()> {
    // No --reset here: completion is a momentary query.
    let mut board = attach(device, false, None)?;
    complete_line(&mut *board.sp, &mut board.dec, line, Duration::from_millis(1500))
}

/// Ask for completions of `line` (cursor at its end) over an established session, print them,
/// and map the outcome to the exit code: the hardware-free core of [`run`], split out
/// for the same reason as [`exec_line`](super::exec).
fn complete_line(
    sp: &mut (impl Transport + ?Sized),
    dec: &mut FrameDecoder,
    line: &str,
    timeout: Duration,
) -> Result<()> {
    let cursor = line.len() as u16;
    match request_completions(sp, dec, line, cursor, 1, timeout) {
        CompletionOutcome::Completions(r) => {
            // `{:?}` already escapes every control (C0/C1/DEL/bidi) in `common_prefix`; the
            // candidates are printed bare, so they go through the terminal-safety escape.
            println!(
                "token_start={} common_prefix={:?}{}",
                r.token_start,
                r.common_prefix,
                if r.more { " (more…)" } else { "" }
            );
            for (text, kind) in &r.candidates {
                println!("  {kind:?}  {}", sanitize_line(text));
            }
            Ok(())
        }
        // Same 125 rule as exec: frames refused for their schema tag mean lockstep, not a dead
        // link.
        CompletionOutcome::Timeout { mismatch: Some(m) } => Err(BoardError::Mismatch(m).into()),
        // No answer at all is the documented device timeout (124); exiting 0 told scripts a
        // mute or absent device had answered with nothing to complete.
        CompletionOutcome::Timeout { mismatch: None } => Err(BoardError::Silent.into()),
        CompletionOutcome::Failed(e) => Err(anyhow::Error::new(e).context("requesting completions")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exit::{self, code};
    use std::io::ErrorKind;
    use tower_host::mock::MockPort;
    use tower_host::session::testing::{SHORT, foreign_hello, frame};
    use tower_protocol::MsgType;
    use tower_protocol::msg::{Candidate, ShellCompletions};

    #[test]
    fn complete_line_no_answer_is_device_timeout() {
        // No answer at all is the documented 124; it used to exit 0, as if the device had
        // answered with nothing to complete.
        let e = complete_line(&mut MockPort::default(), &mut FrameDecoder::new(), "/s", SHORT).unwrap_err();
        assert_eq!(code(&e), exit::NO_ANSWER);
    }

    #[test]
    fn complete_line_maps_answer_mismatch_and_dead_port() {
        let cands: heapless::Vec<Candidate, 16> = heapless::Vec::new();
        let answer = frame(
            MsgType::ShellCompletions,
            0,
            &ShellCompletions {
                req_id: 1, // complete_line always asks with req_id 1
                token_start: 1,
                common_prefix: "",
                candidates: cands,
                more: false,
            },
        );
        let complete = |mut sp: MockPort, line| complete_line(&mut sp, &mut FrameDecoder::new(), line, SHORT);
        assert!(complete(MockPort::new(answer), "/s").is_ok());
        let e = complete(MockPort::new(foreign_hello()), "/s").unwrap_err();
        assert_eq!(code(&e), exit::PROTOCOL_MISMATCH);
        let dead = MockPort::default().failing(ErrorKind::BrokenPipe);
        assert_eq!(code(&complete(dead, "/s").unwrap_err()), exit::ERROR);
        // A line too long to frame is a tool error too, not a "timeout".
        let long = "x".repeat(300);
        assert_eq!(
            code(&complete(MockPort::default(), &long).unwrap_err()),
            exit::ERROR
        );
    }
}
