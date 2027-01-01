//! `tower nodes shell`: one command line on a node, over the air, and its reply.

use std::io::Write as _;
use std::time::{Duration, Instant};

use anyhow::Result;
use tower_host::term::sanitize_line;
use tower_mqtt::client::Session;
use tower_mqtt::payload::{Command, Node, QueueState, ShellReq, ShellRsp};
use tower_mqtt::topics;

use super::{called, queue};
use crate::exit;
use crate::render::device_text;

pub(super) fn run(
    s: &mut Session,
    node: &str,
    line: String,
    ttl: Option<u16>,
    timeout: Duration,
    no_wait: bool,
) -> Result<u8> {
    let (addr, node) = s.find_node(node)?;
    let request = ShellReq {
        id: uuid::Uuid::new_v4().to_string(),
        line,
        ttl: ttl.unwrap_or(0), // the gateway's own
    };
    let replies = topics::node_shell_rsp(s.prefix(), addr);
    if !no_wait {
        s.subscribe(&replies)?;
    }
    s.publish(
        &topics::node_shell_req(s.prefix(), addr),
        serde_json::to_vec(&request)?,
    )?;
    if no_wait {
        // Not queued for certain: the gateway answers a line that it cannot queue on the same topic.
        println!(
            "sent to {} (the reply, or why there is none, comes on {replies})",
            called(&node)
        );
        return Ok(exit::OK);
    }
    eprintln!(
        "[tower] sent; waiting for the reply (a sleeping node runs it when it next wakes; Ctrl-C to stop waiting)…"
    );
    let mut reply = Reply::default();
    loop {
        let deadline = Instant::now() + timeout;
        // The node's next words: what else comes does not put the deadline off.
        let part = loop {
            let Some(m) = s.next(deadline)? else { break None };
            if m.topic == replies
                && let Ok(part) = serde_json::from_slice::<ShellRsp>(&m.payload)
                && part.id == request.id
            // not somebody else's dialog with the same node
            {
                break Some(part);
            }
        };
        let Some(part) = part else {
            if reply.begun {
                reply.end_line();
                eprintln!("[tower] the reply stopped before its end: the rest did not come in time");
                // The node did answer, so not the timeout's code (like `tower exec`).
                return Ok(exit::ERROR);
            }
            eprintln!(
                "[tower] no reply in time; {}",
                whereabouts(s, addr, &node, &request.id)
            );
            return Ok(exit::NO_ANSWER);
        };
        if let Some(code) = reply.take(&part) {
            return Ok(code);
        }
    }
}

/// What became of a line that was not answered, by the queue the gateway publishes: whether it is still
/// on its way, or nobody has it.
fn whereabouts(s: &mut Session, addr: u32, node: &Node, id: &str) -> String {
    let entry = queue::read(s, addr)
        .unwrap_or_default()
        .into_iter()
        .find(|e| matches!(&e.what, Command::Shell { id: of, .. } if of == id));
    let Some(entry) = entry else {
        return "and the gateway has no record of the command (lost, or answered while nobody listened)"
            .into();
    };
    if entry.state == QueueState::Delivered {
        return "the node has the command and has not answered it".into();
    }
    let at = entry.r#ref.map_or(String::new(), |r| format!(" {r}"));
    format!(
        "the command still waits for the node (`tower nodes unqueue {}{at}` takes it back)",
        called(node)
    )
}

/// The reply as it is printed, part by part.
#[derive(Default)]
struct Reply {
    begun: bool,
    /// The CR that ended the previous chunk: the radio's chunking can split a CRLF.
    held_cr: bool,
    /// The output so far ends inside a line: close it when the reply is done, like `tower exec`.
    mid_line: bool,
    truncated: bool,
}

impl Reply {
    /// Print the next part; the exit code, if it is the last one.
    fn take(&mut self, part: &ShellRsp) -> Option<u8> {
        self.begun = true;
        let text = shell_chunk_text(&mut self.held_cr, &part.text, part.done);
        print!("{text}");
        if !text.is_empty() {
            self.mid_line = !text.ends_with('\n');
        }
        if part.truncated && !self.truncated {
            self.truncated = true;
            self.end_line();
            eprintln!("[tower] a part of the reply was lost over the air");
        }
        if !part.done {
            let _ = std::io::stdout().flush();
            return None;
        }
        self.end_line();
        let Some(error) = &part.error else {
            // What the node did is fine, and what it said is not all here.
            return Some(if self.truncated { exit::ERROR } else { exit::OK });
        };
        eprintln!("[tower] {}", sanitize_line(&error.to_string()));
        Some(exit::of_node(error.code))
    }

    fn end_line(&mut self) {
        if std::mem::take(&mut self.mid_line) {
            println!();
        }
        let _ = std::io::stdout().flush();
    }
}

/// One remote-shell response chunk made printable: the node's output keeps its newlines and tabs,
/// its CRLF line ends fold into LF ([`device_text`]) and terminal controls, a bare CR among them,
/// are escaped. A CR that ends a chunk is held (`held_cr`) for the next one, whose LF may
/// complete it: the radio's chunking can split a CRLF.
fn shell_chunk_text(held_cr: &mut bool, text: &str, done: bool) -> String {
    let mut text = if *held_cr {
        format!("\r{text}")
    } else {
        text.to_string()
    };
    *held_cr = !done && text.ends_with('\r');
    if *held_cr {
        text.pop();
    }
    device_text(&text).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_mqtt::api::{Error, ErrorCode};

    #[test]
    fn shell_chunks_fold_crlf_even_across_a_chunk_boundary() {
        let mut held = false;
        assert_eq!(
            shell_chunk_text(&mut held, "a = 1\r\nb = 2\r", false),
            "a = 1\nb = 2"
        );
        assert!(held);
        assert_eq!(shell_chunk_text(&mut held, "\nc = 3\r\n", true), "\nc = 3\n");
        assert!(!held);
        // A CR that rewinds the line stays visible, held or not.
        assert_eq!(shell_chunk_text(&mut held, "x\r", false), "x");
        assert_eq!(shell_chunk_text(&mut held, "fake", true), "\\x0dfake");
    }

    #[test]
    fn a_reply_ends_with_what_the_node_made_of_the_line() {
        let part = |done, error: Option<ErrorCode>| ShellRsp {
            id: "u1".into(),
            chunk: 0,
            text: String::new(),
            truncated: false,
            done,
            ok: done.then_some(error.is_none()),
            error: error.map(Error::from),
        };
        let end = |error| Reply::default().take(&part(true, error));
        assert_eq!(Reply::default().take(&part(false, None)), None);
        assert_eq!(end(None), Some(exit::OK));
        assert_eq!(end(Some(ErrorCode::NotFound)), Some(exit::COMMAND_FAILED));
        assert_eq!(end(Some(ErrorCode::Expired)), Some(exit::NO_ANSWER));
        assert_eq!(end(Some(ErrorCode::GatewayOffline)), Some(exit::GATEWAY_OFFLINE));

        // All well on the node, and a part of its words is missing.
        let mut reply = Reply::default();
        let lost = ShellRsp {
            truncated: true,
            ..part(false, None)
        };
        assert_eq!(reply.take(&lost), None);
        assert_eq!(reply.take(&part(true, None)), Some(exit::ERROR));
    }
}
