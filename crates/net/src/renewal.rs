//! Key renewal kernel: how a paired node and its gateway replace their link key (docs/decisions.md, D37;
//! docs/firmware/radio.md "Key renewal"). The firmware moves the frames and writes the EEPROM; what
//! a frame says and which key is good for what is decided here.
//!
//! **What for.** A link key that is stolen, from a board without readout protection or from a
//! backup, opens everything recorded under it. After a renewal the old key is gone from both ends,
//! so what was recorded before stays closed, and a copy of the old key made before it is of no use
//! afterwards.
//!
//! **The exchange**: the X25519 agreement of the pairing ([`handshake`](crate::handshake)) under
//! the key both ends hold. The gateway starts it, when it knows that the node listens.
//!
//! ```text
//! gw    REQUEST   VERSION ‖ 1 ‖ E_gw
//! node  ANSWER    VERSION ‖ 2 ‖ E_node ‖ tag_node
//! gw    DONE      VERSION ‖ 3 ‖ tag_gw          once the new key is in the gateway's EEPROM
//! node  SAVED     VERSION ‖ 4                    under the new key, once it is in the node's
//! ```
//!
//! SAVED is what the node says at once, so that the old key can go. It carries nothing: the key it is
//! sealed with says it all, and any other uplink says the same, if this one is lost.
//!
//! Each is the payload of an ordinary confirmed link frame, so each is sealed under the present key,
//! acknowledged, repeated when it is lost, and accepted once (the replay lanes). Nobody without the
//! present key can start a renewal, answer one or sit in the middle of it. The present key also goes
//! into the new one ([`Purpose::Renewal`](crate::handshake::Purpose::Renewal)): the one the ANSWER is
//! sealed with, the node's only one.
//!
//! **Who holds what, when.** Power can go at any moment, on either end, and a node can be away for
//! a year. One rule carries it all: *the key the node has in its EEPROM is always one the gateway
//! holds, too.*
//!
//! * The gateway saves the new key **next to** the old one before it says DONE.
//! * The node replaces its key in one step, only on a valid DONE. Until then it changes nothing: a
//!   renewal cut off anywhere leaves it with the key it had, and it never holds two.
//! * The gateway takes frames under either key ([`NodeKeys`]) for as long as it holds both, and lets
//!   go of the old one only when a frame **opens under the new one**: the one proof that the node has
//!   it saved. A frame under the old key proves nothing (whoever stole that key can send one), so it
//!   changes nothing.
//!
//! So a key never expires, and a renewal is offered, never demanded. A renewal that got as far as
//! the gateway's EEPROM and no further is not undone: the next one writes its key over that one.
//!
//! **What does not restart.** The TX counters belong to the devices and go on across the renewal,
//! and so do the replay lanes: a new key starts neither of them over.

use crate::handshake::{LINK_KEY_LEN, PUBLIC_LEN, TAG_LEN};

/// Identifier of this exchange, the first payload byte of its frames: a peer built from a checkout
/// with another one is refused with a logged reason.
pub const VERSION: u8 = 1;
/// REQUEST payload: `VERSION ‖ 1 ‖ E_gw`.
pub const REQUEST_LEN: usize = 2 + PUBLIC_LEN;
/// ANSWER payload: `VERSION ‖ 2 ‖ E_node ‖ tag_node`.
pub const ANSWER_LEN: usize = 2 + PUBLIC_LEN + TAG_LEN;
/// DONE payload: `VERSION ‖ 3 ‖ tag_gw`.
pub const DONE_LEN: usize = 2 + TAG_LEN;
/// SAVED payload: `VERSION ‖ 4`.
pub const SAVED_LEN: usize = 2;
/// The longest payload of the exchange.
pub const MAX_LEN: usize = ANSWER_LEN;

// Within the radio MTU (74 B, `tower::radio::frame::MAX_PAYLOAD`), as in `handshake`.
const _: () = assert!(REQUEST_LEN <= MAX_LEN && DONE_LEN <= MAX_LEN && MAX_LEN <= 74);

