//! `net_kernels`: the security decisions of the radio network layer (`crates/net`), under any
//! order of traffic, reboots, power cuts and failed writes.
//!
//! * **The TX counter never repeats** ([`TxCounter`]): it is the CCM nonce, so a counter handed out
//!   twice under one key breaks the encryption. A device sends, reboots, loses power before or after
//!   a watermark write, has a write fail, loses the record, and takes over a key with a counter floor;
//!   every counter it hands out is above all the ones before, below `floor()`, and never 0 or the
//!   ceiling; a floor it accepted holds across every reboot.
//! * **A recorded frame is accepted once** ([`ReplayLane`]): an attacker replays any counter that was
//!   ever on air. Within one boot nothing is accepted twice, and what a reboot reopens is less than one
//!   persist period of the newest accepts, however many reboots came before (and one more accept
//!   for every record a power cut kept out).
//! * **A replay lane goes to its owner** ([`assign_lane`]), against a reference written from its
//!   documentation.
//! * **The pairing handshake** ([`handshake`]): both ends that saw the same values share a key and
//!   accept each other's tag; an end that saw any other address or public key (whatever an attacker
//!   puts on the air) derives another key, and its tag is refused; no input panics.
#![no_main]

use std::collections::BTreeSet;

use arbitrary::Arbitrary;
use libfuzzer_sys::fuzz_target;
use tower_net::handshake::{ENTROPY_LEN, Ephemeral, PUBLIC_LEN, Role, TAG_LEN};
use tower_net::replay::{LaneRecord, ReplayLane, ReplayVerdict, assign_lane, persist_period};
use tower_net::txctr::TxCounter;

#[derive(Arbitrary, Debug)]
enum Input<'a> {
    Tx {
        watermark: Option<u32>,
        ops: Vec<TxOp>,
    },
    Replay {
        period: u8,
        ops: Vec<LaneOp>,
    },
    Assign {
        addr: u32,
        kcv: u32,
        records: Vec<Option<(u32, u32, u32)>>,
        used: u32,
    },
    Pair(Box<Pairing<'a>>),
}

/// What happens to an EEPROM write.
#[derive(Arbitrary, Debug, Clone, Copy, PartialEq)]
enum Write {
    Lands,
    /// Reported as failed; the old record stays.
    Fails,
    /// The power goes before it.
    CutBefore,
    /// It is in the EEPROM, but the power goes before the caller learns of it.
    CutAfter,
}

#[derive(Arbitrary, Debug)]
enum TxOp {
    /// So many transfers, the watermark write among them (if there is one) ending as given.
    Send(u16, Write),
    Reboot(Write),
    /// The watermark's record is lost to corruption, then a reboot.
    LoseRecord,
    /// A key with this counter floor is taken over; `true`: so much above the next counter instead.
    RaiseTo(u32, bool, Write),
}

/// A device's TX side: the kernel in RAM and its record in the EEPROM.
struct Tx {
    txc: TxCounter,
    stored: Option<u32>,
    /// Every counter handed out so far is below this, and every later one at or above it.
    next_min: u32,
    lost: bool,
}

impl Tx {
    fn boot(stored: Option<u32>, prior_use: bool, write: Write, next_min: u32) -> Self {
        let (mut stored, mut write) = (stored, write);
        loop {
            let (mut txc, persist) = TxCounter::resume(stored, prior_use);
            let Some(w) = persist else {
                assert!(txc.locked(), "a boot that may not write its watermark is locked");
                return Self {
                    txc,
                    stored,
                    next_min,
                    lost: stored.is_none(),
                };
            };
            match write {
                Write::Lands => stored = Some(w),
                Write::Fails => txc.lock(),
                Write::CutBefore | Write::CutAfter => {
                    if write == Write::CutAfter {
                        stored = Some(w);
                    }
                    write = Write::Lands; // the boot after the cut
                    continue;
                }
            }
            return Self {
                txc,
                stored,
                next_min,
                lost: false,
            };
        }
    }

    fn reboot(&mut self, write: Write) {
        // The keys are stored, so a missing watermark is a lost one.
        *self = Self::boot(self.stored, true, write, self.next_min);
    }

