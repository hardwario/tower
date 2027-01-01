//! Which node's key is renewed now: the schedule of the key renewals (`tower_net::renewal`,
//! docs/firmware/radio.md "Key renewal").
//!
//! The host names the nodes; the gateway renews them **one at a time**, as each exchange costs both
//! ends a key agreement (about 0.4 s). A node is asked when it is known to listen: a sleeping one
//! right after an uplink, whose ACK told it to stay, a listening one at any time.
//!
//! A node stays in the list until it has proved its new key, for as long as that takes: the gateway
//! offers, and what becomes of an exchange costs nothing. Between two attempts there is a pause, and
//! it depends on what went wrong. A node that did not take the request was not there: the pause is
//! short, doubles from [`UNREACHED_PAUSE_S`] to [`MAX_UNREACHED_PAUSE_S`], and ends when the node is
//! heard. A node that took it, and then nothing came of it, is there, so hearing it changes nothing:
//! that pause doubles from [`FAILED_PAUSE_S`] to [`MAX_FAILED_PAUSE_S`], and a node whose firmware does
//! not renew costs one frame an hour.
//!
//! RAM only, like the downlink queue: after a reboot the host asks again.
//!
//! **By itself**, the gateway puts a node on the list once its key is so many days old ([`key_due`]).
//! It has no clock that goes on without power, so it counts the hours it runs ([`RunHours`]), and that
//! is what the age of a key is measured in. These come back after a reboot: the key is still as old.
//!
//! Time is the caller's (`now_ms`): kernel style, host-testable.

use heapless::Vec;
use tower_protocol::props::Class;

use crate::registry::CAPACITY;

/// The pause after a node did not take the request, the first and the longest.
pub const UNREACHED_PAUSE_S: u32 = 2;
pub const MAX_UNREACHED_PAUSE_S: u32 = 64;
/// The pause after an exchange that ended without its proof, the first and the longest. The first one
/// also covers the good end: the proof follows DONE within a second or two.
pub const FAILED_PAUSE_S: u32 = 10;
pub const MAX_FAILED_PAUSE_S: u32 = 3600;
/// How long the gateway waits for the ANSWER after the node took the REQUEST: the node's key
/// agreement (0.4 s) and a confirmed frame with all its repeats.
pub const ANSWER_WAIT_MS: u64 = 5_000;

/// The hours the gateway has run, over all its boots. It keeps them in its EEPROM and writes them once
/// an hour, so a boot loses less than one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunHours(u32);

impl RunHours {
    /// As stored; none stored (a fresh gateway) starts at 0.
    #[must_use]
    pub fn from_stored(bytes: Option<[u8; 4]>) -> Self {
        Self(bytes.map_or(0, u32::from_le_bytes))
    }

    /// One more; the bytes to store.
    pub fn tick(&mut self) -> [u8; 4] {
        self.0 = self.0.wrapping_add(1);
        self.0.to_le_bytes()
    }

    /// The day a key taken now is stamped with (`registry::NodeRecord::key_day`). It goes round after
    /// 256 days.
    #[must_use]
    pub fn day(self) -> u8 {
        (self.0 / 24) as u8
    }
}

/// The longest time between two renewals, in days: well inside the round of [`RunHours::day`].
pub const MAX_KEY_DAYS: u8 = 200;