/// One frame of the exchange.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Message<'a> {
    /// Gateway: here is my public key, let us renew.
    Request { e_gw: &'a [u8; PUBLIC_LEN] },
    /// Node: here is mine, and the proof that I have the new key.
    Answer {
        e_node: &'a [u8; PUBLIC_LEN],
        tag: &'a [u8; TAG_LEN],
    },
    /// Gateway: the proof that I have it, too, and it is saved.
    Done { tag: &'a [u8; TAG_LEN] },
    /// Node, under the new key: I have it saved.
    Saved,
}

/// Why a payload is no [`Message`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MessageError {
    /// The peer runs another exchange: it was built from another checkout.
    Version(u8),
    /// An unknown step, or a payload of another length than its step has.
    Malformed,
}

impl core::fmt::Display for MessageError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            MessageError::Version(v) => write!(f, "exchange {v}, not {VERSION} (another build)"),
            MessageError::Malformed => f.write_str("malformed"),
        }
    }
}

impl<'a> Message<'a> {
    /// Read a payload. Every length is exact: a tail is not ignored.
    pub fn parse(payload: &'a [u8]) -> Result<Self, MessageError> {
        let (&version, rest) = payload.split_first().ok_or(MessageError::Malformed)?;
        if version != VERSION {
            return Err(MessageError::Version(version));
        }
        let (&step, body) = rest.split_first().ok_or(MessageError::Malformed)?;
        match step {
            1 => body.try_into().ok().map(|e_gw| Message::Request { e_gw }),
            2 => body.split_first_chunk().and_then(|(e_node, tag)| {
                Some(Message::Answer {
                    e_node,
                    tag: tag.try_into().ok()?,
                })
            }),
            3 => body.try_into().ok().map(|tag| Message::Done { tag }),
            4 => body.is_empty().then_some(Message::Saved),
            _ => None,
        }
        .ok_or(MessageError::Malformed)
    }

    /// Write the payload into `out`; returns its length.
    pub fn encode(&self, out: &mut [u8; MAX_LEN]) -> usize {
        out[0] = VERSION;
        match self {
            Message::Request { e_gw } => {
                out[1] = 1;
                out[2..REQUEST_LEN].copy_from_slice(*e_gw);
                REQUEST_LEN
            }
            Message::Answer { e_node, tag } => {
                out[1] = 2;
                out[2..2 + PUBLIC_LEN].copy_from_slice(*e_node);
                out[2 + PUBLIC_LEN..].copy_from_slice(*tag);
                ANSWER_LEN
            }
            Message::Done { tag } => {
                out[1] = 3;
                out[2..DONE_LEN].copy_from_slice(*tag);
                DONE_LEN
            }
            Message::Saved => {
                out[1] = 4;
                SAVED_LEN
            }
        }
    }
}

/// The key a frame opened under ([`NodeKeys::open`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    Current,
    Next,
}

/// What the gateway holds for one node: its key and, from the moment a renewal's new key is saved
/// until the node proves that it has it saved as well, that one. The RAM side; the registry
/// (`tower_gateway::registry`) keeps the same two in the EEPROM, and is always written **first**.
#[derive(Clone, Copy)]
pub struct NodeKeys {
    current: [u8; LINK_KEY_LEN],
    next: Option<[u8; LINK_KEY_LEN]>,
    /// Seal with `next`: the last sign of the node says that it is there already.
    seal_next: bool,
}

impl NodeKeys {
    /// A node with one key.
    #[must_use]
    pub const fn new(current: [u8; LINK_KEY_LEN]) -> Self {
        Self {
            current,
            next: None,
            seal_next: false,
        }
    }

    /// What the registry holds after a boot, with the key of a renewal the node has not proved yet,
    /// if there is one. The registry can still name the key twice (the power went between its two
    /// writes, `tower_gateway::registry::promote`): that is one key.
    #[must_use]
    pub fn restored(current: [u8; LINK_KEY_LEN], next: Option<[u8; LINK_KEY_LEN]>) -> Self {
        Self {
            next: next.filter(|n| *n != current),
            ..Self::new(current)
        }
    }

    /// The node's key: the one the next renewal replaces, unless a frame opens under
    /// [`next`](Self::next) first.
    #[must_use]
    pub fn current(&self) -> &[u8; LINK_KEY_LEN] {
        &self.current
    }

