//! The engine's way to the broker: every publish goes through the [`Publisher`], which never blocks.

use std::collections::VecDeque;

use rumqttc::{Client, QoS};

use crate::topics;

/// The broker-bound half of the rumqttc client, as the [`Publisher`] needs it: a trait so
/// the back-pressure policy is unit-testable with a fake whose queue can be "full".
pub trait Sink {
    /// Queue one QoS-1 publish without blocking; `false` = the request channel is full.
    fn try_publish(&self, topic: &str, retain: bool, payload: &[u8]) -> bool;
    /// Queue one QoS-1 subscribe without blocking; `false` = the request channel is full.
    fn try_subscribe(&self, filter: &str) -> bool;
    /// Close the connection after what was queued so far; `false` = the request channel is full.
    fn try_disconnect(&self) -> bool;
}

impl Sink for Client {
    fn try_publish(&self, topic: &str, retain: bool, payload: &[u8]) -> bool {
        Client::try_publish(self, topic, QoS::AtLeastOnce, retain, payload.to_vec()).is_ok()
    }
    fn try_subscribe(&self, filter: &str) -> bool {
        Client::try_subscribe(self, filter, QoS::AtLeastOnce).is_ok()
    }
    fn try_disconnect(&self) -> bool {
        Client::try_disconnect(self).is_ok()
    }
}

/// Non-diagnostic messages (events, RPC/shell replies) held while the client queue is
/// full; beyond this the oldest is shed.
pub(crate) const BACKLOG_CAP: usize = 256;

/// The engine thread's only path to the broker. rumqttc's request channel is bounded
/// (`link::REQUEST_CAP`) and nothing drains it while the broker is unreachable, so the old
/// blocking `client.publish` parked the **engine thread** (serial handling and the TUI
/// froze) within a minute of a broker outage (radio RSSI alone is 2 msg/s). Everything
/// here is `try_*` and never blocks; when the queue is full:
///
/// - **retained state** is coalesced per topic (latest value wins; that is all a retained
///   topic means) and re-sent as room appears;
/// - **diagnostics** ([`topics::is_diagnostic`]) are dropped, and not even attempted while
///   the link is known down: stale RSSI is worthless;
/// - **everything else** (events, replies) waits in a bounded FIFO, oldest shed first.
///
/// Subscribes that don't fit are retried too. [`Publisher::flush`] runs before every
/// engine batch (≥ 1 Hz via the ticker), so held items drain promptly on reconnect.
pub struct Publisher<S: Sink> {
    sink: S,
    prefix: String,
    link_up: bool,
    subs: Vec<String>,
    retained: Vec<(String, Vec<u8>)>,
    backlog: VecDeque<(String, Vec<u8>)>,
    /// Messages shed since the last recovery note.
    dropped: u64,
    notes: Vec<String>,
}

impl<S: Sink> Publisher<S> {
    pub fn new(sink: S, prefix: String) -> Self {
        Self {
            sink,
            prefix,
            link_up: false,
            subs: Vec::new(),
            retained: Vec::new(),
            backlog: VecDeque::new(),
            dropped: 0,
            notes: Vec::new(),
        }
    }

    /// Track the broker link (from the `MqttUp`/`MqttDown` inputs).
    pub fn set_link(&mut self, up: bool) {
        self.link_up = up;
    }

    pub fn subscribe(&mut self, filter: String) {
        self.flush();
        // Once anything is held, later subscribes queue behind it (order is preserved).
        if (!self.subs.is_empty() || !self.sink.try_subscribe(&filter)) && !self.subs.contains(&filter) {
            self.subs.push(filter);
        }
    }

    pub fn publish(&mut self, topic: String, payload: Vec<u8>, retain: bool) {
        if !topics::is_publishable(&topic) {
            // The client refuses it as it refuses one that has no room: held, it would block all others.
            self.notes
                .push(format!("not published, as no topic is {topic:?}"));
            return;
        }
        self.flush();
        if retain {
            if self.retained.is_empty() && self.sink.try_publish(&topic, true, &payload) {
                return self.sent();
            }
            self.retained.retain(|(t, _)| *t != topic);
            self.retained.push((topic, payload));
        } else if topics::is_diagnostic(&self.prefix, &topic) {
            if !self.link_up {
                return; // stale before it could ever be delivered: not even a "drop"
            }
            if self.sink.try_publish(&topic, false, &payload) {
                self.sent();
            } else {
                self.shed();
            }
        } else {
            if self.backlog.is_empty() && self.sink.try_publish(&topic, false, &payload) {
                return self.sent();
            }
            if self.backlog.len() >= BACKLOG_CAP {
                self.backlog.pop_front();
                self.shed();
            }
            self.backlog.push_back((topic, payload));
        }
    }

    /// Re-offer everything held, in order, until the client queue refuses again.
    pub fn flush(&mut self) {
        let sink = &self.sink;
        self.subs.retain(|f| !sink.try_subscribe(f));
        while let Some((t, p)) = self.retained.first() {
            if !self.sink.try_publish(t, true, p) {
                return;
            }
            self.retained.remove(0);
            self.sent();
        }
        while let Some((t, p)) = self.backlog.front() {
            if !self.sink.try_publish(t, false, p) {
                return;
            }
            self.backlog.pop_front();
            self.sent();
        }
    }

