//! Pairing v4 handshake kernel: X25519 key agreement, the HKDF-SHA256 key schedule and the
//! HMAC-SHA256 key-confirmation tags (docs/firmware/radio.md "OTA pairing").
//!
//! The firmware's `tower::radio::net` runs the radio exchange; everything that decides a key
//! or accepts a peer's proof is here, so it is tested on the host against published vectors and
//! an independent reference.
//!
//! ```text
//! node  JOIN_REQ      VERSION ‖ E_node                   public framing key, dest 0
//! gw    JOIN_RESP     VERSION ‖ E_gw ‖ tag_gw             public framing key
//! node  JOIN_CONFIRM  VERSION ‖ tag_node                 sealed under the NEW link key
//! ```
//!
//! Values (both ends compute them from their own secret and the peer's public key):
//!
//! ```text
//! E_node, E_gw = X25519 public keys, fresh per handshake, from the hardware TRNG only
//! th       = SHA-256("tower pairing v4" ‖ node_addr LE ‖ gw_addr LE ‖ E_node ‖ E_gw)
//!                                                                    (the transcript hash)
//! shared   = X25519(e_own, E_peer)                       (all-zero = refused, see below)
//! okm      = HKDF-SHA256(salt = th, ikm = shared, info = "tower pairing v4"), 32 bytes
//! link_key = okm[0..16]   confirm_key = okm[16..32]
//! tag_gw   = HMAC-SHA256(confirm_key, "gw" ‖ th)[..8]
//! tag_node = HMAC-SHA256(confirm_key, "node" ‖ th)[..8]
//! ```
//!
//! The renewal of a node's key ([`renewal`](crate::renewal)) runs the same agreement with other
//! frames and two differences ([`Purpose::Renewal`]): its label is `"tower renewal v1"` in every
//! place above, and the present key goes into the key schedule behind the shared secret, `ikm =
//! shared ‖ old_key`. So the new key is secret as long as **either** of the two is.
//!
//! Every public value (both addresses, both public keys) enters the transcript hash, so the link
//! key and both tags bind all of them: a peer that saw anything different (a substituted key or
//! address) derives a different key, its tag fails, and nothing is committed. The 2-byte vs
//! 4-byte role labels of the tags give messages of different lengths, so they can't collide.
//!
//! **What it protects against.** A passive eavesdropper learns nothing about the link key, during
//! the pairing or from a recording later. An *active* attacker inside the pairing window is
//! **not** detected: it can run one handshake with each side (an unauthenticated Diffie-Hellman),
//! or simply answer the node itself. Up to v3 both ends logged a 6-digit code for a person to
//! compare, with a commitment round that kept an attacker from steering it; a node has a button
//! and a LED but no display, so nobody compared it, and the code went with its round (D36 in
//! docs/decisions.md). What stands against an active attacker is the short window somebody has to open, and,
//! where that is not enough, adding the node over the cable: a random key handed to both ends by
//! the PC, no key agreement on air at all (docs/security-model.md).
//!
//! Secrets (`Ephemeral`, `Session`, the shared secret and the HKDF output) are zeroized when
//! dropped or right after use. Not wiped are the hash and MAC states of the key schedule and the
//! copies the compiler makes, all on the stack, until later calls overwrite them; the link key
//! itself stays in RAM and in the EEPROM as long as the pairing does.

use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use zeroize::Zeroize;

use crate::x25519::{BASEPOINT, x25519};