    /// The new key of a renewal the node has not proved yet.
    #[must_use]
    pub fn next(&self) -> Option<&[u8; LINK_KEY_LEN]> {
        self.next.as_ref()
    }

    /// The key to seal a frame to the node with.
    #[must_use]
    pub fn sealing(&self) -> &[u8; LINK_KEY_LEN] {
        match &self.next {
            Some(next) if self.seal_next => next,
            _ => &self.current,
        }
    }

    /// Open a frame from the node: `open` is tried with the present key, then with the new one.
    pub fn open<T>(&self, mut open: impl FnMut(&[u8; LINK_KEY_LEN]) -> Option<T>) -> Option<(T, Opened)> {
        open(&self.current)
            .map(|t| (t, Opened::Current))
            .or_else(|| open(self.next.as_ref()?).map(|t| (t, Opened::Next)))
    }

    /// The new key is **in the EEPROM** next to the present one: take it for the node's frames, too.
    /// It replaces the one of a renewal that ended before the node had it.
    pub fn saved(&mut self, next: [u8; LINK_KEY_LEN]) {
        *self = Self::restored(self.current, Some(next));
    }

    /// A frame from the node was accepted that opened under `by`. `true`: it was the new key, so the
    /// node has it saved, and the old one is gone from here. Now it has to go from the EEPROM
    /// (`tower_gateway::registry::promote`).
    #[must_use]
    pub fn accepted(&mut self, by: Opened) -> bool {
        self.seal_next = false;
        match (by, self.next.take()) {
            (Opened::Next, Some(next)) => {
                self.current = next;
                true
            }
            // Under the old key: it proves nothing. The new one stays, for as long as it takes.
            (_, next) => {
                self.next = next;
                false
            }
        }
    }

    /// The node acknowledged a frame, so it has the key that one was sealed with (see
    /// [`sealing`](Self::sealing)). `true` as for [`accepted`](Self::accepted).
    #[must_use]
    pub fn answered(&mut self) -> bool {
        self.accepted(if self.seal_next {
            Opened::Next
        } else {
            Opened::Current
        })
    }

    /// The node did not acknowledge a frame. With two keys held, it may have the other one: the next
    /// frame is sealed with that. (Its uplinks tell, but a listening node need not have sent any
    /// since it saved the new key.)
    pub fn unanswered(&mut self) {
        self.seal_next = self.next.is_some() && !self.seal_next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handshake::{ENTROPY_LEN, Ephemeral, Purpose, Role, Session, Transcript, key_schedule};

    const NODE: u32 = 0x0000_00BB;
    const GW: u32 = 0x2222_2222;
    const OLD: [u8; LINK_KEY_LEN] = *b"the present key.";

    /// A test vector from its hex digits.
    fn h<const N: usize>(s: &str) -> [u8; N] {
        assert_eq!(s.len(), 2 * N);
        core::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap())
    }

    fn eph(seed: u8) -> Ephemeral {
        Ephemeral::from_entropy(&[seed; ENTROPY_LEN])
    }

    /// The schedule of a renewal, against an independent implementation (Python's `hmac` and
    /// `hashlib`): the values of the RFC 7748 example the pairing's golden uses, and [`OLD`].
    #[test]
    fn key_schedule_golden() {
        let e_node = h("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a");
        let e_gw = h("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f");
        let shared = h("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742");
        let t = Transcript {
            node_addr: NODE,
            gw_addr: GW,
            e_node: &e_node,
            e_gw: &e_gw,
        };
        assert_eq!(
            t.hash(Purpose::Renewal(&OLD)).as_slice(),
            &h::<32>("1a098abc411048d865336798c7903e1310c2d73ebd64e59e95a04dcc84a9067d")
        );
        let s = key_schedule(Purpose::Renewal(&OLD), &shared, &t);
        assert_eq!(s.link_key(), &h("39fe92ebc018efb70efd7e11496cf036"));
        assert_eq!(s.tag(Role::Gateway), &h("c118a13f43ab19c4"));
        assert_eq!(s.tag(Role::Node), &h("1f5a942b170303f5"));
        // Neither the pairing's schedule nor another old key gives any of it.
        let mut other = OLD;
        other[15] ^= 1;
        for p in [Purpose::Pairing, Purpose::Renewal(&other)] {
            let o = key_schedule(p, &shared, &t);
            assert_ne!(o.link_key(), s.link_key());
            assert_ne!(o.tag(Role::Gateway), s.tag(Role::Gateway));
            assert_ne!(o.tag(Role::Node), s.tag(Role::Node));
        }
    }