    /// Hand over what is held and close the connection behind it; `false` = there was no room for all of
    /// it yet. (To clear the topics of a full registry is more than the client queue takes at once.)
    pub fn finish(&mut self) -> bool {
        self.flush();
        let held = !(self.subs.is_empty() && self.retained.is_empty() && self.backlog.is_empty());
        !held && self.sink.try_disconnect()
    }

    /// Operator notes (queue-full / recovered edges) for the frontend log.
    pub fn take_notes(&mut self) -> Vec<String> {
        std::mem::take(&mut self.notes)
    }

    fn shed(&mut self) {
        if self.dropped == 0 {
            self.notes.push(
                "MQTT publish queue full (broker slow or unreachable); shedding radio \
                 diagnostics and the oldest held events"
                    .into(),
            );
        }
        self.dropped += 1;
    }

    fn sent(&mut self) {
        if self.dropped > 0 && self.retained.is_empty() && self.backlog.is_empty() {
            self.notes.push(format!(
                "MQTT publish queue recovered ({} message(s) were shed)",
                self.dropped
            ));
            self.dropped = 0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// A fake rumqttc channel with a settable capacity.
    struct FakeSink {
        room: Cell<usize>,
        sent: RefCell<Vec<(String, bool, Vec<u8>)>>,
        subs: RefCell<Vec<String>>,
    }
    impl FakeSink {
        fn new(room: usize) -> Self {
            Self {
                room: Cell::new(room),
                sent: RefCell::new(Vec::new()),
                subs: RefCell::new(Vec::new()),
            }
        }
        fn take(&self) -> bool {
            if self.room.get() == 0 {
                return false;
            }
            self.room.set(self.room.get() - 1);
            true
        }
    }
    impl Sink for &FakeSink {
        fn try_publish(&self, topic: &str, retain: bool, payload: &[u8]) -> bool {
            self.take() && {
                self.sent
                    .borrow_mut()
                    .push((topic.into(), retain, payload.to_vec()));
                true
            }
        }
        fn try_subscribe(&self, filter: &str) -> bool {
            self.take() && {
                self.subs.borrow_mut().push(filter.into());
                true
            }
        }
        fn try_disconnect(&self) -> bool {
            self.take()
        }
    }

    #[test]
    fn publisher_never_blocks_and_prioritizes_state() {
        let sink = FakeSink::new(0); // broker down, client queue already full
        let mut p = Publisher::new(&sink, "tower/".into());
        p.set_link(false);
        // A minute of RSSI while down: dropped outright, never queued.
        for _ in 0..120 {
            p.publish("tower/radio/rssi".into(), b"{}".to_vec(), false);
        }
        // Retained state coalesces per topic: only the latest status survives.
        p.publish("tower/gateway/status".into(), b"old".to_vec(), true);
        p.publish("tower/gateway/status".into(), b"new".to_vec(), true);
        // Events wait in the bounded FIFO (overflow sheds the oldest).
        for i in 0..(BACKLOG_CAP + 3) {
            p.publish(
                "tower/nodes/0x00000001/event/button".into(),
                i.to_string().into_bytes(),
                false,
            );
        }
        p.subscribe("tower/gateway/cmd".into());
        assert!(sink.sent.borrow().is_empty());
        assert_eq!(p.retained.len(), 1);
        assert_eq!(p.backlog.len(), BACKLOG_CAP);
        assert_eq!(p.backlog.front().unwrap().1, b"3", "oldest three shed");
        assert!(p.take_notes()[0].contains("queue full"));

        // Link back, queue drains: subscribe first, then state, then events in order.
        p.set_link(true);
        sink.room.set(usize::MAX);
        p.flush();
        assert_eq!(sink.subs.borrow().as_slice(), ["tower/gateway/cmd"]);
        let sent = sink.sent.borrow();
        assert_eq!(sent[0], ("tower/gateway/status".into(), true, b"new".to_vec()));
        assert_eq!(sent.len(), 1 + BACKLOG_CAP);
        assert_eq!(sent[1].2, b"3");
        drop(sent);
        let notes = p.take_notes();
        assert!(
            notes.iter().any(|n| n.contains("recovered (3 message(s)")),
            "{notes:?}"
        );
    }

    /// What is no topic is refused here, with a note: the client would refuse it every time, and a held
    /// one keeps all behind it waiting.
    #[test]
    fn what_is_no_topic_holds_nothing_up() {
        let sink = FakeSink::new(8);
        let mut p = Publisher::new(&sink, "tower/".into());
        p.set_link(true);
        p.publish(
            "tower/nodes/0x0000ab12/rejected/a+b".into(),
            b"{}".to_vec(),
            false,
        );
        p.publish("tower/gateway/rsp/a".into(), b"1".to_vec(), false);
        let sent: Vec<String> = sink.sent.borrow().iter().map(|s| s.0.clone()).collect();
        assert_eq!(sent, ["tower/gateway/rsp/a"]);
        assert!(p.notes.iter().any(|n| n.contains("a+b")), "{:?}", p.notes);
    }

    #[test]
    fn publisher_keeps_order_behind_held_items() {
        let sink = FakeSink::new(0);
        let mut p = Publisher::new(&sink, "tower/".into());
        p.set_link(true);
        p.publish("tower/gateway/rsp/a".into(), b"1".to_vec(), false);
        sink.room.set(1);
        // Room for one: the held reply goes first, the new one waits behind it.
        p.publish("tower/gateway/rsp/b".into(), b"2".to_vec(), false);
        assert_eq!(sink.sent.borrow()[0].0, "tower/gateway/rsp/a");
        assert_eq!(p.backlog.len(), 1);
    }
}