    fn send(&mut self, write: Write) -> bool {
        let Some((counter, persist)) = self.txc.alloc() else {
            assert!(self.txc.locked());
            return false;
        };
        assert!(!self.lost, "sent after the watermark was lost");
        assert!(
            counter >= self.next_min,
            "counter {counter} is below {}",
            self.next_min
        );
        assert!(counter != 0 && counter != u32::MAX);
        assert!(
            self.stored.is_some_and(|w| counter < w),
            "counter {counter} is not covered by {:?}",
            self.stored
        );
        assert!(counter < self.txc.floor());
        self.next_min = counter + 1;
        if let Some(w) = persist {
            match write {
                Write::Lands => {
                    self.stored = Some(w);
                    self.txc.reserve_persisted(w);
                }
                Write::Fails => self.txc.lock(),
                Write::CutBefore => self.reboot(Write::Lands),
                Write::CutAfter => {
                    self.stored = Some(w);
                    self.reboot(Write::Lands);
                }
            }
        }
        true
    }

    fn raise(&mut self, floor: u32, write: Write) {
        let mut stored = self.stored;
        let covered = self.txc.raise_to(floor, |w| {
            if matches!(write, Write::Lands | Write::CutAfter) {
                stored = Some(w);
            }
            write == Write::Lands
        });
        self.stored = stored;
        if covered && !self.lost {
            self.next_min = self.next_min.max(floor);
        }
        if matches!(write, Write::CutBefore | Write::CutAfter) {
            self.reboot(Write::Lands);
        }
    }
}

fn check_tx(watermark: Option<u32>, ops: &[TxOp]) {
    // A store with a watermark and one without any record: both may send.
    let mut tx = Tx::boot(watermark, false, Write::Lands, watermark.unwrap_or(1).max(1));
    for op in ops {
        match *op {
            // The reserve is 1024: a burst crosses it, and the write falls on the crossing.
            TxOp::Send(n, write) => {
                for _ in 0..n % 2100 {
                    if !tx.send(write) {
                        break;
                    }
                }
            }
            TxOp::Reboot(write) => tx.reboot(write),
            TxOp::LoseRecord => {
                tx.stored = None;
                tx.reboot(Write::Lands);
                assert!(tx.txc.locked() && tx.txc.floor() == u32::MAX);
            }
            TxOp::RaiseTo(floor, false, write) => tx.raise(floor, write),
            TxOp::RaiseTo(above, true, write) => tx.raise(tx.next_min.saturating_add(above % 2100), write),
        }
    }
}

#[derive(Arbitrary, Debug)]
enum LaneOp {
    /// The sender skips so many counters, then sends one that arrives.
    Fresh(u8),
    /// An attacker sends one of the recorded frames again.
    Replay(u16),
    Reboot,
    /// The power goes as the lane is written: `true` = the record made it.
    Cut(bool),
}

fn check_replay(period: u8, ops: &[LaneOp]) {
    let (mut lane, mut stored) = (ReplayLane::new(0), 0u32);
    let (mut last, mut sent) = (0u32, Vec::new());
    let mut accepted = BTreeSet::new(); // ever
    let mut this_boot = BTreeSet::new();
    let window = usize::from(persist_period(period));
    let mut cut = None;
    // Accepts a power cut kept out of the EEPROM, still above the stored counter: a reboot forgets
    // them as well.
    let mut torn = 0;
    let reopened = |accepted: &BTreeSet<u32>, stored: u32, torn: usize| {
        let open = accepted.range(stored + 1..).count();
        let bound = window - 1 + torn;
        assert!(
            open <= bound,
            "a reboot reopened {open} accepted counters, over {bound}"
        );
    };
    for op in ops {
        let counter = match *op {
            LaneOp::Fresh(skip) => {
                last += 1 + u32::from(skip);
                sent.push(last);
                last
            }
            LaneOp::Replay(i) if !sent.is_empty() => sent[usize::from(i) % sent.len()],
            LaneOp::Replay(_) => 0,
            LaneOp::Cut(landed) => {
                cut = Some(landed);
                continue;
            }
            LaneOp::Reboot => {
                lane = ReplayLane::new(stored);
                this_boot.clear();
                reopened(&accepted, stored, torn);
                continue;
            }
        };
        match lane.classify(counter) {
            ReplayVerdict::Fresh => {
                assert!(
                    this_boot.insert(counter),
                    "counter {counter} accepted twice in one boot"
                );
                accepted.insert(counter);
                if lane.accept_every(counter, period) {
                    let cut = cut.take();
                    if cut == Some(false) {
                        torn += 1;
                    } else {
                        (stored, torn) = (counter, accepted.range(counter + 1..).count());
                    }
                    if cut.is_some() {
                        lane = ReplayLane::new(stored);
                        this_boot.clear();
                        reopened(&accepted, stored, torn);
                    }
                }
            }
            ReplayVerdict::Retransmit => assert_eq!(counter, lane.last_seen()),
            ReplayVerdict::Replay => assert!(counter == 0 || counter < lane.last_seen()),
        }
    }
}