/// Handshake identifier, the first payload byte of every pairing frame. A peer built from a
/// checkout with another handshake is refused on it with a logged reason, instead of failing
/// later without one. Every handshake that ever went on air has its own (v3, with the code and
/// its commitment round, used `3`), so a value is never reused.
pub const VERSION: u8 = 4;
/// X25519 public key length.
pub const PUBLIC_LEN: usize = 32;
/// Truncated HMAC-SHA256 confirmation tag length.
pub const TAG_LEN: usize = 8;
/// Derived AES-128 link key length.
pub const LINK_KEY_LEN: usize = 16;
/// JOIN_REQ payload: `VERSION ‖ E_node`.
pub const REQ_LEN: usize = 1 + PUBLIC_LEN;
/// JOIN_RESP payload: `VERSION ‖ E_gw ‖ tag_gw`.
pub const RESP_LEN: usize = 1 + PUBLIC_LEN + TAG_LEN;
/// JOIN_CONFIRM payload: `VERSION ‖ tag_node`.
pub const CONFIRM_LEN: usize = 1 + TAG_LEN;
/// Domain label of the pairing: the transcript prefix and the HKDF info.
pub const LABEL: &[u8; 16] = b"tower pairing v4";
/// Domain label of a key renewal, in the same two places.
pub const RENEWAL_LABEL: &[u8; 16] = b"tower renewal v1";
/// Hardware TRNG output an [`Ephemeral`]'s 32-byte secret is condensed from.
pub const ENTROPY_LEN: usize = 64;
/// Domain label for hashing the TRNG entropy into an X25519 secret.
const EPHEMERAL_LABEL: &[u8] = b"tower pairing v4 ephemeral";

// Every pairing payload fits the radio MTU (74 B, `tower_radio::frame::MAX_PAYLOAD`; the network
// layer refuses anything larger), repeated here because this crate does not depend on that one.
const _: () = assert!(REQ_LEN <= 74 && RESP_LEN <= 74 && CONFIRM_LEN <= 74);

/// Which side computes or checks a confirmation tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    /// The gateway (it opened the pairing window); its tag rides the JOIN_RESP.
    Gateway,
    /// The joining node; its tag rides the JOIN_CONFIRM.
    Node,
}

impl Role {
    fn label(self) -> &'static [u8] {
        match self {
            Role::Gateway => b"gw",
            Role::Node => b"node",
        }
    }
}

/// What a key agreement is for: it decides the label, and whether a key both ends already hold goes
/// into the new one. (No `Debug`: it may hold a link key.)
#[derive(Clone, Copy)]
pub enum Purpose<'a> {
    /// A new node: nothing shared before.
    Pairing,
    /// A new key for a paired node, with the link key it has mixed in.
    Renewal(&'a [u8; LINK_KEY_LEN]),
}

impl Purpose<'_> {
    fn label(self) -> &'static [u8; 16] {
        match self {
            Purpose::Pairing => LABEL,
            Purpose::Renewal(_) => RENEWAL_LABEL,
        }
    }
}

/// One side's ephemeral X25519 key pair. The gateway's answers **one** request; the node repeats
/// its own until something answers, and then draws a new one. The secret is zeroized on drop.
pub struct Ephemeral {
    secret: [u8; 32],
    public: [u8; PUBLIC_LEN],
}

impl Ephemeral {
    /// Derive a key pair from [`ENTROPY_LEN`] bytes of hardware TRNG output: the secret is
    /// `SHA-256("tower pairing v4 ephemeral" ‖ entropy)` (a condensing step: twice the entropy
    /// the scalar needs, hashed, so a modestly biased TRNG word still yields a uniform scalar),
    /// clamped by X25519 itself. Costs one X25519 scalar multiplication (the public key).
    #[must_use]
    pub fn from_entropy(entropy: &[u8; ENTROPY_LEN]) -> Self {
        let mut secret: [u8; 32] = Sha256::new()
            .chain_update(EPHEMERAL_LABEL)
            .chain_update(entropy)
            .finalize()
            .into();
        let e = Self::from_secret(&secret);
        secret.zeroize();
        e
    }

    /// A key pair from a given 32-byte X25519 secret (RFC 7748 test vectors and the KATs;
    /// production code uses [`from_entropy`](Self::from_entropy)).
    #[must_use]
    pub fn from_secret(secret: &[u8; 32]) -> Self {
        Self {
            secret: *secret,
            public: x25519(secret, &BASEPOINT),
        }
    }

    /// The public key `E` sent to the peer.
    #[must_use]
    pub fn public(&self) -> &[u8; PUBLIC_LEN] {
        &self.public
    }

