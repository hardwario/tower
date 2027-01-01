//! A gateway and its nodes, paired over the air, and what a host and a user do with them.
#![allow(dead_code)]

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tower_protocol::mgmt::{MgmtOp, MgmtResult, TxOutcome};
use tower_protocol::msg::{GatewayEvent, ShellResult};
use tower_protocol::props::{Class, actuator, common};
use tower_protocol::radio::{MAX_RADIO_PAYLOAD, NodeCmd, NodeMsg, decode_node_msg, encode_node_cmd};
use tower_protocol::table::Table;
use tower_sim::link::App;
use tower_sim::world::{Heard, Id, MS, SECOND, World};

fn number(name: &str, default: u64) -> u64 {
    std::env::var(name).map_or(default, |v| v.parse().expect("a number"))
}

/// Do many runs at once, `TOWER_SIM_RUNS` of them from `TOWER_SIM_FIRST` on, and name those that fail.
pub fn many(run: impl Fn(u64) -> Result<(), String> + Sync + std::panic::RefUnwindSafe) {
    let first = number("TOWER_SIM_FIRST", 1);
    let runs = number("TOWER_SIM_RUNS", 12);
    let next = AtomicU64::new(first);
    let failed = Mutex::new(Vec::new());
    let threads = std::thread::available_parallelism().map_or(2, |n| n.get());
    std::thread::scope(|scope| {
        for _ in 0..threads.min(runs as usize) {
            scope.spawn(|| {
                loop {
                    let number = next.fetch_add(1, Ordering::Relaxed);
                    if number >= first + runs {
                        break;
                    }
                    let result = std::panic::catch_unwind(|| run(number))
                        .unwrap_or_else(|_| Err(format!("run {number}: panicked")));
                    if let Err(e) = result {
                        eprintln!("{e}");
                        failed.lock().unwrap().push(number);
                    }
                }
            });
        }
    });
    let failed = failed.into_inner().unwrap();
    assert!(
        failed.is_empty(),
        "{} of {runs} runs failed: {failed:?}",
        failed.len()
    );
}

pub struct Node {
    pub id: Id,
    pub app: App,
    pub addr: u32,
}

impl Node {
    pub fn listens(&self) -> bool {
        self.app == App::Actuator
    }

    /// What a value for it carries of its table.
    pub fn mark(&self) -> u16 {
        let app = if self.listens() { "actuator" } else { "button" };
        Table::standard_named(app).unwrap().mark()
    }

    /// Something to set on it, and the range of its values.
    pub fn property(&self) -> (u8, i32, i32) {
        if self.listens() {
            (actuator::BRIGHTNESS, 0, 100)
        } else {
            (common::HOLD_TIME, 100, 4000)
        }
    }
}

pub struct Network {
    pub w: World,
    pub gateway: Id,
    pub nodes: Vec<Node>,
    pub us915: bool,
}

impl Network {
    /// Start the boards and pair the nodes, with nothing in the way.
    pub fn new(number: u64, us915: bool, apps: &[App]) -> Self {
        let mut w = World::new(env!("CARGO_BIN_EXE_sim-device"), number);
        let gateway = w.add(App::Gateway);
        let nodes: Vec<Node> = apps
            .iter()
            .map(|&app| {
                let id = w.add(app);
                Node {
                    id,
                    app,
                    addr: w.addr(id),
                }
            })
            .collect();
        w.run(4 * SECOND);
        let mut net = Self {
            w,
            gateway,
            nodes,
            us915,
        };
        if us915 {
            for id in 0..=net.nodes.len() {
                net.shell(id, "system settings set band=us915");
            }
            for id in 0..=net.nodes.len() {
                net.w.reset(id);
            }
            net.w.run(4 * SECOND);
        }
        for i in 0..net.nodes.len() {
            net.pair(i);
        }
        net
    }

    pub fn shell(&mut self, id: Id, line: &str) -> String {
        let n = self.w.shell(id, line);
        self.w
            .hear(id, 5 * SECOND, |h| match h {
                Heard::Shell {
                    command,
                    result,
                    text,
                } if *command == n => Some((*result, text.clone())),
                _ => None,
            })
            .filter(|(result, _)| *result == ShellResult::Ok)
            .unwrap_or_else(|| panic!("`{line}` on board {id}"))
            .1
    }

