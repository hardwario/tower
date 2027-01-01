//! The commands on their way to the nodes: in the gateway's queue, and the sets that wait here until it
//! has room.

use tower_protocol::mgmt::{MgmtOp, TxOutcome};
use tower_protocol::radio::{self, NodeCmd};

use super::mgmt::{OpKind, Push};
use super::nodes::NodeMirror;
use super::{Engine, Event, Output, SetFate, SetNews, json, log};
use crate::api::{Error, ErrorCode};
use crate::payload::{Command, QueueState, Queued};
use crate::topics;

/// The gateway firmware's queue TTL when a `ShellReq` leaves `ttl` at 0, in seconds.
pub(super) const DEFAULT_QUEUE_TTL: u64 = 3600;
/// The queue TTL of a `NodeCmd::Time`, in seconds (see [`Engine::push_cmd`]).
pub(super) const TIME_TTL_S: u16 = 30;
/// Sets one node may have waiting on this host for room in the gateway's queue (see
/// [`QueueMirror::waiting`]). One per property is kept, so only a kind with more settable
/// properties than this could fill it.
pub(super) const WAITING_SETS: usize = 24;
/// Ticks between two tries to push a node's waiting sets when no queue report came meanwhile:
/// the backstop for a report lost to a serial drop.
pub(super) const WAITING_RETRY_TICKS: u64 = 15;

/// The commands of a [`NodeMirror`] but its shell lines.
#[derive(Debug, Clone, Default)]
pub(super) struct QueueMirror {
    /// Those in the gateway's queue, not yet delivered: kept by a queue resync (only an item no one
    /// queued is stale), and the one `Time` among them replaced by a newer one.
    pub(super) queued: Vec<QueuedCmd>,
    /// Sets the gateway had no room for (it holds two commands per node, four in all), oldest
    /// first, one per property: pushed as the node takes what is queued. Lost with the bridge.
    pub(super) waiting: Vec<Cmd>,
    /// The tick a waiting set was last pushed (or held): the next blind retry is
    /// [`WAITING_RETRY_TICKS`] later.
    pub(super) waiting_tried: u64,
    /// A `Describe` is queued for the node (cleared by its `NodeInfo`).
    pub(super) describe_asked: bool,
    /// The message on `nodes/{addr}/queue` as it was last published.
    pub(super) told: Option<Vec<u8>>,
}

impl QueueMirror {
    pub(super) fn into_commands(self) -> impl Iterator<Item = Cmd> {
        self.queued.into_iter().map(|q| q.cmd).chain(self.waiting)
    }
}

/// A command for a node on its way to the gateway's queue, but for a shell line: what its fate is told
/// with and, for a `Set`, what waits when the gateway has no room.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Cmd {
    /// The order the commands were asked for in: waiting sets go to the gateway in that order.
    pub(super) seq: u64,
    /// The encoded `NodeCmd` (the queue item's data).
    data: Vec<u8>,
    pub(super) kind: CmdKind,
    /// The front ends know that it waits (said once, not with every try the gateway refuses).
    told: bool,
    /// It was taken back while the gateway was being asked to queue it: it goes no further.
    pub(super) taken_back: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(super) enum CmdKind {
    Set(SetCmd),
    Time,
    Describe,
    /// A piece of the property table: while one is queued, the node is not asked again.
    Table,
}

/// A property to set.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct SetCmd {
    /// A newer set of it replaces one still waiting.
    pub(super) id: u8,
    pub(super) prop: &'static str,
    pub(super) value: serde_json::Value,
}

impl Cmd {
    /// The property a `Set` sets.
    pub(super) fn set(&self) -> Option<u8> {
        match &self.kind {
            CmdKind::Set(set) => Some(set.id),
            _ => None,
        }
    }

    /// As `nodes/{addr}/queue` says it.
    fn describe(&self) -> Command {
        match &self.kind {
            CmdKind::Set(set) => Command::Set {
                prop: set.prop.to_string(),
                value: set.value.clone(),
            },
            CmdKind::Time => Command::Time,
            CmdKind::Describe | CmdKind::Table => Command::Describe,
        }
    }
}

/// A command in the gateway's queue.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct QueuedCmd {
    pub(super) item: u16,
    pub(super) cmd: Cmd,
}