    /// Run this side's half of the handshake against the peer's public key: the X25519 shared
    /// secret, the key schedule and both confirmation tags. `own_role` says which public key is
    /// the node's and which the gateway's. `None` if the peer's key is a low-order point (the
    /// shared secret would be all zero, i.e. known to anyone: refused, never used as key
    /// material).
    #[must_use]
    pub fn session(
        &self,
        purpose: Purpose<'_>,
        peer: &[u8; PUBLIC_LEN],
        own_role: Role,
        node_addr: u32,
        gw_addr: u32,
    ) -> Option<Session> {
        let mut shared = shared_secret(&self.secret, peer)?;
        let (e_node, e_gw) = match own_role {
            Role::Node => (&self.public, peer),
            Role::Gateway => (peer, &self.public),
        };
        let s = key_schedule(
            purpose,
            &shared,
            &Transcript {
                node_addr,
                gw_addr,
                e_node,
                e_gw,
            },
        );
        shared.zeroize();
        Some(s)
    }
}

impl Drop for Ephemeral {
    fn drop(&mut self) {
        self.zeroize();
    }
}

/// Wipes the secret (the public key is public). Also what makes `Option<Ephemeral>::zeroize`
/// available, which wipes the bytes a value moved out of an `Option` (`take`) leaves behind: the
/// moved copy's drop cannot reach them.
impl Zeroize for Ephemeral {
    fn zeroize(&mut self) {
        self.secret.zeroize();
    }
}

/// The public values both ends must agree on (each from its own point of view): the two
/// addresses and the two public keys.
#[derive(Debug, Clone, Copy)]
pub struct Transcript<'a> {
    pub node_addr: u32,
    pub gw_addr: u32,
    pub e_node: &'a [u8; PUBLIC_LEN],
    pub e_gw: &'a [u8; PUBLIC_LEN],
}

impl Transcript<'_> {
    /// The transcript hash `th = SHA-256(label ‖ node_addr LE ‖ gw_addr LE ‖ E_node ‖ E_gw)`,
    /// the label the [`Purpose`]'s: every field has a fixed length, so the encoding is unambiguous.
    #[must_use]
    pub fn hash(&self, purpose: Purpose<'_>) -> [u8; 32] {
        Sha256::new()
            .chain_update(purpose.label())
            .chain_update(self.node_addr.to_le_bytes())
            .chain_update(self.gw_addr.to_le_bytes())
            .chain_update(self.e_node)
            .chain_update(self.e_gw)
            .finalize()
            .into()
    }
}

/// The outcome of a handshake on one side: the link key both ends now share and the two expected
/// confirmation tags. Zeroized on drop.
pub struct Session {
    link_key: [u8; LINK_KEY_LEN],
    tag_gw: [u8; TAG_LEN],
    tag_node: [u8; TAG_LEN],
}

impl Session {
    /// The AES-128 link key (the per-node key both ends install).
    #[must_use]
    pub fn link_key(&self) -> &[u8; LINK_KEY_LEN] {
        &self.link_key
    }

    /// The confirmation tag `role` sends.
    #[must_use]
    pub fn tag(&self, role: Role) -> &[u8; TAG_LEN] {
        match role {
            Role::Gateway => &self.tag_gw,
            Role::Node => &self.tag_node,
        }
    }

    /// Whether `received` is exactly `role`'s confirmation tag (constant time over the tag).
    #[must_use]
    pub fn verify(&self, role: Role, received: &[u8]) -> bool {
        received.len() == TAG_LEN && ct_eq(self.tag(role), received)
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.link_key.zeroize();
        self.tag_gw.zeroize();
        self.tag_node.zeroize();
    }
}

/// X25519 (RFC 7748) of `secret` and `peer`, refusing an all-zero result: the output of a
/// low-order (small-subgroup) peer point, which an attacker can force and then knows. The check
/// is the RFC 7748 §6.1 "MAY check" made mandatory.
#[must_use]
pub fn shared_secret(secret: &[u8; 32], peer: &[u8; PUBLIC_LEN]) -> Option<[u8; 32]> {
    let mut k = x25519(secret, peer);
    if k.iter().fold(0u8, |acc, &b| acc | b) == 0 {
        k.zeroize();
        return None;
    }
    Some(k)
}