    /// One end's half of a renewal.
    fn half(own: &Ephemeral, peer: &[u8; PUBLIC_LEN], role: Role, old: &[u8; LINK_KEY_LEN]) -> Session {
        own.session(Purpose::Renewal(old), peer, role, NODE, GW).unwrap()
    }

    /// The whole exchange over its own payloads: both ends get one new key, and each sees the
    /// other's proof of it.
    #[test]
    fn the_exchange() {
        let (gw, node) = (eph(1), eph(2));
        let mut frame = [0u8; MAX_LEN];

        let n = Message::Request { e_gw: gw.public() }.encode(&mut frame);
        let Ok(Message::Request { e_gw }) = Message::parse(&frame[..n]) else {
            panic!("a request")
        };
        let at_node = half(&node, e_gw, Role::Node, &OLD);

        let n = Message::Answer {
            e_node: node.public(),
            tag: at_node.tag(Role::Node),
        }
        .encode(&mut frame);
        let Ok(Message::Answer { e_node, tag }) = Message::parse(&frame[..n]) else {
            panic!("an answer")
        };
        let at_gw = half(&gw, e_node, Role::Gateway, &OLD);
        assert!(at_gw.verify(Role::Node, tag));

        let n = Message::Done {
            tag: at_gw.tag(Role::Gateway),
        }
        .encode(&mut frame);
        let Ok(Message::Done { tag }) = Message::parse(&frame[..n]) else {
            panic!("a done")
        };
        assert!(at_node.verify(Role::Gateway, tag));
        assert!(
            !at_node.verify(Role::Gateway, at_node.tag(Role::Node)),
            "its own proof, sent back"
        );
        assert_eq!(at_node.link_key(), at_gw.link_key());
        assert_ne!(at_node.link_key(), &OLD);
    }

    /// An answer to an earlier request (recorded, or late) does not fit the present one: the gateway
    /// drew another key since. Nor does one from a node that holds another old key.
    #[test]
    fn an_answer_fits_its_own_request_only() {
        let (gw, later, node) = (eph(1), eph(3), eph(2));
        let answer = half(&node, gw.public(), Role::Node, &OLD);
        let tag = answer.tag(Role::Node);
        assert!(half(&gw, node.public(), Role::Gateway, &OLD).verify(Role::Node, tag));
        assert!(!half(&later, node.public(), Role::Gateway, &OLD).verify(Role::Node, tag));
        assert!(!half(&gw, node.public(), Role::Gateway, &[7; 16]).verify(Role::Node, tag));
    }

    /// Only the exact payloads are messages.
    #[test]
    fn payloads_are_exact() {
        let (e, tag) = ([0xAB; PUBLIC_LEN], [0xCD; TAG_LEN]);
        let messages = [
            (Message::Request { e_gw: &e }, REQUEST_LEN),
            (
                Message::Answer {
                    e_node: &e,
                    tag: &tag,
                },
                ANSWER_LEN,
            ),
            (Message::Done { tag: &tag }, DONE_LEN),
            (Message::Saved, SAVED_LEN),
        ];
        for (m, len) in messages {
            let mut out = [0u8; MAX_LEN];
            assert_eq!(m.encode(&mut out), len);
            assert_eq!(Message::parse(&out[..len]), Ok(m));
            for cut in 1..len {
                assert_eq!(
                    Message::parse(&out[..cut]),
                    Err(MessageError::Malformed),
                    "{m:?} cut to {cut}"
                );
            }
            let mut long = [0u8; MAX_LEN + 1];
            long[..len].copy_from_slice(&out[..len]);
            assert_eq!(
                Message::parse(&long[..=len]),
                Err(MessageError::Malformed),
                "{m:?} and a tail"
            );
            out[0] = VERSION + 1;
            assert_eq!(
                Message::parse(&out[..len]),
                Err(MessageError::Version(VERSION + 1))
            );
            (out[0], out[1]) = (VERSION, 5);
            assert_eq!(
                Message::parse(&out[..len]),
                Err(MessageError::Malformed),
                "no such step"
            );
        }
        assert_eq!(Message::parse(&[]), Err(MessageError::Malformed));
        assert_eq!((REQUEST_LEN, ANSWER_LEN, DONE_LEN, SAVED_LEN), (34, 42, 10, 2));
    }