/// Whether a key taken on `key_day` is to be renewed `today`: it is `every` days old, or older. `0`:
/// never by itself.
///
/// The days go round, so the key of a node that was away for 256 days looks new again. It is then due
/// `every` days later; nothing else hangs on it.
#[must_use]
pub fn key_due(key_day: u8, today: u8, every: u8) -> bool {
    every > 0 && today.wrapping_sub(key_day) >= every
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Due {
    addr: u32,
    /// In seconds: 16 of these are resident in the gateway.
    not_before_s: u32,
    unreached: u8,
    failed: u8,
    class: Class,
}

impl Due {
    fn may_be_asked(&self, now_ms: u64) -> bool {
        seconds(now_ms) >= self.not_before_s
    }

    /// Whether to ask it when it is heard: that ends the pause of a node that was not there.
    fn may_be_asked_if_heard(&self, now_ms: u64) -> bool {
        self.unreached > 0 || self.may_be_asked(now_ms)
    }
}

fn seconds(ms: u64) -> u32 {
    (ms / 1000) as u32
}

/// `first`, doubled per try before this one, up to `most`.
fn pause(first: u32, tries: u8, most: u32) -> u32 {
    (first << (tries.saturating_sub(1)).min(16)).min(most)
}

/// The nodes whose key is to be renewed, and the one whose exchange is under way.
#[derive(Debug, Default)]
pub struct Renewals {
    due: Vec<Due, CAPACITY>,
    /// This node took the request; its ANSWER is awaited until then.
    asked: Option<(u32, u64)>,
}

impl Renewals {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            due: Vec::new(),
            asked: None,
        }
    }

    /// `addr`'s key is to be renewed. Of a node that is in the list already this ends the pause.
    /// `false`: the list is full, which a registered node does not meet.
    pub fn request(&mut self, addr: u32, class: Class) -> bool {
        let due = Due {
            addr,
            not_before_s: 0,
            unreached: 0,
            failed: 0,
            class,
        };
        match self.find(addr) {
            Some(d) => *d = due,
            None => return self.due.push(due).is_ok(),
        }
        true
    }

    /// The node's class, as the host stores it.
    pub fn set_class(&mut self, addr: u32, class: Class) {
        if let Some(d) = self.find(addr) {
            d.class = class;
        }
    }

    /// The node proved its new key, was removed, or got another one.
    pub fn forget(&mut self, addr: u32) {
        self.due.retain(|d| d.addr != addr);
        self.asked = self.asked.filter(|&(node, _)| node != addr);
    }

    /// Nothing to do: no node is waiting.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.due.is_empty()
    }

    /// Whether `addr`'s key is to be renewed.
    #[must_use]
    pub fn is_due(&self, addr: u32) -> bool {
        self.due.iter().any(|d| d.addr == addr)
    }

    /// The nodes in the list, and whether each would be asked now if it were heard: what the ACK of
    /// its next uplink tells it (stay and listen), as [`heard`](Self::heard) comes after that ACK.
    pub fn iter(&self, now_ms: u64) -> impl Iterator<Item = (u32, bool)> {
        let free = self.asked.is_none();
        self.due
            .iter()
            .map(move |d| (d.addr, free && d.may_be_asked_if_heard(now_ms)))
    }

    /// `addr` was heard. Whether to ask it now, as it listens.
    pub fn heard(&mut self, addr: u32, now_ms: u64) -> bool {
        let free = self.asked.is_none();
        self.find(addr).is_some_and(|d| {
            let ask = free && d.may_be_asked_if_heard(now_ms);
            if d.unreached > 0 {
                (d.unreached, d.not_before_s) = (0, 0);
            }
            ask
        })
    }

    /// The listening node to ask now.
    #[must_use]
    pub fn listening_due(&self, now_ms: u64) -> Option<u32> {
        if self.asked.is_some() {
            return None;
        }
        self.due
            .iter()
            .find(|d| d.class == Class::Listening && d.may_be_asked(now_ms))
            .map(|d| d.addr)
    }

    /// `addr` took the request: its ANSWER is awaited.
    pub fn asked(&mut self, addr: u32, now_ms: u64) {
        self.asked = Some((addr, now_ms + ANSWER_WAIT_MS));
    }

    /// `addr` did not take the request, or the gateway could not send it.
    pub fn unreached(&mut self, addr: u32, now_ms: u64) {
        if let Some(d) = self.find(addr) {
            d.unreached = d.unreached.saturating_add(1);
            d.not_before_s = seconds(now_ms) + pause(UNREACHED_PAUSE_S, d.unreached, MAX_UNREACHED_PAUSE_S);
        }
    }

    /// The node whose ANSWER is awaited.
    #[must_use]
    pub fn awaited(&self) -> Option<u32> {
        self.asked.map(|(addr, _)| addr)
    }

    /// The node whose ANSWER did not come in time, if any: that exchange is over.
    pub fn expired(&mut self, now_ms: u64) -> Option<u32> {
        let (addr, _) = self.asked.filter(|&(_, until)| now_ms >= until)?;
        self.ended(addr, now_ms);
        Some(addr)
    }

    /// The exchange with `addr` is over. Its proof follows and ends it all
    /// ([`forget`](Self::forget)), or the next attempt comes after a pause.
    pub fn ended(&mut self, addr: u32, now_ms: u64) {
        self.asked = self.asked.filter(|&(node, _)| node != addr);
        if let Some(d) = self.find(addr) {
            d.unreached = 0;
            d.failed = d.failed.saturating_add(1);
            d.not_before_s = seconds(now_ms) + pause(FAILED_PAUSE_S, d.failed, MAX_FAILED_PAUSE_S);
        }
    }

    fn find(&mut self, addr: u32) -> Option<&mut Due> {
        self.due.iter_mut().find(|d| d.addr == addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec::Vec as StdVec;

    const S: u64 = 1000;

    fn may(r: &Renewals, now: u64) -> StdVec<(u32, bool)> {
        r.iter(now).collect()
    }

    #[test]
    fn the_age_of_a_key_is_the_hours_the_gateway_ran() {
        let mut h = RunHours::from_stored(None);
        assert_eq!(h.day(), 0);
        for _ in 0..24 * 31 {
            h = RunHours::from_stored(Some(h.tick())); // a boot every hour
        }
        assert_eq!(h.day(), 31);
        assert!(key_due(1, h.day(), 30) && !key_due(2, h.day(), 30));
        assert!(!key_due(0, h.day(), 0), "switched off");
        // Over the end of the round.
        for _ in 0..24 * 230 {
            h.tick();
        }
        assert_eq!(h.day(), 5);
        assert!(!key_due(250, h.day(), 30) && key_due(231, h.day(), 30));
        // The longest setting is reached, and lasts for weeks.
        assert!((200..=255).all(|age| key_due(7, 7u8.wrapping_add(age), MAX_KEY_DAYS)));
    }

    #[test]
    fn a_sleeping_node_is_asked_when_it_is_heard() {
        let mut r = Renewals::new();
        assert!(r.is_empty() && !r.heard(1, 0));
        assert!(r.request(1, Class::Sleeping));
        assert!(r.is_due(1) && !r.is_due(2) && !r.is_empty());
        assert_eq!(r.listening_due(0), None);
        assert!(!r.heard(2, 0), "another node");
        assert!(r.heard(1, 0));
        r.asked(1, 0);
        assert_eq!(r.awaited(), Some(1));
        assert!(!r.heard(1, 1), "asked already");
        r.ended(1, S);
        assert_eq!(r.awaited(), None);
        assert!(!r.heard(1, 2 * S), "its proof is awaited");
        r.forget(1);
        assert!(r.is_empty() && !r.is_due(1));
    }

    #[test]
    fn a_listening_node_is_asked_at_once() {
        let mut r = Renewals::new();
        r.request(1, Class::Sleeping);
        r.request(2, Class::Listening);
        r.request(3, Class::Listening);
        assert_eq!(r.listening_due(0), Some(2));
        r.unreached(2, 0);
        assert_eq!(r.listening_due(0), Some(3), "the next one meanwhile");
        r.set_class(3, Class::Sleeping);
        assert_eq!(r.listening_due(0), None);
        assert_eq!(r.listening_due(2 * S), Some(2));
    }

    #[test]
    fn one_exchange_at_a_time() {
        let mut r = Renewals::new();
        r.request(1, Class::Listening);
        r.request(2, Class::Listening);
        assert_eq!(may(&r, 0), [(1, true), (2, true)]);
        r.asked(1, 0);
        assert_eq!(r.listening_due(0), None);
        assert_eq!(may(&r, 0), [(1, false), (2, false)]);
        assert!(!r.heard(2, 0));
        assert_eq!(r.expired(ANSWER_WAIT_MS - 1), None);
        assert_eq!(r.expired(ANSWER_WAIT_MS), Some(1));
        assert_eq!(r.expired(ANSWER_WAIT_MS), None, "told once");
        assert_eq!(may(&r, ANSWER_WAIT_MS), [(1, false), (2, true)]);
        assert_eq!(r.listening_due(ANSWER_WAIT_MS), Some(2));
    }

    /// The end of one node's exchange says nothing about another's.
    #[test]
    fn only_the_awaited_node_ends_the_exchange() {
        let mut r = Renewals::new();
        r.request(1, Class::Listening);
        r.request(2, Class::Listening);
        r.asked(1, 0);
        r.ended(2, 0);
        r.forget(2);
        assert_eq!(r.awaited(), Some(1));
        r.forget(1);
        assert_eq!(r.awaited(), None);
    }

    #[test]
    fn a_node_that_is_away_is_asked_as_soon_as_it_is_back() {
        let mut r = Renewals::new();
        r.request(1, Class::Listening);
        let mut now = 0;
        for pause in [2, 4, 8, 16, 32, 64, 64, 64] {
            r.unreached(1, now);
            assert_eq!(r.listening_due(now + pause * S - 1), None);
            assert_eq!(
                may(&r, now),
                [(1, true)],
                "the ACK of its uplink tells it to stay"
            );
            now += pause * S;
            assert_eq!(r.listening_due(now), Some(1));
        }
        r.unreached(1, now);
        assert!(r.heard(1, now), "it is there");
        r.unreached(1, now);
        assert_eq!(
            r.listening_due(now + 2 * S),
            Some(1),
            "from the first pause again"
        );
    }

    #[test]
    fn a_node_that_never_finishes_is_asked_less_and_less() {
        let mut r = Renewals::new();
        r.request(1, Class::Listening);
        let mut now = 0;
        for pause in [10, 20, 40, 80, 160, 320, 640, 1280, 2560, 3600, 3600] {
            r.asked(1, now);
            r.ended(1, now);
            assert!(!r.heard(1, now + pause * S - 1), "hearing it changes nothing");
            now += pause * S;
            assert!(r.heard(1, now));
        }
        // Many failures later still (no overflow), and the host may ask for it again at once.
        for _ in 0..300 {
            r.ended(1, now);
        }
        assert!(!r.heard(1, now + 3599 * S));
        assert!(r.request(1, Class::Listening));
        assert!(r.heard(1, now));
        assert_eq!(may(&r, now).len(), 1, "one entry per node");
    }

    #[test]
    fn every_node_has_room() {
        let mut r = Renewals::new();
        for addr in 1..=CAPACITY as u32 {
            assert!(r.request(addr, Class::Sleeping));
        }
        assert!(r.request(3, Class::Listening), "in the list already");
        assert!(!r.request(100, Class::Sleeping));
    }
}