/// The key schedule (see the module docs) from an X25519 `shared` secret, the present key of a
/// renewal and the transcript.
#[must_use]
pub fn key_schedule(purpose: Purpose<'_>, shared: &[u8; 32], t: &Transcript) -> Session {
    let th = t.hash(purpose);
    // `shared ‖ old_key`, both of a fixed length; a pairing has the shared secret alone.
    let mut ikm = [0u8; 32 + LINK_KEY_LEN];
    ikm[..32].copy_from_slice(shared);
    let ikm_len = match purpose {
        Purpose::Pairing => 32,
        Purpose::Renewal(old_key) => {
            ikm[32..].copy_from_slice(old_key);
            ikm.len()
        }
    };
    let mut okm = [0u8; 2 * LINK_KEY_LEN];
    Hkdf::<Sha256>::new(Some(&th), &ikm[..ikm_len])
        .expand(purpose.label(), &mut okm)
        .expect("32 B is far below HKDF-SHA256's 8160 B limit");
    ikm.zeroize();

    let mut link_key = [0u8; LINK_KEY_LEN];
    link_key.copy_from_slice(&okm[..LINK_KEY_LEN]);
    let confirm_key = &okm[LINK_KEY_LEN..];
    let tag = |role: Role| {
        let mut mac =
            <Hmac<Sha256> as KeyInit>::new_from_slice(confirm_key).expect("HMAC takes any key length");
        mac.update(role.label());
        mac.update(&th);
        let full = mac.finalize().into_bytes();
        let mut t = [0u8; TAG_LEN];
        t.copy_from_slice(&full[..TAG_LEN]);
        t
    };
    let s = Session {
        link_key,
        tag_gw: tag(Role::Gateway),
        tag_node: tag(Role::Node),
    };
    okm.zeroize();
    link_key.zeroize();
    s
}

