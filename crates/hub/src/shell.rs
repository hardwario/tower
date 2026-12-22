//! A line of a node's remote shell (docs/cli/mqtt-api.md, section 5): the answer its caller gets,
//! and how the chunks the node streams back are joined into it.

use serde::Serialize;
use tower_gateway::queue::{PER_NODE_CAP, QUEUE_CAP};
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
    pub error: Option<String>,
}

/// A remote-shell line's answer ([`ServiceHandle::node_shell`](crate::ServiceHandle::node_shell)).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShellAnswer {
    /// The node's output, its chunks joined.
    pub text: String,
    pub result: ShellResult,
    /// A chunk was lost on the air: the text is incomplete.
    pub truncated: bool,
}

/// The shell's verdict on a line: the firmware's result codes (`shell::R_*` in the SDK,
/// docs/cli/mqtt-api.md, section 5). They stay here until a shared crate holds them for both
/// ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellResult {
    Ok,
    /// No such command.
    NotFound,
    BadArgument,
    /// The node's storage failed.
    Storage,
    /// A console-only command, refused over the radio.
    Denied,
    /// A code this build does not know.
    Other(u8),
}

impl From<u8> for ShellResult {
    fn from(code: u8) -> Self {
        match code {
            0 => Self::Ok,
            1 => Self::NotFound,
            2 => Self::BadArgument,
            3 => Self::Storage,
            5 => Self::Denied,
            other => Self::Other(other),
        }
    }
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
        Some(match &rsp.error {
            Some(error) if error == FULL => Err(Error::Refused(format!(
                "the gateway's queue for the node is full ({PER_NODE_CAP} commands per node, \
                 {QUEUE_CAP} in all, until the node takes them after its next uplink): try again \
                 after it"
            ))),
            Some(error) => Err(Error::Refused(error.clone())),
            None => Ok(ShellAnswer {
                text: std::mem::take(&mut self.text),
                result: ShellResult::from(rsp.result),
                truncated: self.truncated,
            }),
        })
    }
}

/// The bridge's words for a dongle that refused an item as full (`mgmt_error_str`).
const FULL: &str = "capacity exhausted";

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
                Err(e) => (None, Some(e.to_string())),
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
            result: if done { 2 } else { 0 },
            truncated,
            error: None,
        }
    }

    #[test]
    fn the_chunks_are_joined_until_the_last() {
        let mut dialog = ShellDialog::new(ID.into());
        assert_eq!(dialog.take(&chunk(0, "addr 0x0000", false, false)), None);
        assert_eq!(dialog.take(&chunk(1, "0007, ", false, false)), None);
        // The result counts only with the last chunk.
        assert_eq!(
            dialog.take(&chunk(2, "kind button", true, false)),
            Some(Ok(ShellAnswer {
                text: "addr 0x00000007, kind button".into(),
                result: ShellResult::BadArgument,
                truncated: false,
            }))
        );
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
        let mut failed = chunk(0, "", true, false);
        failed.result = 1;
        failed.error = Some("queue TTL expired without a confirmed delivery".into());
        assert_eq!(
            dialog.take(&failed),
            Some(Err(Error::Refused(
                "queue TTL expired without a confirmed delivery".into()
            )))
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
        let mut full = chunk(0, "", true, false);
        full.error = Some(FULL.into());
        let Some(Err(Error::Refused(why))) = dialog.take(&full) else {
            panic!("a refusal");
        };
        assert_eq!(
            why,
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
        let rsp = |id: &str, n: u16, text: &str, done: bool| serde_json::json!({ "id": id, "chunk": n, "text": text, "done": done, "result": 0, "truncated": false });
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

    #[test]
    fn every_result_code_of_the_firmware() {
        let table = [
            (0, ShellResult::Ok),
            (1, ShellResult::NotFound),
            (2, ShellResult::BadArgument),
            (3, ShellResult::Storage),
            (4, ShellResult::Other(4)),
            (5, ShellResult::Denied),
            (200, ShellResult::Other(200)),
        ];
        for (code, result) in table {
            assert_eq!(ShellResult::from(code), result, "{code}");
        }
        assert_eq!(
            serde_json::to_value(ShellResult::BadArgument).unwrap(),
            "bad_argument"
        );
    }
}