    const A: [u8; 16] = [0xA; 16];
    const B: [u8; 16] = [0xB; 16];
    const C: [u8; 16] = [0xC; 16];

    fn held(k: &NodeKeys) -> ([u8; 16], Option<[u8; 16]>, [u8; 16]) {
        (*k.current(), k.next().copied(), *k.sealing())
    }

    /// A frame sealed with `key`.
    fn from_node(k: &mut NodeKeys, key: [u8; 16]) -> Option<bool> {
        let ((), by) = k.open(|try_key| (*try_key == key).then_some(()))?;
        Some(k.accepted(by))
    }

    /// The old key goes with the first frame under the new one, and only then.
    #[test]
    fn the_old_key_goes_when_the_node_proves_the_new_one() {
        let mut k = NodeKeys::new(A);
        assert_eq!(from_node(&mut k, B), None, "not known yet");
        k.saved(B);
        assert_eq!(held(&k), (A, Some(B), A), "both, the old one to talk with");
        // Any number of frames under the old key change nothing: the node may still be on it, and
        // so may a thief.
        for _ in 0..3 {
            assert_eq!(from_node(&mut k, A), Some(false));
            assert_eq!(held(&k), (A, Some(B), A));
        }
        assert_eq!(from_node(&mut k, B), Some(true));
        assert_eq!(held(&k), (B, None, B));
        assert_eq!(
            from_node(&mut k, A),
            None,
            "a copy of the old key is of no use any more"
        );
        assert_eq!(from_node(&mut k, B), Some(false), "said once");
    }

    /// A renewal the node never heard the end of is replaced by the next.
    #[test]
    fn a_later_renewal_replaces_an_unfinished_one() {
        let mut k = NodeKeys::new(A);
        k.saved(B);
        k.saved(C);
        assert_eq!(held(&k), (A, Some(C), A));
        assert_eq!(from_node(&mut k, B), None);
        assert_eq!(from_node(&mut k, C), Some(true));
    }

    /// A listening node that saved the new key and has not sent anything since is reached with the
    /// second attempt; the first sign of it settles the matter.
    #[test]
    fn an_unanswered_frame_is_tried_with_the_other_key() {
        let mut k = NodeKeys::new(A);
        k.unanswered();
        assert_eq!(k.sealing(), &A, "one key: nothing else to try");
        k.saved(B);
        for key in [A, B, A, B] {
            assert_eq!(k.sealing(), &key);
            k.unanswered();
        }
        k.unanswered();
        assert_eq!(k.sealing(), &B);
        assert_eq!(from_node(&mut k, A), Some(false));
        assert_eq!(k.sealing(), &A, "it is still on the old one");
    }

    /// An acknowledgement comes from a node that has the key the frame was sealed with.
    #[test]
    fn an_acknowledgement_proves_the_key_it_answers() {
        let mut k = NodeKeys::new(A);
        assert!(!k.answered());
        k.saved(B);
        assert!(!k.answered(), "of a frame under the old key");
        assert_eq!(held(&k), (A, Some(B), A));
        k.unanswered();
        assert!(k.answered(), "of one under the new key");
        assert_eq!(held(&k), (B, None, B));
        assert!(!k.answered(), "said once");
    }

    /// The registry can name one key twice after a cut: that is a node with one key.
    #[test]
    fn restored_with_the_same_key_twice() {
        assert_eq!(held(&NodeKeys::restored(A, Some(A))), (A, None, A));
        assert_eq!(held(&NodeKeys::restored(A, Some(B))), (A, Some(B), A));
        assert_eq!(held(&NodeKeys::restored(A, None)), (A, None, A));
    }
}