    pub fn pair(&mut self, i: usize) {
        let window = self.w.ask(self.gateway, MgmtOp::PairingOpen { window_s: 60 });
        self.w.run(200 * MS);
        self.w.press(self.nodes[i].id, 5_500 * MS);
        let answer = self.w.answer(self.gateway, 70 * SECOND, window);
        assert_eq!(
            answer.expect("no answer to the pairing").0,
            MgmtResult::Ok,
            "node {i} did not pair"
        );
        self.w.run(10 * SECOND);
        if self.nodes[i].listens() {
            assert!(self.tell_class(i), "the gateway does not have node {i}");
        }
    }

    /// Remove a node at the gateway and pair it with it again: whether that works at the first try.
    pub fn pair_again(&mut self, i: usize) -> bool {
        let addr = self.nodes[i].addr;
        let removal = self.w.ask(self.gateway, MgmtOp::NodeRemove { addr });
        // A host has one request at a board at a time.
        if self.w.answer(self.gateway, 20 * SECOND, removal).is_none() {
            return false;
        }
        let window = self.w.ask(self.gateway, MgmtOp::PairingOpen { window_s: 60 });
        self.w.run(200 * MS);
        self.w.shell(self.nodes[i].id, "node pair");
        let answer = self.w.answer(self.gateway, 70 * SECOND, window);
        self.w.run(10 * SECOND);
        answer.is_some_and(|(result, _)| result == MgmtResult::Ok)
    }

    /// The bridge tells the gateway of a node that listens, once it has read its `NodeInfo`: a node the
    /// gateway just paired is one that sleeps until then.
    /// Whether the gateway has the node.
    #[must_use]
    pub fn tell_class(&mut self, i: usize) -> bool {
        let op = MgmtOp::NodeUpdate {
            addr: self.nodes[i].addr,
            name: None,
            class: Some(Class::Listening),
            table: None,
        };
        let update = self.w.ask(self.gateway, op);
        let answer = self.w.answer(self.gateway, SECOND, update);
        answer.is_some_and(|(result, _)| result == MgmtResult::Ok)
    }

