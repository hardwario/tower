//! The key renewal against power cuts, lost and late frames, and failed writes, in **every** order: a
//! model of a node and its gateway, walked exhaustively.
//!
//! The gateway of the model runs the real decisions (`tower_net::renewal::NodeKeys`) on the real
//! registry (`tower_gateway::registry`) over a store whose power goes after any of its writes. Keys
//! are numbers here and the key agreement a table (its cryptography is tested where it lives,
//! `tower_net::renewal`), so a state is small and all of them can be visited.
//!
//! What must hold in every one of them: the key in the node's EEPROM is one the gateway holds, in
//! its EEPROM and in its RAM, whatever ordinary frames a thief with the node's old keys sends; and from
//! every one of them, once the faults end, the two talk to each other at once and can finish a renewal
//! that leaves one key on each side.
//!
//! Two things it takes for granted. The node goes by what its EEPROM reads back, so the key in its RAM is
//! the one in its EEPROM (`firmware/src/taf/node.rs`, `run_renewal`). And the thief does not answer a
//! REQUEST: one who does, between DONE and the node's proof, takes the node's place
//! (docs/security-model.md, residual risk 2).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};

use tower_gateway::registry::{self, ALL_BUCKETS, BucketIo, IoError, NodeRecord, RegistryError};
use tower_net::renewal::NodeKeys;
use tower_protocol::props::Class;

const NODE: u32 = 7;
/// Renewals the gateway may start in one walk: a second can meet the leftovers of the first, a third
/// those of both.
const ROUNDS: u8 = 3;
/// Frames on their way in one direction. A frame can come late, after frames sent after it were
/// lost; never after one of them was received (the replay window).
const IN_FLIGHT: usize = 3;

type Key = u8;
/// The key of the pairing.
const PAIRED: Key = 0;

fn bytes(k: Key) -> [u8; 16] {
    [k; 16]
}

/// The gateway's EEPROM: the buckets' values (empty: never written).
#[derive(Clone, PartialEq, Eq, Hash)]
struct Store {
    buckets: [Vec<u8>; ALL_BUCKETS],
}

/// How the writes of one step go.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Writes {
    Work,
    /// The power goes when so many have been made.
    CutAfter(usize),
    /// Each fails, and the gateway goes on.
    Fail,
}

struct Io<'a> {
    store: &'a mut Store,
    writes: Writes,
    made: usize,
    cut: bool,
}

impl BucketIo for Io<'_> {
    fn load(&self, index: usize, out: &mut [u8]) -> Result<Option<usize>, IoError> {
        let b = &self.store.buckets[index];
        out[..b.len()].copy_from_slice(b);
        Ok((!b.is_empty()).then_some(b.len()))
    }

    fn store(&mut self, index: usize, value: &[u8]) -> Result<(), IoError> {
        match self.writes {
            Writes::CutAfter(n) if n == self.made => {
                self.cut = true;
                return Err(IoError);
            }
            Writes::Fail => return Err(IoError),
            _ => {}
        }
        self.store.buckets[index] = value.to_vec();
        self.made += 1;
        Ok(())
    }
}