impl NodeMirror {
    /// The commands for the node, as its `queue` message lists them: those on the gateway by their place
    /// in the queue (a shell line stays until its reply has come), then the sets waiting in the bridge.
    pub(super) fn queue_entries(&self) -> Vec<Queued> {
        let shell = self.shell.iter().map(|line| Queued {
            r#ref: Some(line.item),
            state: if line.queued {
                QueueState::Queued
            } else {
                QueueState::Delivered
            },
            what: Command::Shell {
                id: line.id.clone(),
                line: line.line.clone(),
            },
        });
        let cmds = self.queue.queued.iter().map(|q| Queued {
            r#ref: Some(q.item),
            state: QueueState::Queued,
            what: q.cmd.describe(),
        });
        let mut entries: Vec<Queued> = shell.chain(cmds).collect();
        entries.sort_by_key(|e| e.r#ref);
        entries.extend(self.queue.waiting.iter().map(|cmd| Queued {
            r#ref: None,
            state: QueueState::Waiting,
            what: cmd.describe(),
        }));
        entries
    }

    /// The commands for the node not yet delivered (its `queued`). Not the gateway's own
    /// count in its listings: what this bridge did not put there it drops
    /// ([`Engine::reconcile_queue`]), and a listing may be older than the last change. A shell line
    /// delivered and awaiting its reply is no longer queued.
    pub(super) fn not_delivered(&self) -> u32 {
        let shell = self.shell.iter().filter(|line| line.queued).count();
        u32::try_from(shell + self.queue.queued.len() + self.queue.waiting.len()).unwrap_or(u32::MAX)
    }
}

impl Engine {
    /// Queue one command for `node` on the gateway (delivered after the node's next uplink, or at
    /// once to a listening node). The node's reply (a `Report`, an `Info`) is what confirms it; whether
    /// the request went out is what this returns, and its fate is told.
    ///
    /// The gateway holds two commands per node (four in all). A `Set` it has no room for waits
    /// on this host ([`QueueMirror::waiting`]) and follows as the node takes what is queued; while
    /// sets of a node wait, a new one joins them, so they reach the node in the order asked for.
    pub(super) fn queue_cmd(
        &mut self,
        out: &mut Vec<Output>,
        node: u32,
        cmd: &NodeCmd<'_>,
        kind: CmdKind,
    ) -> bool {
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let encoded = radio::encode_node_cmd(cmd, &mut env);
        let cmd = Cmd {
            seq: self.next_order,
            data: encoded.map_or_else(|_| Vec::new(), |n| env[..n].to_vec()),
            kind,
            told: false,
            taken_back: false,
        };
        self.next_order += 1;
        if cmd.data.is_empty() {
            self.reject_cmd(out, node, &cmd, ErrorCode::TooLong.into());
            return false;
        }
        if !self.serial_up {
            self.reject_cmd(out, node, &cmd, ErrorCode::GatewayOffline.into());
            return false;
        }
        if let Some(prop) = cmd.set() {
            // Only the last value matters: a set of the property still queued, or on its way there, is
            // not sent too, and it would hold one of the node's two places (also when this one waits).
            let mut replaced = self.drop_queued(out, node, |c| c.set() == Some(prop));
            replaced.extend(self.stop_pushes(node, |c| c.set() == Some(prop)));
            for cmd in replaced {
                if let CmdKind::Set(set) = &cmd.kind {
                    self.tell_set(out, node, set, SetFate::Replaced);
                }
            }
            if self
                .node_index(node)
                .is_some_and(|i| !self.nodes[i].queue.waiting.is_empty())
            {
                let why = Error::new(
                    ErrorCode::Full,
                    "behind the sets that wait for room on the gateway",
                );
                self.hold(out, node, cmd, why);
                return false;
            }
        }
        self.push_cmd(out, node, cmd)
    }

    /// Send one command to the gateway's queue; whether the request went out.
    fn push_cmd(&mut self, out: &mut Vec<Output>, node: u32, cmd: Cmd) -> bool {
        let data = cmd.data.clone();
        let op = MgmtOp::QueuePush {
            node_addr: node,
            // The node takes the time as "now" when it arrives: one that waited for the node's
            // next uplink would set its clock back by the wait, for the 12 hours until it asks
            // again. So it lapses soon (it rides the uplinks that follow the asking `NodeInfo`);
            // a node that missed it asks again with its next one.
            ttl_s: if cmd.kind == CmdKind::Time { TIME_TTL_S } else { 0 },
            data: &data,
        };
        let kind = OpKind::QueuePush {
            node,
            push: Push::Cmd(cmd),
        };
        self.issue(out, kind, op, None).is_some()
    }