    /// What the gateway hears from a node, up to something `wanted`.
    pub fn hear_node<R>(
        &mut self,
        i: usize,
        limit: u64,
        mut wanted: impl FnMut(&NodeMsg<'_>) -> Option<R>,
    ) -> Option<R> {
        let addr = self.nodes[i].addr;
        self.w.hear(self.gateway, limit, |h| match h {
            Heard::Uplink { node_addr, data, .. } if *node_addr == addr => {
                decode_node_msg(data).ok().and_then(|m| wanted(&m))
            }
            _ => None,
        })
    }

    /// Click the button of a node: whether the host hears of it.
    pub fn click(&mut self, i: usize, limit: u64) -> bool {
        self.w.press(self.nodes[i].id, 100 * MS);
        self.hear_node(i, limit, |m| matches!(m, NodeMsg::Event { .. }).then_some(()))
            .is_some()
    }

    /// The first click after a time in which anything may have happened. On US 915 a node may have to
    /// look for the hop schedule, and about one search in fifty ends without it: the gateway's one
    /// beacon in its time began right between two receive windows. Then the second click finds it.
    pub fn click_again(&mut self, i: usize, limit: u64) -> bool {
        self.click(i, limit) || self.us915 && self.click(i, limit)
    }

    /// The same with a second gateway in range. On US 915 every gateway comes by the channel on which nodes
    /// look for it once in 24 s. Two that come at the same moment (18 ms of a beacon, about 1 pair in 700)
    /// cover each other in every pass, until their crystals have drifted apart or one of them restarts
    /// (docs/firmware/radio.md).
    pub fn click_beside(&mut self, other: Id, i: usize, limit: u64) -> bool {
        if self.click_again(i, limit) {
            return true;
        }
        if !self.us915 {
            return false;
        }
        self.w.reset(other);
        self.w.run(4 * SECOND);
        self.click_again(i, limit)
    }

    /// Put a value for a node into the gateway's queue, for `ttl_s` seconds.
    pub fn push(&mut self, i: usize, value: i32, ttl_s: u16) -> u16 {
        let (id, ..) = self.nodes[i].property();
        let table_mark = self.nodes[i].mark();
        self.command(
            i,
            &NodeCmd::Set {
                table_mark,
                id,
                value,
            },
            ttl_s,
        )
    }

    /// Put any command for a node there.
    pub fn command(&mut self, i: usize, command: &NodeCmd<'_>, ttl_s: u16) -> u16 {
        let mut data = [0; MAX_RADIO_PAYLOAD];
        let len = encode_node_cmd(command, &mut data).unwrap();
        let op = MgmtOp::QueuePush {
            node_addr: self.nodes[i].addr,
            ttl_s,
            data: &data[..len],
        };
        self.w.ask(self.gateway, op)
    }

    /// Set a value on a node, waking it if it sleeps: whether the host sees it reported.
    pub fn set(&mut self, i: usize, value: i32, limit: u64) -> bool {
        let push = self.push(i, value, 600);
        let queued = self.w.answer(self.gateway, SECOND, push);
        if queued.is_none_or(|(result, _)| result != MgmtResult::Ok) {
            return false;
        }
        let (id, ..) = self.nodes[i].property();
        if !self.nodes[i].listens() {
            self.w.press(self.nodes[i].id, 100 * MS);
        }
        self.hear_node(i, limit, |m| match m {
            NodeMsg::Report { values, .. } => values.contains(&(id, value)).then_some(()),
            _ => None,
        })
        .is_some()
    }

    /// Have a node describe itself, as the bridge does: its table, from the pieces that arrive, and how
    /// often it was asked.
    pub fn table(&mut self, i: usize, limit: u64) -> Option<(Vec<u8>, u32)> {
        let (end, mut have, mut asked) = (self.w.now + limit, Vec::new(), 0);
        while self.w.now < end {
            let from = have.len() as u16;
            let push = self.command(i, &NodeCmd::Table { from }, 600);
            asked += 1;
            if self.w.answer(self.gateway, SECOND, push)?.0 != MgmtResult::Ok {
                return None;
            }
            if !self.nodes[i].listens() {
                self.w.press(self.nodes[i].id, 100 * MS);
            }
            // The next piece, until none comes for a while.
            while let Some(last) = self.hear_node(i, 15 * SECOND, |m| match m {
                NodeMsg::Table { from, last, data } if usize::from(*from) == have.len() => {
                    have.extend_from_slice(data);
                    Some(*last)
                }
                _ => None,
            }) {
                if last {
                    return Some((have, asked));
                }
            }
        }
        None
    }

    pub fn renew(&mut self, i: usize) -> u16 {
        let addr = self.nodes[i].addr;
        self.w.ask(self.gateway, MgmtOp::NodeKeyRenew { addr })
    }

    /// Renew a node's key, waking it if it sleeps: whether the gateway says it is done.
    pub fn renewed(&mut self, i: usize, limit: u64) -> bool {
        let asked = self.renew(i);
        let answer = self.w.answer(self.gateway, SECOND, asked);
        if answer.is_none_or(|(result, _)| result != MgmtResult::Ok) {
            return false;
        }
        if !self.nodes[i].listens() {
            self.w.press(self.nodes[i].id, 100 * MS);
        }
        let addr = self.nodes[i].addr;
        self.w
            .hear(self.gateway, limit, |h| match h {
                Heard::Gateway(GatewayEvent::KeyRenewed { node_addr }) if *node_addr == addr => Some(()),
                _ => None,
            })
            .is_some()
    }

    pub fn delivered(heard: &Heard, to: u32) -> bool {
        matches!(heard, Heard::Gateway(GatewayEvent::Downlink { node_addr, outcome: TxOutcome::Delivered, .. }) if *node_addr == to)
    }
}