/// What a frame says. The ephemeral keys are numbers, too; a tag is right or wrong by the key it was
/// made with.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum Says {
    /// Anything else, an acknowledgement too: it tells which key its sender has.
    Data,
    Request {
        e_gw: u8,
    },
    Answer {
        e_node: u8,
        new: Key,
    },
    Done {
        new: Key,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Frame {
    sealed: Key,
    says: Says,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct State {
    // The node: its EEPROM, then the renewal in its RAM.
    node: Key,
    node_new: Option<Key>,
    /// The keys it had before: each may have been stolen.
    old: Vec<Key>,
    // The gateway: its EEPROM, then its RAM (`NodeKeys` as current, next, sealing).
    store: Store,
    keys: (Key, Option<Key>, Key),
    e_gw: Option<u8>,
    // The air.
    down: VecDeque<Frame>,
    up: VecDeque<Frame>,
    // What was drawn so far.
    rounds: u8,
    e_nodes: u8,
    /// The gateway writes the proof down after what else the frame says, as its firmware does, not
    /// before. The same in every state of a walk.
    proof_last: bool,
}

/// The key that two ephemeral keys agree on under an old key: another number for each combination.
fn agreed(old: Key, e_gw: u8, e_node: u8) -> Key {
    thread_local!(static AGREED: RefCell<HashMap<(Key, u8, u8), Key>> = RefCell::default());
    AGREED.with_borrow_mut(|agreed| {
        let new = PAIRED + 1 + Key::try_from(agreed.len()).expect("few enough keys");
        *agreed.entry((old, e_gw, e_node)).or_insert(new)
    })
}

fn node_keys(k: &(Key, Option<Key>, Key)) -> NodeKeys {
    let mut keys = NodeKeys::restored(bytes(k.0), k.1.map(bytes));
    if k.2 != k.0 {
        keys.unanswered();
    }
    keys
}

impl State {
    fn new(proof_last: bool) -> Self {
        let mut store = Store {
            buckets: Default::default(),
        };
        let rec = NodeRecord {
            addr: NODE,
            key: bytes(PAIRED),
            key_day: 0,
            class: Class::Sleeping,
            table: 0,
            name: Default::default(),
        };
        let mut io = Io {
            store: &mut store,
            writes: Writes::Work,
            made: 0,
            cut: false,
        };
        registry::add(&mut io, &rec).unwrap();
        State {
            node: PAIRED,
            node_new: None,
            old: Vec::new(),
            store,
            keys: (PAIRED, None, PAIRED),
            e_gw: None,
            down: VecDeque::new(),
            up: VecDeque::new(),
            rounds: 0,
            e_nodes: 0,
            proof_last,
        }
    }

    fn send(queue: &mut VecDeque<Frame>, frame: Frame) {
        if queue.len() == IN_FLIGHT {
            queue.pop_front(); // lost: that it can be is the walk's choice everywhere else, too
        }
        queue.push_back(frame);
    }

    fn set_keys(&mut self, k: &NodeKeys) {
        self.keys = (k.current()[0], k.next().map(|n| n[0]), k.sealing()[0]);
    }

    /// The registry's two keys, as a boot reads them.
    fn stored(&self) -> (Key, Option<Key>) {
        let mut store = self.store.clone();
        let io = Io {
            store: &mut store,
            writes: Writes::Work,
            made: 0,
            cut: false,
        };
        let rec = registry::find(&io, NODE).expect("the node stays registered");
        (rec.key[0], registry::next_key(&io, NODE).unwrap().map(|k| k[0]))
    }

    fn gateway_boots(&mut self) {
        let (key, next) = self.stored();
        self.set_keys(&NodeKeys::restored(bytes(key), next.map(bytes)));
        self.e_gw = None;
    }

    fn gateway_starts(&mut self) {
        self.e_gw = Some(self.rounds);
        let says = Says::Request { e_gw: self.rounds };
        self.rounds += 1;
        self.gateway_sends(says);
    }

    fn gateway_sends(&mut self, says: Says) {
        let sealed = self.keys.2;
        Self::send(&mut self.down, Frame { sealed, says });
    }

    /// The gateway receives `f`; returns how many writes it made.
    fn gateway_receives(&mut self, f: Frame, writes: Writes) -> usize {
        let mut keys = node_keys(&self.keys);
        let Some(((), by)) = keys.open(|k| (*k == bytes(f.sealed)).then_some(())) else {
            return 0;
        };
        let promoted = keys.accepted(by);
        self.set_keys(&keys);
        let mut io = Io {
            store: &mut self.store,
            writes,
            made: 0,
            cut: false,
        };
        let mut done = None;
        let proved = bytes(keys.current()[0]);
        // A failed write is made up for by the next `set_next`, or by the next boot.
        let promote = |io: &mut Io| {
            let _: Result<(), RegistryError> = registry::promote(io, NODE, &proved, 0);
        };
        if promoted && !self.proof_last {
            promote(&mut io);
        }
        if let (Says::Answer { e_node, new }, Some(e_gw), false) = (f.says, self.e_gw, io.cut)
            && agreed(f.sealed, e_gw, e_node) == new
            && registry::set_next(&mut io, NODE, keys.current(), &bytes(new), 0).is_ok()
        {
            keys.saved(bytes(new));
            done = Some(Frame {
                sealed: f.sealed,
                says: Says::Done { new },
            });
        }
        if promoted && self.proof_last && !io.cut {
            promote(&mut io);
        }
        let (made, cut) = (io.made, io.cut);
        self.set_keys(&keys);
        if cut {
            self.gateway_boots();
        } else if let Some(done) = done {
            self.e_gw = None;
            Self::send(&mut self.down, done);
        }
        made
    }

    /// The node receives `f`. It writes once at most, so a power cut is one before or one after,
    /// which the walk has as a reboot and as a lost frame.
    fn node_receives(&mut self, f: Frame) {
        if f.sealed != self.node {
            return;
        }
        let mut says = Says::Data;
        match f.says {
            Says::Request { e_gw } => {
                let (e_node, new) = (self.e_nodes, agreed(self.node, e_gw, self.e_nodes));
                self.e_nodes += 1;
                self.node_new = Some(new);
                says = Says::Answer { e_node, new };
            }
            Says::Done { new } if self.node_new == Some(new) => {
                self.old.push(std::mem::replace(&mut self.node, new));
                self.node_new = None;
            }
            _ => {}
        }
        let sealed = self.node;
        Self::send(&mut self.up, Frame { sealed, says });
    }

    /// Every state one step away.
    fn next(&self) -> Vec<(String, State)> {
        let mut out = Vec::new();
        let mut step = |what: String, f: &dyn Fn(&mut State)| {
            let mut s = self.clone();
            f(&mut s);
            out.push((what, s));
        };
        // A frame arrives; the ones before it are lost.
        for (i, frame) in self.down.iter().enumerate() {
            step(format!("the node receives {frame:?}"), &|s| {
                let f = s.down.drain(..=i).next_back().unwrap();
                s.node_receives(f);
            });
        }
        for (i, frame) in self.up.iter().enumerate() {
            let arrives = |s: &mut State, writes| {
                let f = s.up.drain(..=i).next_back().unwrap();
                s.gateway_receives(f, writes)
            };
            let made = arrives(&mut self.clone(), Writes::Work);
            let cuts = (0..made).map(Writes::CutAfter);
            let fails = (made > 0).then_some(Writes::Fail);
            for w in [Writes::Work].into_iter().chain(cuts).chain(fails) {
                step(
                    format!("the gateway receives {frame:?}, its writes {w:?}"),
                    &|s| {
                        arrives(s, w);
                    },
                );
            }
        }
        step("the gateway reboots".into(), &State::gateway_boots);
        step("the node reboots, or gives the renewal up".into(), &|s| {
            s.node_new = None
        });
        step("the node reports".into(), &|s| {
            let f = Frame {
                sealed: s.node,
                says: Says::Data,
            };
            State::send(&mut s.up, f);
        });
        step("the gateway sends".into(), &|s| s.gateway_sends(Says::Data));
        step("the gateway hears no acknowledgement".into(), &|s| {
            let mut keys = node_keys(&s.keys);
            keys.unanswered();
            s.set_keys(&keys);
        });
        for &sealed in &self.old {
            step(format!("a thief sends under key {sealed}"), &|s| {
                let f = Frame {
                    sealed,
                    says: Says::Data,
                };
                s.gateway_receives(f, Writes::Work);
            });
        }
        if self.rounds < ROUNDS {
            step("the gateway starts a renewal".into(), &State::gateway_starts);
        }
        out
    }

    /// The node's key is one the gateway holds.
    fn check(&self) -> Result<(), String> {
        let (key, next) = self.stored();
        let (current, new, _) = self.keys;
        if self.node != key && Some(self.node) != next {
            return Err(format!(
                "the node has key {}, the gateway's EEPROM {key} and {next:?}",
                self.node
            ));
        }
        if self.node != current && Some(self.node) != new {
            return Err(format!(
                "the node has key {}, the gateway's RAM {current} and {new:?}",
                self.node
            ));
        }
        Ok(())
    }

    /// No more faults: the gateway reaches the node with its second frame at the latest, and a
    /// renewal ends with one new key on both sides.
    fn check_recovers(&self) -> Result<(), String> {
        let mut s = self.clone();
        (s.down, s.up) = Default::default();
        for attempt in 0.. {
            s.gateway_sends(Says::Data);
            let f = s.down.pop_back().unwrap();
            s.node_receives(f);
            if let Some(ack) = s.up.pop_back() {
                s.gateway_receives(ack, Writes::Work);
                break;
            }
            if attempt == 1 {
                return Err("the gateway does not reach the node".into());
            }
            let mut keys = node_keys(&s.keys);
            keys.unanswered();
            s.set_keys(&keys);
        }
        let before = s.node;
        s.gateway_starts();
        let request = s.down.pop_back().unwrap();
        s.node_receives(request);
        let answer = s.up.pop_back().ok_or("no answer")?;
        s.gateway_receives(answer, Writes::Work);
        let done = s.down.pop_back().ok_or("no done")?;
        s.node_receives(done);
        let proof = s.up.pop_back().ok_or("no proof")?;
        s.gateway_receives(proof, Writes::Work);
        if s.node == before {
            return Err("the key is the old one".into());
        }
        if s.stored() != (s.node, None) || s.keys != (s.node, None, s.node) {
            return Err(format!(
                "the node has key {}, the gateway {:?} and {:?}",
                s.node,
                s.stored(),
                s.keys
            ));
        }
        Ok(())
    }
}

#[test]
fn every_order_of_faults() {
    walk(State::new(false));
}

#[test]
fn every_order_of_faults_with_the_proof_last() {
    walk(State::new(true));
}

fn walk(start: State) {
    let mut seen: HashSet<State> = HashSet::new();
    let mut parents: Vec<(usize, String)> = vec![(0, "start".into())];
    let mut todo = VecDeque::from([(start.clone(), 0usize)]);
    seen.insert(start);
    let (mut renewed, mut both) = (0usize, 0usize);
    while let Some((state, id)) = todo.pop_front() {
        if let Err(what) = state.check().and_then(|()| state.check_recovers()) {
            let mut path = vec![what];
            let mut at = id;
            while at != 0 {
                path.push(parents[at].1.clone());
                at = parents[at].0;
            }
            path.reverse();
            panic!("{}", path.join("\n"));
        }
        renewed += usize::from(state.node != PAIRED);
        both += usize::from(state.stored().1.is_some());
        for (what, next) in state.next() {
            if seen.insert(next.clone()) {
                parents.push((id, what));
                todo.push_back((next, parents.len() - 1));
            }
        }
    }
    println!(
        "{} states, {renewed} with a renewed key, {both} with two on the gateway",
        seen.len()
    );
    // The walk went where it matters.
    assert!(renewed > 1000 && both > 1000);
}
