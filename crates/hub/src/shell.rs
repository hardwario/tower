//! A line of a node's remote shell (docs/cli/mqtt-api.md, section 5): the answer its caller gets,
//! and how the chunks the node streams back are joined into it.

use serde::Serialize;
use tower_gateway::queue::{PER_NODE_CAP, QUEUE_CAP};
use tower_mqtt::api::{self, ErrorCode};
use tower_mqtt::payload;

use crate::error::Error;
use crate::mqtt_log::MqttMessage;

/// What a line of a node's remote shell came to
/// ([`ServiceHandle::node_shell`](crate::ServiceHandle::node_shell)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ShellLine {
    Answered(ShellAnswer),
    /// No answer within the wait: the line stays queued for the node, and its answer comes
    /// under its request id (`shell/rsp`, [`ServiceHandle::recent_shell`](crate::ServiceHandle::recent_shell)).
    Pending {
        id: String,
    },
}

/// A line of a node's remote shell that has ended, as the MQTT feed holds it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShellRecord {
    /// The request id.
    pub id: String,
    /// The line, when its request is still in the feed.
    pub line: Option<String>,
    /// The node's answer; `None` when the bridge ended the line instead (`error`).
    pub answer: Option<ShellAnswer>,
    pub error: Option<api::Error>,
}

/// A remote-shell line's answer ([`ServiceHandle::node_shell`](crate::ServiceHandle::node_shell)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShellAnswer {
    /// The node's output, its chunks joined, without the end of its last line.
    pub text: String,
    /// The command failed on the node, and how (`not_found`, `denied`, ...).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<api::Error>,
    /// A chunk was lost on the air: the text is incomplete.
    pub truncated: bool,
}

/// A line sent with request id `id`, waiting for its answer: the chunks so far.
pub(crate) struct ShellDialog {
    id: String,
    text: String,
    truncated: bool,
}

impl ShellDialog {
    pub(crate) fn new(id: String) -> Self {
        Self {
            id,
            text: String::new(),
            truncated: false,
        }
    }

    /// Take a chunk from the node's `shell/rsp` (the caller reads that topic only): `None` while
    /// more follow, the line's answer with the last (`done`). A chunk of another line (another
    /// id) is not this one's. A failure the bridge reports instead of the node's answer (an
    /// unknown node, a full queue, a line that expired) is [`Error::Refused`].
    pub(crate) fn take(&mut self, rsp: &payload::ShellRsp) -> Option<Result<ShellAnswer, Error>> {
        if rsp.id != self.id {
            return None;
        }
        self.text.push_str(&rsp.text);
        self.truncated |= rsp.truncated;
        if !rsp.done {
            return None;
        }
        Some(match rsp.lost() {
            Some(full) if full.code == ErrorCode::Full => Err(Error::Refused(api::Error::new(
                ErrorCode::Full,
                format!(
                    "the gateway's queue for the node is full ({PER_NODE_CAP} commands per node, \
                     {QUEUE_CAP} in all, until the node takes them after its next uplink): try again \
                     after it"
                ),
            ))),
            Some(error) => Err(Error::Refused(error.clone())),
            None => Ok(ShellAnswer {
                text: self.text.trim_end().to_string(),
                error: rsp.nodes_error().cloned(),
                truncated: self.truncated,
            }),
        })
    }
}