    /// The gateway queued a command as `item`.
    pub(super) fn on_cmd_queued(&mut self, out: &mut Vec<Output>, node: u32, item: u16, cmd: Cmd) {
        let Some(i) = self.node_index(node) else {
            return;
        };
        let (taken_back, kind) = (cmd.taken_back, cmd.kind.clone());
        self.nodes[i].queue.queued.push(QueuedCmd { item, cmd });
        self.nodes[i].changed = true;
        if taken_back {
            self.drop_items(out, i, |q| q.item == item);
        } else if let CmdKind::Set(set) = kind {
            self.tell_set(out, node, &set, SetFate::Queued);
        }
        // The gateway had room: the next waiting set may fit too.
        self.push_waiting(out);
    }

    /// Keep a `Set` the gateway has no room for, in the order it was asked for. A set of the same
    /// property still waiting is replaced by the newer of the two (only the last value matters), and
    /// one that a newer set has passed on its way to the gateway is not kept: it would arrive after
    /// it, and the node would end on the old value.
    fn hold(&mut self, out: &mut Vec<Output>, node: u32, mut cmd: Cmd, why: Error) {
        let CmdKind::Set(set) = cmd.kind.clone() else {
            return;
        };
        let newer = |c: &Cmd| c.set() == Some(set.id) && c.seq > cmd.seq;
        let passed = self.pending_mgmt.iter().any(|p| {
            matches!(&p.op, OpKind::QueuePush { node: n, push: Push::Cmd(c) }
                if *n == node && !c.taken_back && newer(c))
        });
        let Some(i) = self.node_index(node) else {
            return self.reject_cmd(out, node, &cmd, ErrorCode::UnknownNode.into());
        };
        let queue = &mut self.nodes[i].queue;
        if passed || queue.queued.iter().any(|q| newer(&q.cmd)) {
            return self.tell_set(out, node, &set, SetFate::Replaced);
        }
        let told = std::mem::replace(&mut cmd.told, true);
        if let Some(same) = queue.waiting.iter_mut().find(|w| w.set() == Some(set.id)) {
            if cmd.seq > same.seq {
                // The newer value, in the older one's place.
                *same = Cmd { seq: same.seq, ..cmd };
            }
        } else if queue.waiting.len() >= WAITING_SETS {
            let why = Error::new(ErrorCode::Full, "too many sets already wait for the node");
            return self.reject_cmd(out, node, &cmd, why);
        } else {
            let at = queue.waiting.partition_point(|w| w.seq < cmd.seq);
            queue.waiting.insert(at, cmd);
            queue.waiting_tried = self.tick;
        }
        self.nodes[i].changed = true;
        if !told {
            self.tell_set(out, node, &set, SetFate::Waiting(why));
        }
    }

    /// A command the gateway did not take. A `Set` it refused for lack of room, or that never
    /// reached it, waits on this host; everything else is told and gone (a `Time` would arrive late, a
    /// `Describe` is asked again with the node's next unknown value).
    pub(super) fn on_cmd_refused(&mut self, out: &mut Vec<Output>, node: u32, cmd: Cmd, why: Error) {
        if cmd.taken_back {
            return;
        }
        // What a later try can change.
        let later = matches!(
            why.code,
            ErrorCode::Full
                | ErrorCode::GatewayOffline
                | ErrorCode::GatewayRestarted
                | ErrorCode::NoAnswer
                | ErrorCode::Incomplete
        );
        if cmd.set().is_some() && later {
            return self.hold(out, node, cmd, why);
        }
        if cmd.set().is_none()
            && let Some(i) = self.node_index(node)
        {
            // A lost `Describe` must be asked again.
            self.nodes[i].queue.describe_asked = false;
        }
        self.reject_cmd(out, node, &cmd, why);
    }

