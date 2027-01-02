//! The MQTT explorer's feed (T42): a ring of the last `mqtt_log_size` messages the service saw on
//! the broker and the ones it published itself, each with a sequence number, so a front end loads the ring once, follows the new ones and reloads
//! on a gap. Secret values are blanked before a message is stored (`payload::redact_secrets`):
//! a `node_add`'s key or a `node_key_reveal` answer crosses the broker, but the explorer never shows
//! it, as the CLI's traffic feed never does.

use std::collections::VecDeque;

use serde::Serialize;
use tower_mqtt::payload;
use tower_mqtt::topics::Published;

/// A payload longer than this is stored cut (TOWER's payloads are far smaller: this bounds what
/// a stranger's client can make the ring hold).
const PAYLOAD_KEPT: usize = 16 * 1024;

/// How many messages of a measurement that never ends are stored (`radio/rssi`, two a second): with all of
/// them, the ring would hold little else.
const ENDLESS_KEPT: usize = 120;

/// Which way a message goes, seen from the gateway, as the CLI's traffic feed sees it: a request
/// to the gateway (`gateway/cmd`, `nodes/+/set/+`, `nodes/+/shell/req`, whoever sent it) or
/// what the gateway publishes; `Other` is outside the TOWER tree (another application on the
/// same broker).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    ToGateway,
    FromGateway,
    Other,
}

impl Direction {
    pub(crate) fn of(class: &Published) -> Self {
        match class {
            Published::Cmd | Published::Set(..) | Published::ShellReq(_) => Self::ToGateway,
            Published::Other => Self::Other,
            _ => Self::FromGateway,
        }
    }
}

/// One message of the feed.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct MqttMessage {
    /// Counts up from 1 for the service's life; a cleared ring keeps counting.
    pub seq: u64,
    /// When the service saw (or sent) it, Unix milliseconds.
    pub ts_ms: u64,
    pub topic: String,
    /// The payload as text with secret values blanked; `None` for a payload that is not UTF-8.
    pub payload: Option<String>,
    /// The payload's size in bytes, as it crossed the broker.
    pub size: usize,
    /// The text was cut at [`PAYLOAD_KEPT`].
    pub truncated: bool,
    /// Delivered as a retained message (the broker's replay of a retained topic on subscribe).
    pub retained: bool,
    pub qos: u8,
    pub direction: Direction,
    /// Published by this service (an RPC, the explorer's publish form).
    pub ours: bool,
}

/// What a new message brings; [`MqttLog::push`] numbers and stores it.
pub(crate) struct Incoming<'a> {
    pub topic: &'a str,
    pub payload: &'a [u8],
    pub retained: bool,
    pub qos: u8,
    pub direction: Direction,
    pub ours: bool,
    /// One of a measurement that never ends ([`ENDLESS_KEPT`]).
    pub endless: bool,
    pub ts_ms: u64,
}

pub(crate) struct MqttLog {
    messages: VecDeque<MqttMessage>,
    /// The numbers of the endless ones among them.
    endless: VecDeque<u64>,
    capacity: usize,
    next_seq: u64,
}

impl MqttLog {
    pub fn new(capacity: usize) -> Self {
        Self {
            messages: VecDeque::new(),
            endless: VecDeque::new(),
            capacity: capacity.max(1),
            next_seq: 1,
        }
    }

    /// Store a message (dropping the oldest past the capacity) and return it as stored.
    pub fn push(&mut self, m: Incoming<'_>) -> MqttMessage {
        let (payload, truncated) = match std::str::from_utf8(&payload::redact_secrets(m.payload)) {
            Ok(text) if text.len() > PAYLOAD_KEPT => {
                let mut end = PAYLOAD_KEPT;
                while !text.is_char_boundary(end) {
                    end -= 1;
                }
                (Some(text[..end].to_string()), true)
            }
            Ok(text) => (Some(text.to_string()), false),
            Err(_) => (None, false),
        };
        let message = MqttMessage {
            seq: self.next_seq,
            ts_ms: m.ts_ms,
            topic: m.topic.to_string(),
            payload,
            size: m.payload.len(),
            truncated,
            retained: m.retained,
            qos: m.qos,
            direction: m.direction,
            ours: m.ours,
        };
        self.next_seq += 1;
        self.messages.push_back(message.clone());
        if m.endless {
            self.endless.push_back(message.seq);
            if self.endless.len() > ENDLESS_KEPT
                && let Some(oldest) = self.endless.pop_front()
                && let Ok(i) = self.messages.binary_search_by_key(&oldest, |m| m.seq)
            {
                self.messages.remove(i);
            }
        }
        self.trim();
        message
    }