/// The last `limit` lines of a node's remote shell that ended, oldest first, from the MQTT feed
/// (`messages`): its requests on `req` (`shell/req`, for the line) and the chunks on `rsp`
/// (`shell/rsp`, joined as [`ShellDialog`] joins them). Pure.
pub(crate) fn recent(messages: &[MqttMessage], req: &str, rsp: &str, limit: usize) -> Vec<ShellRecord> {
    let mut lines = std::collections::HashMap::new();
    let mut dialogs: Vec<(String, ShellDialog)> = Vec::new();
    let mut ended = Vec::new();
    for m in messages {
        let Some(body) = m.payload.as_deref() else {
            continue;
        };
        if m.topic == req {
            if let Ok(r) = serde_json::from_str::<payload::ShellReq>(body) {
                lines.insert(r.id, r.line);
            }
            continue;
        }
        if m.topic != rsp {
            continue;
        }
        let Ok(chunk) = serde_json::from_str::<payload::ShellRsp>(body) else {
            continue;
        };
        let at = match dialogs.iter().position(|(id, _)| *id == chunk.id) {
            Some(at) => at,
            None => {
                dialogs.push((chunk.id.clone(), ShellDialog::new(chunk.id.clone())));
                dialogs.len() - 1
            }
        };
        if let Some(done) = dialogs[at].1.take(&chunk) {
            let (id, _) = dialogs.remove(at);
            let (answer, error) = match done {
                Ok(answer) => (Some(answer), None),
                Err(Error::Refused(e)) => (None, Some(e)),
                Err(e) => (None, Some(api::Error::new(ErrorCode::NoAnswer, e.to_string()))),
            };
            ended.push(ShellRecord {
                line: lines.get(&id).cloned(),
                id,
                answer,
                error,
            });
        }
    }
    let skip = ended.len().saturating_sub(limit);
    ended.split_off(skip)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "hub-abcdef-1";

    fn chunk(n: u16, text: &str, done: bool, truncated: bool) -> payload::ShellRsp {
        payload::ShellRsp {
            id: ID.into(),
            chunk: n,
            text: text.into(),
            done,
            ok: done.then_some(true),
            truncated,
            error: None,
        }
    }

    fn failed(code: ErrorCode) -> payload::ShellRsp {
        payload::ShellRsp::failed(ID.into(), 0, false, code.into())
    }

    #[test]
    fn the_chunks_are_joined_until_the_last() {
        let mut dialog = ShellDialog::new(ID.into());
        assert_eq!(dialog.take(&chunk(0, "addr 0x0000", false, false)), None);
        assert_eq!(dialog.take(&chunk(1, "0007, ", false, false)), None);
        assert_eq!(
            dialog.take(&chunk(2, "kind button", true, false)),
            Some(Ok(ShellAnswer {
                text: "addr 0x00000007, kind button".into(),
                error: None,
                truncated: false,
            }))
        );
    }

    /// The node ran the line and it failed: that is an answer, with the node's words.
    #[test]
    fn a_command_that_failed_on_the_node_is_an_answer() {
        let mut dialog = ShellDialog::new(ID.into());
        assert_eq!(dialog.take(&chunk(0, "no such command\n", false, false)), None);
        let answer = dialog.take(&failed(ErrorCode::NotFound)).unwrap().unwrap();
        assert_eq!(answer.text, "no such command");
        assert_eq!(answer.error.as_ref().unwrap().code, ErrorCode::NotFound);
        let json = serde_json::to_value(&answer).unwrap();
        assert_eq!(json["error"]["code"], "not_found");
    }

    #[test]
    fn a_lost_chunk_marks_the_answer_truncated() {
        let mut dialog = ShellDialog::new(ID.into());
        assert_eq!(dialog.take(&chunk(0, "a", false, false)), None);
        assert_eq!(dialog.take(&chunk(2, "c", false, true)), None);
        let answer = dialog.take(&chunk(3, "d", true, false)).unwrap().unwrap();
        assert_eq!((answer.text.as_str(), answer.truncated), ("acd", true));
    }

    #[test]
    fn a_failure_of_the_bridge_is_a_refusal() {
        let mut dialog = ShellDialog::new(ID.into());
        assert_eq!(
            dialog.take(&failed(ErrorCode::Expired)),
            Some(Err(Error::Refused(ErrorCode::Expired.into())))
        );
    }

    #[test]
    fn a_chunk_of_another_line_is_not_this_ones() {
        let mut dialog = ShellDialog::new(ID.into());
        let mut other = chunk(0, "other", true, false);
        other.id = "hub-abcdef-2".into();
        assert_eq!(dialog.take(&other), None);
        let answer = dialog.take(&chunk(0, "mine", true, false)).unwrap().unwrap();
        assert_eq!(answer.text, "mine");
    }

    #[test]
    fn a_full_queue_is_said_in_the_apps_words() {
        let mut dialog = ShellDialog::new(ID.into());
        let Some(Err(Error::Refused(why))) = dialog.take(&failed(ErrorCode::Full)) else {
            panic!("a refusal");
        };
        assert_eq!(
            why.message,
            "the gateway's queue for the node is full (2 commands per node, 4 in all, until the node \
             takes them after its next uplink): try again after it"
        );
    }

    #[test]
    fn the_recent_lines_come_from_the_feed() {
        let message = |seq: u64, topic: &str, body: serde_json::Value| MqttMessage {
            seq,
            ts_ms: 0,
            topic: topic.into(),
            payload: Some(body.to_string()),
            size: 0,
            truncated: false,
            retained: false,
            qos: 1,
            direction: crate::mqtt_log::Direction::Other,
            ours: false,
        };
        let rsp = |id: &str, n: u16, text: &str, done: bool| serde_json::json!({ "id": id, "chunk": n, "text": text, "done": done, "truncated": false });
        let (req_t, rsp_t) = (
            "tower/nodes/0x00000007/shell/req",
            "tower/nodes/0x00000007/shell/rsp",
        );
        let feed = [
            message(1, req_t, serde_json::json!({ "id": "a", "line": "node status" })),
            message(2, req_t, serde_json::json!({ "id": "b", "line": "led on" })),
            message(3, rsp_t, rsp("a", 0, "gateway 0x8c963", false)),
            message(4, "tower/radio/rssi", serde_json::json!({ "dbm": -90 })),
            message(5, rsp_t, rsp("a", 1, "cd7, time not synced", true)),
            message(6, rsp_t, rsp("c", 0, "an older line's end", true)),
            message(7, rsp_t, rsp("b", 0, "half", false)),
        ];
        let recent = recent(&feed, req_t, rsp_t, 5);
        assert_eq!(recent.len(), 2, "b has not ended: {recent:?}");
        assert_eq!(recent[0].id, "a");
        assert_eq!(recent[0].line.as_deref(), Some("node status"));
        assert_eq!(
            recent[0].answer.as_ref().unwrap().text,
            "gateway 0x8c963cd7, time not synced"
        );
        assert_eq!((recent[1].id.as_str(), recent[1].line.as_deref()), ("c", None));
        assert_eq!(super::recent(&feed, req_t, rsp_t, 1)[0].id, "c", "the newest");
    }
}
