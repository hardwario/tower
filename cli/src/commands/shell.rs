//! `tower shell`: the board's shell, line by line, with its own completion on Tab.

use std::cell::RefCell;
use std::io::Write as _;
use std::rc::Rc;
use std::time::Duration;

use anyhow::Result;
use rustyline::completion::{Completer, Pair};
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::validate::Validator;
use rustyline::{Editor, Helper};
use serialport::SerialPort;
use tower_host::session::{
    CompletionOutcome, LockstepGate, ReadOutcome, completion_start, read_response_gated,
    request_completions_gated, result_tag,
};
use tower_host::term::sanitize_line;
use tower_protocol::msg::{CandidateKind, ShellCommand, ShellResult};
use tower_protocol::{FrameDecoder, MAX_WIRE, MsgType, encode_frame};

use super::exec::print_reply;
use super::{Attached, MAX_LINE, attach};
use crate::args::Device;
use crate::exit::BoardError;
use crate::history::History;
use crate::render::warn_mismatch;

/// Shared serial connection: the TAB completer and the command loop both use it.
struct Conn {
    sp: Box<dyn SerialPort>,
    dec: FrameDecoder,
    /// Shared by every command and TAB request of the session, so the evidence of a device built
    /// from another checkout (frames refused for their schema tag, the firmware its `Hello`
    /// named) carries over from one command to the next.
    gate: LockstepGate,
    req_id: u16,
}

/// rustyline helper: TAB completion delegates entirely to the target.
struct ShellHelper {
    conn: Rc<RefCell<Conn>>,
}

impl Completer for ShellHelper {
    type Candidate = Pair;
    fn complete(
        &self,
        line: &str,
        pos: usize,
        _ctx: &rustyline::Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Pair>)> {
        let mut conn = self.conn.borrow_mut();
        conn.req_id = conn.req_id.wrapping_add(1);
        let req_id = conn.req_id;
        let Conn { sp, dec, gate, .. } = &mut *conn;
        match request_completions_gated(
            &mut **sp,
            dec,
            gate,
            line,
            pos as u16,
            req_id,
            Duration::from_millis(800),
        ) {
            CompletionOutcome::Completions(r) => {
                // rustyline splices the pick into `line[start..pos]`, which panics on a start
                // past the cursor or inside a UTF-8 scalar, and `token_start` is
                // device-supplied. Same validation as the TUI; an unusable one offers nothing.
                let Some(start) = completion_start(line, pos, r.token_start) else {
                    return Ok((pos, Vec::new()));
                };
                let pairs = r
                    .candidates
                    .into_iter()
                    .map(|(text, kind)| {
                        let sep = match kind {
                            CandidateKind::Menu | CandidateKind::Command => " ",
                            CandidateKind::Arg => "=",
                            CandidateKind::Value => "",
                        };
                        // rustyline prints the candidate list straight to the terminal, so
                        // the device's text is escaped before it gets there.
                        let text = sanitize_line(&text);
                        Pair {
                            display: text.to_string(),
                            replacement: format!("{text}{sep}"),
                        }
                    })
                    .collect();
                Ok((start, pairs))
            }
            // Timeout (mismatch or not) or a failed link: offer no candidates. The
            // per-command path reports a lockstep mismatch / dead port loudly; TAB
            // shouldn't spam mid-edit.
            CompletionOutcome::Timeout { .. } | CompletionOutcome::Failed(_) => Ok((pos, Vec::new())),
        }
    }
}

impl Hinter for ShellHelper {
    type Hint = String;
}
impl Highlighter for ShellHelper {}
impl Validator for ShellHelper {}
impl Helper for ShellHelper {}

pub(crate) fn run(device: Device, reset: bool, settle: Option<Duration>, timeout: Duration) -> Result<()> {
    let Attached { port, sp, dec } = attach(device, reset, settle)?;
    eprintln!("[tower] shell on {port}: TAB completes (an empty line lists everything); 'exit' to quit");
    let conn = Rc::new(RefCell::new(Conn {
        sp,
        dec,
        gate: LockstepGate::default(),
        req_id: 0,
    }));
    let mut rl: Editor<ShellHelper, rustyline::history::DefaultHistory> = Editor::new()?;
    rl.set_helper(Some(ShellHelper { conn: conn.clone() }));
    // The history the TUIs share (Up/Down and rustyline's own Ctrl-R search it); every command
    // run here is appended to it too.
    let mut history = History::load();
    for entry in history.entries() {
        let _ = rl.add_history_entry(entry.as_str());
    }

    let mut cmd_id: u16 = 1;
    let mut seq: u16 = 0;
    // The full remediation banner once per session; later mismatches get the short line.
    let mut warned_mismatch = false;
    loop {
        match rl.readline("> ") {
            Ok(input) => {
                let line = input.trim();
                if line.is_empty() {
                    continue;
                }
                if line == "exit" || line == "quit" {
                    break;
                }
                let _ = rl.add_history_entry(line);
                history.push(line);

                let mut c = conn.borrow_mut();
                let Conn { sp, dec, gate, .. } = &mut *c;
                let mut buf = [0u8; MAX_WIRE];
                // A line too long to fit one frame fails to encode. That's a *per-line* error,
                // not a session error: print a hint and return to the prompt instead of
                // propagating `?` (which used to tear the whole interactive shell down).
                let n = match encode_frame(
                    MsgType::ShellCommand,
                    seq,
                    &ShellCommand { cmd_id, line },
                    &mut buf,
                ) {
                    Ok(n) => n,
                    Err(_) => {
                        eprintln!("[tower] line too long (at most {MAX_LINE} bytes); not sent");
                        continue;
                    }
                };
                seq = seq.wrapping_add(1);
                sp.write_all(&buf[..n])?;
                sp.flush()?;
                match read_response_gated(&mut **sp, dec, gate, cmd_id, timeout) {
                    ReadOutcome::Response(r) => {
                        print_reply(&r.text);
                        if let Some(result) = r.result.filter(|r| *r != ShellResult::Ok) {
                            eprintln!("{}", result_tag(result));
                        }
                    }
                    // The port itself died (unplugged, EIO): every later command would fail
                    // the same way, so end the session as a tool error instead of answering
                    // each one with a misleading "no response (timeout)".
                    ReadOutcome::Failed(e) => {
                        return Err(anyhow::Error::new(e).context(format!("{port} lost")));
                    }
                    // The device answered, with frames carrying another schema tag. Without
                    // this, the interactive shell was the one consumer that stayed mute on the
                    // mismatch the ecosystem got burned by.
                    ReadOutcome::Timeout { mismatch: Some(m) } => {
                        if !warned_mismatch {
                            warn_mismatch(&m);
                            warned_mismatch = true;
                        }
                        eprintln!("[tower] {}", BoardError::Mismatch(m));
                    }
                    ReadOutcome::Timeout { mismatch: None } => {
                        eprintln!("[tower] {}", BoardError::Silent)
                    }
                }
                cmd_id = cmd_id.wrapping_add(1);
            }
            Err(ReadlineError::Interrupted | ReadlineError::Eof) => break,
            // A real readline failure (e.g. a broken terminal) is an error, not a clean
            // exit: propagate it so the shell exits non-zero rather than swallowing it.
            Err(e) => return Err(anyhow::Error::new(e).context("readline")),
        }
    }
    Ok(())
}