    /// Tell that a command will not reach the node.
    pub(super) fn reject_cmd(&self, out: &mut Vec<Output>, node: u32, cmd: &Cmd, why: Error) {
        let what = match &cmd.kind {
            CmdKind::Set(set) => return self.reject_set(out, node, set.prop, set.value.clone(), why),
            CmdKind::Time => "time sync",
            CmdKind::Describe => "describe",
            CmdKind::Table => "property table",
        };
        log(
            out,
            format!("{what} for node {} not queued: {why}", topics::node_hex(node)),
        );
    }

    fn tell_set(&self, out: &mut Vec<Output>, node: u32, set: &SetCmd, fate: SetFate) {
        out.push(Output::Event(Event::Set(SetNews {
            node,
            prop: set.prop.to_string(),
            value: set.value.clone(),
            fate,
        })));
    }

    /// Forget what the gateway's queue holds, as it may have started over: its item numbers with it,
    /// and one kept would name another command soon. The sets in it go to the gateway again after
    /// the next listing (a value set twice is the same value); a node asks for the time and for a
    /// `Describe` by itself.
    pub(super) fn requeue(&mut self, out: &mut Vec<Output>, why: &Error) {
        for i in 0..self.nodes.len() {
            let node = self.nodes[i].entry.addr;
            self.nodes[i].queue.describe_asked = false;
            for q in std::mem::take(&mut self.nodes[i].queue.queued) {
                self.nodes[i].changed = true;
                if q.cmd.set().is_some() {
                    self.on_cmd_refused(out, node, q.cmd, why.clone());
                }
            }
        }
    }

    /// Push the oldest waiting set of every node that has one and no push under way: called when
    /// the gateway's queue may have room again (an item left it, a listing came, time passed).
    pub(super) fn push_waiting(&mut self, out: &mut Vec<Output>) {
        for i in 0..self.nodes.len() {
            let node = self.nodes[i].entry.addr;
            if self.nodes[i].queue.waiting.is_empty()
                || self.pending_mgmt.iter().any(|p| {
                    matches!(&p.op, OpKind::QueuePush { node: n, push: Push::Cmd(c) }
                        if *n == node && c.set().is_some())
                })
            {
                continue;
            }
            let cmd = self.nodes[i].queue.waiting.remove(0);
            self.nodes[i].queue.waiting_tried = self.tick;
            self.nodes[i].changed = true;
            // A request that cannot go out (the link went down under it) comes back through
            // `fail_op`, which holds the set again.
            self.push_cmd(out, node, cmd);
        }
    }

    /// Try the waiting sets again now and then: the report that their queue has room may have been lost.
    pub(super) fn retry_waiting(&mut self, out: &mut Vec<Output>) {
        let due =
            |q: &QueueMirror| !q.waiting.is_empty() && self.tick >= q.waiting_tried + WAITING_RETRY_TICKS;
        if self.serial_up && self.nodes.iter().any(|n| due(&n.queue)) {
            self.push_waiting(out);
        }
    }

    /// Drop the commands of `node` in the gateway's queue that `which` picks, as a newer one
    /// replaces them (best effort: one the node takes meanwhile is taken, the newer follows). They are
    /// returned, for a caller that has to tell.
    pub(super) fn drop_queued(
        &mut self,
        out: &mut Vec<Output>,
        node: u32,
        which: impl Fn(&Cmd) -> bool,
    ) -> Vec<Cmd> {
        match self.node_index(node) {
            Some(i) => self.drop_items(out, i, |q| which(&q.cmd)),
            None => Vec::new(),
        }
    }

    fn drop_items(
        &mut self,
        out: &mut Vec<Output>,
        i: usize,
        which: impl Fn(&QueuedCmd) -> bool,
    ) -> Vec<Cmd> {
        let node = self.nodes[i].entry.addr;
        let (gone, kept): (Vec<QueuedCmd>, Vec<QueuedCmd>) = std::mem::take(&mut self.nodes[i].queue.queued)
            .into_iter()
            .partition(which);
        self.nodes[i].queue.queued = kept;
        self.nodes[i].changed |= !gone.is_empty();
        for q in &gone {
            self.drop_stale(out, node, q.item);
        }
        gone.into_iter().map(|q| q.cmd).collect()
    }

    /// Ask the gateway to drop an item it should not hold any more.
    pub(super) fn drop_stale(&mut self, out: &mut Vec<Output>, node: u32, item: u16) {
        let op = MgmtOp::QueueDrop {
            node_addr: node,
            item: Some(item),
        };
        self.issue(out, OpKind::QueueDropStale, op, None);
    }