/// `assign_lane` as its documentation says it, step by step.
fn check_assign(addr: u32, kcv: u32, records: &[Option<(u32, u32, u32)>], used: u32) {
    // Few distinct addresses and keys, so that records of one peer meet.
    let (addr, kcv) = (addr % 4, kcv % 3);
    let records: Vec<_> = records
        .iter()
        .take(32)
        .map(|r| {
            r.map(|(a, seen, k)| LaneRecord {
                addr: a % 4,
                seen,
                kcv: k % 3,
            })
        })
        .collect();
    let free: Vec<usize> = (0..records.len()).filter(|l| used & (1 << l) == 0).collect();
    let got = assign_lane(addr, kcv, &records, used);
    let own = |l: &&usize| records[**l].is_some_and(|r| r.addr == addr);
    let same_key = |l: &&usize| records[**l].is_some_and(|r| r.kcv == kcv);
    let Some(got) = got else {
        assert!(free.is_empty(), "refused with a free local");
        return;
    };
    assert!(free.contains(&got.index), "bound to a live peer's local");
    if let Some(seen) = free
        .iter()
        .filter(own)
        .filter(same_key)
        .map(|l| records[*l].unwrap().seen)
        .max()
    {
        assert!(
            !got.fresh && got.seen == seen,
            "the peer's own lane was not restored"
        );
        assert_eq!(records[got.index], Some(LaneRecord { addr, seen, kcv }));
        return;
    }
    assert!(got.fresh && got.seen == 0);
    if let Some(l) = free.iter().find(own) {
        assert_eq!(got.index, *l, "one record per address");
    } else if let Some(l) = free.iter().find(|l| records[**l].is_none()) {
        assert_eq!(
            got.index, *l,
            "a removed peer's lane evicted with a local never written"
        );
    } else {
        assert_eq!(got.index, free[0]);
    }
}

#[derive(Arbitrary, Debug)]
struct Pairing<'a> {
    node: [u8; ENTROPY_LEN],
    gw: [u8; ENTROPY_LEN],
    addrs: (u32, u32),
    /// What the attacker changes of what the gateway hears.
    heard_addr: u32,
    heard_key: [u8; PUBLIC_LEN],
    flip: Option<u8>,
    tag: &'a [u8],
}

fn check_pairing(p: &Pairing<'_>) {
    let (node, gw) = (Ephemeral::from_entropy(&p.node), Ephemeral::from_entropy(&p.gw));
    let (node_addr, gw_addr) = p.addrs;
    let at_node = node
        .session(gw.public(), Role::Node, node_addr, gw_addr)
        .expect("a real key");
    let at_gw = gw
        .session(node.public(), Role::Gateway, node_addr, gw_addr)
        .expect("a real key");
    assert_eq!(at_node.link_key(), at_gw.link_key());
    assert!(at_node.verify(Role::Gateway, at_gw.tag(Role::Gateway)));
    assert!(at_gw.verify(Role::Node, at_node.tag(Role::Node)));
    // A side's own tag sent back to it is not the other's.
    assert!(!at_node.verify(Role::Gateway, at_node.tag(Role::Node)));

    // Any other public key (one bit of the node's, or the attacker's own), or another address.
    let heard_key = match p.flip {
        Some(bit) => {
            let mut k = *node.public();
            k[usize::from(bit / 8)] ^= 1 << (bit % 8);
            k
        }
        None => p.heard_key,
    };
    for (key, addr) in [(&heard_key, node_addr), (node.public(), p.heard_addr)] {
        if (key, addr) == (node.public(), node_addr) {
            continue;
        }
        // `None`: a low-order point, refused.
        if let Some(s) = gw.session(key, Role::Gateway, addr, gw_addr) {
            assert_ne!(s.link_key(), at_node.link_key());
            assert!(!s.verify(Role::Node, at_node.tag(Role::Node)));
            assert!(!at_node.verify(Role::Gateway, s.tag(Role::Gateway)));
        }
    }
    // Whatever bytes arrive as a tag: only the tag is one.
    let is_tag = p.tag.len() == TAG_LEN && p.tag == at_gw.tag(Role::Node);
    assert_eq!(at_gw.verify(Role::Node, p.tag), is_tag);
}

fuzz_target!(|input: Input<'_>| {
    match input {
        Input::Tx { watermark, ops } => check_tx(watermark, &ops),
        Input::Replay { period, ops } => check_replay(period, &ops),
        Input::Assign {
            addr,
            kcv,
            records,
            used,
        } => check_assign(addr, kcv, &records, used),
        Input::Pair(p) => check_pairing(&p),
    }
});