/// Constant-time equality of two equal-length byte strings (the length itself is public).
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    core::hint::black_box(diff) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Parse a 64-hex-digit test vector.
    fn h32(s: &str) -> [u8; 32] {
        let mut out = [0u8; 32];
        for (i, b) in out.iter_mut().enumerate() {
            *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap();
        }
        out
    }

    // RFC 7748 §6.1 Diffie-Hellman test.
    const ALICE_SK: &str = "77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a";
    const ALICE_PK: &str = "8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a";
    const BOB_SK: &str = "5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb";
    const BOB_PK: &str = "de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f";
    const SHARED: &str = "4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742";

    const NODE: u32 = 0x0000_00BB;
    const GW: u32 = 0x2222_2222;

    /// Node = Alice, gateway = Bob of RFC 7748 §6.1.
    fn node() -> Ephemeral {
        Ephemeral::from_secret(&h32(ALICE_SK))
    }
    fn gateway() -> Ephemeral {
        Ephemeral::from_secret(&h32(BOB_SK))
    }

    /// RFC 7748 §5.2: the two single-shot X25519 vectors (scalar, u-coordinate) → output.
    #[test]
    fn rfc7748_5_2_vectors() {
        let v = [
            (
                "a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4",
                "e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c",
                "c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552",
            ),
            (
                "4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d",
                "e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493",
                "95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957",
            ),
        ];
        for (k, u, out) in v {
            assert_eq!(shared_secret(&h32(k), &h32(u)), Some(h32(out)));
        }
    }

    /// RFC 7748 §5.2 iterated test: k = u = 9, then `k, u = X25519(k, u), k`; pinned after 1
    /// and 1000 iterations (the 1,000,000-iteration value is too slow for a unit test).
    #[test]
    fn rfc7748_5_2_iterated() {
        let (mut k, mut u) = (BASEPOINT, BASEPOINT);
        for i in 1..=1000 {
            let next = x25519(&k, &u);
            u = k;
            k = next;
            if i == 1 {
                assert_eq!(
                    k,
                    h32("422c8e7a6227d7bca1350b3e2bb7279f7897b87bb6854b783c60e80311ae3079")
                );
            }
        }
        assert_eq!(
            k,
            h32("684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51")
        );
    }

    /// RFC 7748 §6.1: both public keys and the shared secret, from both sides.
    #[test]
    fn rfc7748_6_1_diffie_hellman() {
        let (alice, bob) = (node(), gateway());
        assert_eq!(alice.public(), &h32(ALICE_PK));
        assert_eq!(bob.public(), &h32(BOB_PK));
        assert_eq!(shared_secret(&h32(ALICE_SK), bob.public()), Some(h32(SHARED)));
        assert_eq!(shared_secret(&h32(BOB_SK), alice.public()), Some(h32(SHARED)));
    }

    /// RFC 5869 test case 1 (HKDF-SHA256), through the same `hkdf` + `sha2` the schedule uses.
    #[test]
    fn rfc5869_case_1() {
        let ikm = [0x0bu8; 22];
        let salt: [u8; 13] = core::array::from_fn(|i| i as u8);
        let info: [u8; 10] = core::array::from_fn(|i| 0xf0 + i as u8);
        let mut okm = [0u8; 42];
        Hkdf::<Sha256>::new(Some(&salt), &ikm)
            .expand(&info, &mut okm)
            .unwrap();
        let expect = [
            0x3c, 0xb2, 0x5f, 0x25, 0xfa, 0xac, 0xd5, 0x7a, 0x90, 0x43, 0x4f, 0x64, 0xd0, 0x36, 0x2f, 0x2a,
            0x2d, 0x2d, 0x0a, 0x90, 0xcf, 0x1a, 0x5a, 0x4c, 0x5d, 0xb0, 0x2d, 0x56, 0xec, 0xc4, 0xc5, 0xbf,
            0x34, 0x00, 0x72, 0x08, 0xd5, 0xb8, 0x87, 0x18, 0x58, 0x65,
        ];
        assert_eq!(okm, expect);
    }

    /// The golden transcript: node = Alice, gateway = Bob, the golden addresses.
    fn golden_transcript<'a>(e_node: &'a [u8; 32], e_gw: &'a [u8; 32]) -> Transcript<'a> {
        Transcript {
            node_addr: NODE,
            gw_addr: GW,
            e_node,
            e_gw,
        }
    }

    /// The golden link key and tags (see [`key_schedule_golden`]).
    const LINK_KEY: [u8; LINK_KEY_LEN] = [
        0x4b, 0xb5, 0xa8, 0xb2, 0xa2, 0xa3, 0x32, 0xd8, 0x98, 0xd2, 0x58, 0x56, 0x1a, 0xf6, 0x66, 0xd5,
    ];
    const TAG_GW: [u8; TAG_LEN] = [0xb8, 0x9a, 0x69, 0x62, 0x1a, 0x20, 0x44, 0x5d];
    const TAG_NODE: [u8; TAG_LEN] = [0x3b, 0x64, 0x76, 0x4d, 0xbe, 0x84, 0xb0, 0x75];

    /// The transcript hash and the whole schedule, pinned against an independent implementation
    /// (Python: RFC 7748 ladder + stdlib `hmac`/`hashlib`).
    #[test]
    fn key_schedule_golden() {
        let (e_node, e_gw) = (h32(ALICE_PK), h32(BOB_PK));
        let t = golden_transcript(&e_node, &e_gw);
        assert_eq!(
            t.hash(Purpose::Pairing),
            h32("dd49e4548adb02bd2ba7d054a61d95a9f9d8dd4c9278a26c9259d79caa9b75a6")
        );
        let s = key_schedule(Purpose::Pairing, &h32(SHARED), &t);
        assert_eq!(s.link_key(), &LINK_KEY);
        assert_eq!(s.tag(Role::Gateway), &TAG_GW);
        assert_eq!(s.tag(Role::Node), &TAG_NODE);
    }

    /// The honest exchange: both sides agree on the link key and both tags, and each verifies the
    /// other's tag.
    #[test]
    fn both_sides_agree() {
        let (n, g) = (node(), gateway());
        // JOIN_REQ carries E_node; the gateway runs its half before it answers.
        let at_gw = g
            .session(Purpose::Pairing, n.public(), Role::Gateway, NODE, GW)
            .unwrap();
        // JOIN_RESP carries E_gw and the gateway's tag, JOIN_CONFIRM the node's.
        let at_node = n
            .session(Purpose::Pairing, g.public(), Role::Node, NODE, GW)
            .unwrap();
        assert_eq!(at_node.link_key(), at_gw.link_key());
        assert_eq!(at_node.link_key(), &LINK_KEY, "same as the golden schedule");
        assert!(at_node.verify(Role::Gateway, at_gw.tag(Role::Gateway)));
        assert!(at_gw.verify(Role::Node, at_node.tag(Role::Node)));
        // The roles' tags differ, so one side's tag can't be reflected back as the other's.
        assert_ne!(at_gw.tag(Role::Gateway), at_gw.tag(Role::Node));
        assert!(!at_gw.verify(Role::Node, at_gw.tag(Role::Gateway)));
    }

    /// A man in the middle that runs one handshake with each side (its own key towards both)
    /// holds two different sessions: it can't make the two ends share one key, nor pass one
    /// side's tag on to the other. (That it can hold the two sessions at all is the documented
    /// limit of an unauthenticated agreement.)
    #[test]
    fn mitm_sessions_differ_on_the_two_sides() {
        let (n, g) = (node(), gateway());
        let mitm = Ephemeral::from_entropy(&[0x5a; ENTROPY_LEN]);
        // Towards the gateway the attacker plays the node; towards the node, the gateway.
        let at_gw = g
            .session(Purpose::Pairing, mitm.public(), Role::Gateway, NODE, GW)
            .unwrap();
        let at_node = n
            .session(Purpose::Pairing, mitm.public(), Role::Node, NODE, GW)
            .unwrap();
        assert!(!at_node.verify(Role::Gateway, at_gw.tag(Role::Gateway)));
        assert!(!at_gw.verify(Role::Node, at_node.tag(Role::Node)));
        assert_ne!(at_node.link_key(), at_gw.link_key());
    }

    /// The link key and both tags bind both public keys, both addresses and the shared secret:
    /// flipping any single bit of any of them changes the key and both tags.
    #[test]
    fn keys_and_tags_bind_every_value() {
        let (shared, e_node, e_gw) = (h32(SHARED), h32(ALICE_PK), h32(BOB_PK));
        let base_t = golden_transcript(&e_node, &e_gw);
        let base = key_schedule(Purpose::Pairing, &shared, &base_t);
        let all_differ = |s: &Session| {
            s.link_key() != base.link_key()
                && s.tag(Role::Gateway) != base.tag(Role::Gateway)
                && s.tag(Role::Node) != base.tag(Role::Node)
        };
        for byte in 0..32 {
            for bit in 0..8 {
                let flip = |mut a: [u8; 32]| {
                    a[byte] ^= 1 << bit;
                    a
                };
                assert!(
                    all_differ(&key_schedule(Purpose::Pairing, &flip(shared), &base_t)),
                    "shared[{byte}] bit {bit}"
                );
                let (fe_node, fe_gw) = (flip(e_node), flip(e_gw));
                let t = Transcript {
                    e_node: &fe_node,
                    ..base_t
                };
                assert!(
                    all_differ(&key_schedule(Purpose::Pairing, &shared, &t)),
                    "E_node[{byte}] bit {bit}"
                );
                let t = Transcript {
                    e_gw: &fe_gw,
                    ..base_t
                };
                assert!(
                    all_differ(&key_schedule(Purpose::Pairing, &shared, &t)),
                    "E_gw[{byte}] bit {bit}"
                );
            }
        }
        for bit in 0..32 {
            let t = Transcript {
                node_addr: NODE ^ (1 << bit),
                ..base_t
            };
            assert!(
                all_differ(&key_schedule(Purpose::Pairing, &shared, &t)),
                "node {bit}"
            );
            let t = Transcript {
                gw_addr: GW ^ (1 << bit),
                ..base_t
            };
            assert!(
                all_differ(&key_schedule(Purpose::Pairing, &shared, &t)),
                "gw {bit}"
            );
        }
        // The roles are not interchangeable: swapped public keys or swapped addresses give a
        // different session.
        let swapped_keys = Transcript {
            e_node: &e_gw,
            e_gw: &e_node,
            ..base_t
        };
        assert!(all_differ(&key_schedule(
            Purpose::Pairing,
            &shared,
            &swapped_keys
        )));
        let swapped_addrs = Transcript {
            node_addr: GW,
            gw_addr: NODE,
            ..base_t
        };
        assert!(all_differ(&key_schedule(
            Purpose::Pairing,
            &shared,
            &swapped_addrs
        )));
    }

    /// A transcript the two sides disagree on (a public key replaced in flight, an address one of
    /// them saw differently) gives them different keys and tags, so the confirmation fails on
    /// both and nothing is committed.
    #[test]
    fn transcript_tamper_fails_confirmation() {
        let (n, g) = (node(), gateway());
        let at_node = n
            .session(Purpose::Pairing, g.public(), Role::Node, NODE, GW)
            .unwrap();
        // The gateway saw another key than the node sent: X25519 masks the top bit, so the shared
        // secret is the same and the transcript alone has to tell the two apart.
        let mut seen_by_gw = *n.public();
        seen_by_gw[31] ^= 0x80;
        let tampered_key = g
            .session(Purpose::Pairing, &seen_by_gw, Role::Gateway, NODE, GW)
            .unwrap();
        let other_addr = g
            .session(Purpose::Pairing, n.public(), Role::Gateway, NODE + 1, GW)
            .unwrap();
        for at_gw in [tampered_key, other_addr] {
            assert_ne!(at_node.link_key(), at_gw.link_key());
            assert!(!at_node.verify(Role::Gateway, at_gw.tag(Role::Gateway)));
            assert!(!at_gw.verify(Role::Node, at_node.tag(Role::Node)));
        }
    }

    /// Low-order peer points give an all-zero shared secret: refused, never used as a key.
    #[test]
    fn low_order_points_refused() {
        let me = node();
        let mut one = [0u8; 32];
        one[0] = 1;
        // 0, 1 and the order-8 point from the curve25519 small-subgroup list.
        let order8 = h32("e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800");
        for p in [[0u8; 32], one, order8] {
            assert!(shared_secret(&h32(ALICE_SK), &p).is_none());
            assert!(me.session(Purpose::Pairing, &p, Role::Node, NODE, GW).is_none());
        }
    }

    /// The refusal is of the all-zero secret only (every byte OR-ed together), not of a secret
    /// whose bytes merely cancel: one valid secret in 256 XORs to zero, and refusing those would
    /// fail one honest pairing in 256. The vector is RFC 7748's Alice with bytes 1..5 of her
    /// secret set to 58 (little-endian), found by counting up from 0, against Bob's public key.
    #[test]
    fn a_secret_whose_bytes_cancel_is_not_low_order() {
        let mut sk = h32(ALICE_SK);
        sk[1..5].copy_from_slice(&58u32.to_le_bytes());
        let k = shared_secret(&sk, &h32(BOB_PK)).expect("a valid shared secret");
        assert_eq!(
            k,
            h32("0c048752ffa1c26af357669fcd9f704f50621b04bcc8fef198ba317661a7fb15")
        );
        assert_eq!(k.iter().fold(0u8, |acc, &b| acc ^ b), 0, "the vector's point");
        let e = Ephemeral::from_secret(&sk);
        assert!(
            e.session(Purpose::Pairing, &h32(BOB_PK), Role::Node, NODE, GW)
                .is_some()
        );
    }

    /// `zeroize` wipes the secret (what `Option<Ephemeral>::zeroize` runs on the bytes a `take`
    /// leaves behind); the public key is public and stays.
    #[test]
    fn ephemeral_zeroize_wipes_the_secret() {
        let mut e = node();
        assert_ne!(e.secret, [0; 32]);
        e.zeroize();
        assert_eq!(e.secret, [0; 32]);
        assert_eq!(e.public, h32(ALICE_PK));
    }

    /// Dropping an ephemeral or a session wipes its key material: the secret, the link key and both
    /// tags do not stay behind in freed memory (a stack frame or a static slot the next handshake
    /// has not overwritten yet).
    #[test]
    #[expect(unsafe_code, reason = "it looks at a value after its destructor ran")]
    fn secrets_are_wiped_on_drop() {
        use core::mem::ManuallyDrop;

        let mut e = ManuallyDrop::new(node());
        assert_ne!(e.secret, [0; 32]);
        // SAFETY: dropped once and never used as an `Ephemeral` again. The type holds byte
        // arrays only, so its storage stays valid, initialized memory after the destructor ran
        // and reading it back is sound.
        unsafe { ManuallyDrop::drop(&mut e) };
        assert_eq!(e.secret, [0; 32]);

        let (e_node, e_gw) = (h32(ALICE_PK), h32(BOB_PK));
        let mut s = ManuallyDrop::new(key_schedule(
            Purpose::Pairing,
            &h32(SHARED),
            &golden_transcript(&e_node, &e_gw),
        ));
        assert_ne!(s.link_key, [0; LINK_KEY_LEN]);
        assert_ne!(s.tag_gw, [0; TAG_LEN]);
        assert_ne!(s.tag_node, [0; TAG_LEN]);
        // SAFETY: as above; a `Session` is byte arrays.
        unsafe { ManuallyDrop::drop(&mut s) };
        assert_eq!(s.link_key, [0; LINK_KEY_LEN]);
        assert_eq!(s.tag_gw, [0; TAG_LEN]);
        assert_eq!(s.tag_node, [0; TAG_LEN]);
    }

    /// The ephemeral derivation (pinned against the Python reference): the secret is the hash of
    /// its label and all 64 entropy bytes.
    #[test]
    fn ephemeral_from_entropy() {
        let entropy: [u8; ENTROPY_LEN] = core::array::from_fn(|i| i as u8);
        let e = Ephemeral::from_entropy(&entropy);
        assert_eq!(
            e.public(),
            &h32("52d042af78848d571e6e0e23999dfb0b7165bfa6ae1a3815df1ab9e57d2d8d6b")
        );
        for i in [0, ENTROPY_LEN / 2, ENTROPY_LEN - 1] {
            let mut other = entropy;
            other[i] ^= 1;
            assert_ne!(
                Ephemeral::from_entropy(&other).public(),
                e.public(),
                "entropy[{i}]"
            );
        }
    }

    /// `verify` needs the exact tag: wrong length, or a flipped bit in one byte or in two, fail.
    #[test]
    fn verify_is_exact() {
        let (e_node, e_gw) = (h32(ALICE_PK), h32(BOB_PK));
        let s = key_schedule(Purpose::Pairing, &h32(SHARED), &golden_transcript(&e_node, &e_gw));
        let good = *s.tag(Role::Node);
        assert!(s.verify(Role::Node, &good));
        assert!(!s.verify(Role::Node, &good[..TAG_LEN - 1]));
        let mut long = [0u8; TAG_LEN + 1];
        long[..TAG_LEN].copy_from_slice(&good);
        assert!(!s.verify(Role::Node, &long));
        for i in 0..TAG_LEN {
            let mut bad = good;
            bad[i] ^= 0x01;
            assert!(!s.verify(Role::Node, &bad), "byte {i}");
            // The same bit wrong in two bytes: the differences must add up, not cancel out.
            bad[(i + 1) % TAG_LEN] ^= 0x01;
            assert!(!s.verify(Role::Node, &bad), "bytes {i} and the next");
        }
    }

    /// The payload sizes of the three frames (the docs' table), all within the 74-byte radio MTU.
    #[test]
    fn payload_sizes() {
        assert_eq!([REQ_LEN, RESP_LEN, CONFIRM_LEN], [33, 41, 9]);
    }
}