    /// Ask a node for its `NodeInfo`, as nothing says which table it has, once: until it answers, or until
    /// the request is lost.
    pub(super) fn ask_to_describe(&mut self, out: &mut Vec<Output>, node: u32) {
        let Some(i) = self
            .node_index(node)
            .filter(|&i| !self.nodes[i].queue.describe_asked)
        else {
            return;
        };
        // Before the request: one that fails at once takes it back (`on_cmd_refused`).
        self.nodes[i].queue.describe_asked = true;
        if !self.queue_cmd(out, node, &NodeCmd::Describe, CmdKind::Describe) {
            self.nodes[i].queue.describe_asked = false;
        }
    }

    /// Send `node` the wall-clock time (this host's clock and UTC offset), which it asked for in
    /// its `NodeInfo`.
    pub(super) fn queue_time(&mut self, out: &mut Vec<Output>, node: u32) {
        // One time sync queued at a time: an older one still waiting would arrive after this one
        // and set the clock back.
        self.drop_queued(out, node, |cmd| cmd.kind == CmdKind::Time);
        let utc_offset_min = self.now.utc_offset_min;
        let cmd = NodeCmd::Time {
            unix: u32::try_from(self.now.unix).unwrap_or(0),
            utc_offset_min,
        };
        if self.queue_cmd(out, node, &cmd, CmdKind::Time) {
            log(
                out,
                format!(
                    "time sync queued for node {} (UTC{utc_offset_min:+} min)",
                    topics::node_hex(node)
                ),
            );
        }
    }

    /// Take back the set of a property that waits for the node: here, in the gateway's queue, or on
    /// its way to that.
    pub(super) fn on_take_back(&mut self, node: u32, name: &str, out: &mut Vec<Output>) {
        let Some(i) = self.node_index(node) else {
            return;
        };
        let Some(prop) = self.nodes[i].table.and_then(|t| t.prop_named(name)) else {
            return;
        };
        let why = ErrorCode::Dequeued.into();
        let items = self.take_back(out, i, None, |cmd| cmd.set() == Some(prop.id), &why);
        for item in items {
            self.drop_stale(out, node, item);
        }
    }

    /// Forget the commands of node `i` that `which` picks (and only `item`, if one is named), wherever
    /// they wait, and tell `why` the sets among them are gone. Returned are the items that the gateway
    /// still has to drop.
    pub(super) fn take_back(
        &mut self,
        out: &mut Vec<Output>,
        i: usize,
        item: Option<u16>,
        which: impl Fn(&Cmd) -> bool,
        why: &Error,
    ) -> Vec<u16> {
        let node = self.nodes[i].entry.addr;
        let mut gone = Vec::new();
        if item.is_none() {
            let (taken, kept): (Vec<Cmd>, Vec<Cmd>) = std::mem::take(&mut self.nodes[i].queue.waiting)
                .into_iter()
                .partition(&which);
            self.nodes[i].queue.waiting = kept;
            gone = taken;
            gone.extend(self.stop_pushes(node, &which));
        }
        let (queued, kept): (Vec<QueuedCmd>, Vec<QueuedCmd>) =
            std::mem::take(&mut self.nodes[i].queue.queued)
                .into_iter()
                .partition(|q| item.is_none_or(|it| q.item == it) && which(&q.cmd));
        self.nodes[i].queue.queued = kept;
        let items = queued.iter().map(|q| q.item).collect();
        gone.extend(queued.into_iter().map(|q| q.cmd));
        self.nodes[i].changed |= !gone.is_empty();
        for cmd in gone.iter().filter(|cmd| cmd.set().is_some()) {
            self.reject_cmd(out, node, cmd, why.clone());
        }
        items
    }

    /// Take back the commands of `node` that `which` picks among those that the gateway is being asked to
    /// queue: what it queues of them is dropped again.
    fn stop_pushes(&mut self, node: u32, which: impl Fn(&Cmd) -> bool) -> Vec<Cmd> {
        let pushes = self.pending_mgmt.iter_mut().filter_map(|p| match &mut p.op {
            OpKind::QueuePush {
                node: n,
                push: Push::Cmd(cmd),
            } if *n == node => Some(cmd),
            _ => None,
        });
        pushes
            .filter(|cmd| !cmd.taken_back && which(cmd))
            .map(|cmd| {
                cmd.taken_back = true;
                cmd.clone()
            })
            .collect()
    }