    /// A new `mqtt_log_size`: the oldest go at once when it shrank.
    pub fn set_capacity(&mut self, capacity: usize) {
        self.capacity = capacity.max(1);
        self.trim();
    }

    /// The sequence number of the newest message so far (0 before the first): a call that waits
    /// for an answer reads the feed after it.
    pub fn last_seq(&self) -> u64 {
        self.next_seq - 1
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.endless.clear();
    }

    /// The messages after sequence number `after` (all with `None`), oldest first.
    pub fn since(&self, after: Option<u64>) -> Vec<MqttMessage> {
        let after = after.unwrap_or(0);
        self.messages.iter().filter(|m| m.seq > after).cloned().collect()
    }

    fn trim(&mut self) {
        while self.messages.len() > self.capacity {
            self.messages.pop_front();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg<'a>(topic: &'a str, payload: &'a [u8]) -> Incoming<'a> {
        Incoming {
            topic,
            payload,
            retained: false,
            qos: 1,
            direction: Direction::FromGateway,
            ours: false,
            endless: false,
            ts_ms: 1,
        }
    }

    #[test]
    fn numbers_and_bounds_the_ring() {
        let mut log = MqttLog::new(3);
        for i in 0..5 {
            log.push(msg("tower/a", format!("{i}").as_bytes()));
        }
        let all = log.since(None);
        assert_eq!(all.iter().map(|m| m.seq).collect::<Vec<_>>(), [3, 4, 5]);
        assert_eq!(log.since(Some(4)).len(), 1);
        log.set_capacity(1);
        assert_eq!(log.since(None)[0].seq, 5);
        log.clear();
        assert!(log.since(None).is_empty());
        assert_eq!(
            log.push(msg("tower/a", b"x")).seq,
            6,
            "a cleared ring keeps counting"
        );
    }

    /// An hour of noise does not push out what a node said before it.
    #[test]
    fn a_measurement_without_end_takes_little_of_the_ring() {
        let mut log = MqttLog::new(1_000);
        log.push(msg("tower/nodes/0x1/event/button", b"{}"));
        for _ in 0..7_200 {
            log.push(Incoming {
                endless: true,
                ..msg("tower/radio/rssi", b"{}")
            });
        }
        let all = log.since(None);
        assert_eq!((all[0].seq, all.len()), (1, 1 + ENDLESS_KEPT));
        assert_eq!(all.last().map(|m| m.seq), Some(7_201), "the latest stay");
        log.clear();
        log.push(Incoming {
            endless: true,
            ..msg("tower/radio/rssi", b"{}")
        });
        assert_eq!(log.since(None).len(), 1);
    }

    #[test]
    fn blanks_secrets_and_keeps_binary_out() {
        let mut log = MqttLog::new(10);
        let key = br#"{"op":"node_add","params":{"key":"0123456789abcdef0123456789abcdef"}}"#;
        let stored = log.push(msg("tower/gateway/cmd", key));
        let text = stored.payload.unwrap();
        assert!(!text.contains("0123456789abcdef"), "{text}");
        assert_eq!(stored.size, key.len());
        let binary = log.push(msg("other/raw", &[0xff, 0xfe, 0x00]));
        assert_eq!((binary.payload, binary.size), (None, 3));
    }

    #[test]
    fn cuts_long_payloads_on_a_char_boundary() {
        let mut log = MqttLog::new(10);
        let long = "č".repeat(PAYLOAD_KEPT);
        let stored = log.push(msg("other/long", long.as_bytes()));
        assert!(stored.truncated);
        assert!(stored.payload.unwrap().len() <= PAYLOAD_KEPT);
    }

    #[test]
    fn tells_the_direction_by_the_topic() {
        assert_eq!(Direction::of(&Published::Cmd), Direction::ToGateway);
        assert_eq!(
            Direction::of(&Published::Set(1, "power-relay".into())),
            Direction::ToGateway
        );
        assert_eq!(Direction::of(&Published::Status), Direction::FromGateway);
        assert_eq!(Direction::of(&Published::Other), Direction::Other);
    }
}