    /// A queue item left the gateway (delivered) or died (expired / kept for retry).
    pub(super) fn on_queue_outcome(
        &mut self,
        node: u32,
        item: u16,
        outcome: TxOutcome,
        out: &mut Vec<Output>,
    ) {
        let Some(i) = self.node_index(node) else {
            return;
        };
        if !matches!(outcome, TxOutcome::Delivered | TxOutcome::Expired) {
            return; // the gateway tries again on the next uplink
        }
        // (A second report of the same item, or one no one tracked, changes nothing.)
        let queue = &mut self.nodes[i].queue;
        if let Some(at) = queue.queued.iter().position(|q| q.item == item) {
            let cmd = queue.queued.remove(at).cmd;
            self.nodes[i].changed = true;
            if outcome == TxOutcome::Expired && cmd.set().is_some() {
                // The gateway keeps it for an hour, and a node may sleep for longer than that: the set
                // waits on for as long as the node may come back.
                if self.nodes[i].is_lost(self.now.unix, self.tick) {
                    self.reject_cmd(out, node, &cmd, ErrorCode::Expired.into());
                } else {
                    self.hold(out, node, cmd, ErrorCode::Expired.into());
                }
            }
        }
        self.on_shell_outcome(i, item, outcome, out);
        // An item left the gateway's queue: room for a waiting set (of any node: the queue
        // has a total too).
        self.push_waiting(out);
    }

    /// The node's `queue` message, when it says something else than the last one.
    pub(super) fn publish_queue(&mut self, out: &mut Vec<Output>, i: usize) {
        let payload = json(&self.nodes[i].queue_entries());
        if self.nodes[i].queue.told.as_ref() == Some(&payload) {
            return;
        }
        self.nodes[i].queue.told = Some(payload.clone());
        out.push(Output::Publish {
            topic: topics::node_queue(&self.prefix, self.nodes[i].entry.addr),
            payload,
            retain: true,
        });
    }

    /// Reconcile the mirror of what is queued with the gateway's real queue (a `QueueSync`
    /// listing of `(node, item)`):
    ///
    /// - an **undelivered** mirror entry the gateway no longer holds was lost: its request
    ///   never reached the device, or it was delivered/dropped while the host link was
    ///   down and the report (and any reply) went with it → fail it loudly;
    /// - a device item the mirror doesn't know is a leftover (a previous `tower gateway`
    ///   process, or an enqueue whose reply was lost) whose reply could only be
    ///   mis-credited → drop it on the device.
    ///
    /// Delivered entries are legitimately gone from the device (awaiting the node's reply).
    pub(super) fn reconcile_queue(&mut self, device: &[(u32, u16)], out: &mut Vec<Output>) {
        for i in 0..self.nodes.len() {
            let node = self.nodes[i].entry.addr;
            let (lost, keep) = std::mem::take(&mut self.nodes[i].shell)
                .into_iter()
                .partition(|line| line.delivered_tick.is_none() && !device.contains(&(node, line.item)));
            self.nodes[i].shell = keep;
            self.end_shell(out, i, lost, &ErrorCode::Lost.into());
            // A tracked command the gateway no longer holds was delivered or lapsed meanwhile.
            let queue = &mut self.nodes[i].queue.queued;
            let before = queue.len();
            queue.retain(|q| device.contains(&(node, q.item)));
            let changed = queue.len() != before;
            self.nodes[i].changed |= changed;
        }
        self.queue_in_doubt = false;
        let known = |n: &NodeMirror, item: u16| {
            n.shell.iter().any(|line| line.item == item) || n.queue.queued.iter().any(|q| q.item == item)
        };
        let stale: Vec<(u32, u16)> = device
            .iter()
            .copied()
            .filter(|&(node, item)| !self.nodes.iter().any(|n| n.entry.addr == node && known(n, item)))
            .collect();
        if stale.is_empty() {
            return;
        }
        log(
            out,
            format!(
                "dropping {} stale queued downlink(s) this host has no record of (left by a bridge that ran before?)",
                stale.len()
            ),
        );
        for (node, item) in stale {
            self.drop_stale(out, node, item);
        }
    }
}
