//! The requests to the dongle: one on its way at a time, each answered, refused or given up on, and what
//! follows from the answer.

use tower_host::mgmt::{MgmtAnswer, MgmtReply, NodeEntryOwned, encode_mgmt};
use tower_protocol::mgmt::{
    DeviceInfo, MgmtOp, MgmtResult, NodeEntry, NodeKey as KeyRecord, Paired, QueueEntry, QueueId,
};
use tower_protocol::props::Class;

use super::queue::Cmd;
use super::rpc::RpcRef;
use super::shell::ShellOrigin;
use super::{Engine, Output, log};
use crate::api::answer::{Added, Network, PairingEnd, QueueItem, RevealedKey};
use crate::api::{Error, ErrorCode, NodeKey};
use crate::topics;

/// Ticks (1 Hz) before an in-flight management op is failed as a device timeout.
pub(super) const MGMT_TIMEOUT_TICKS: u64 = 8;
/// Ticks a sent `PairingOpen` holds the dongle's request slot. The gateway receives management
/// requests through a one-deep inbox (RAM: every slot is a frame buffer) and takes the next one
/// at the top of its main loop, so a request sent before it took the previous one is dropped.
/// Every other op holds the slot until its answer, which comes after the gateway took it;
/// `PairingOpen` is answered only when the window ends, so it holds the slot just long enough
/// for one loop turn (a 250 ms receive slice plus the requests it serves) to take it.
pub(super) const PAIRING_PICKUP_TICKS: u64 = 2;
/// `NodeList` answers in a row with a lost chunk that are asked for again.
const LIST_GAP_RETRIES: u8 = 3;

/// To a `queue_drop` that names an item which is not there.
pub(super) const NO_SUCH_ITEM: &str = "no such item in the node's queue";

/// What an in-flight `MgmtRequest` was for (drives reply decoding + follow-ups).
#[derive(Debug, Clone)]
pub(super) enum OpKind {
    Describe,
    NodeList,
    NodeAdd {
        addr: u32,
        name: String,
        class: Class,
        /// The node was registered before (its key is replaced).
        replaced: bool,
    },
    NodeRemove {
        addr: u32,
    },
    /// A rename, a class or a table change of a node, mirrored when it is issued
    /// (`merge_registry` keeps that over a listing answered before it).
    NodeUpdate {
        addr: u32,
    },
    NodeKeyReveal,
    NodeKeyRenew {
        addr: u32,
    },
    PairingOpen,
    PairingCancel,
    QueuePush {
        node: u32,
        push: Push,
    },
    QueueList,
    /// Engine-internal `QueueList` reconciling the mirror of what is queued with the device queue
    /// (startup purge of a previous host's leftovers; resync after a serial drop).
    QueueSync,
    QueueDrop {
        node: u32,
        /// The one item to drop (`None`: the node's whole queue).
        item: Option<u16>,
    },
    /// Engine-internal best-effort drop of one item the device should not hold any more: a
    /// stale one found by [`OpKind::QueueSync`], or one whose reply proves it delivered
    /// ([`Engine::on_shell_chunk`]).
    QueueDropStale,
    RssiConfig,
}

/// What is pushed into the gateway's queue.
#[derive(Debug, Clone)]
pub(super) enum Push {
    Shell(ShellOrigin),
    Cmd(Cmd),
}

/// One in-flight management request.
#[derive(Debug)]
pub(super) struct PendingMgmt {
    pub(super) req_id: u16,
    pub(super) op: OpKind,
    /// The RPC to answer (None = engine-internal).
    rpc: Option<RpcRef>,
    /// The frames of its answer so far.
    answer: MgmtAnswer,
    /// Tick deadline (delayed ops, i.e. pairing, get their window + slack); `u64::MAX` while
    /// the op still waits for the request slot ([`Engine::send_next_mgmt`]).
    deadline: u64,
    /// The encoded request while it waits for the slot; `None` once sent.
    pub(super) frame: Option<Vec<u8>>,
    /// Ticks from send to the answer's deadline.
    timeout_ticks: u64,
    /// Until this tick the sent request holds the dongle's one-deep request inbox
    /// (`u64::MAX`: until its answer).
    holds_slot_until: u64,
}

impl Engine {
    // ---- out -------------------------------------------------------------------

    /// Allocate a req_id, encode and send `op`, and track the reply. Returns the req_id, or
    /// `None` when the op was failed up front (link down, encode failure) and will never reach
    /// the dongle: a caller that mirrors the op's effect does so only on `Some`.
    pub(super) fn issue(
        &mut self,
        out: &mut Vec<Output>,
        kind: OpKind,
        op: MgmtOp<'_>,
        rpc: Option<RpcRef>,
    ) -> Option<u16> {
        self.issue_delayed(out, kind, op, rpc, MGMT_TIMEOUT_TICKS)
    }

    pub(super) fn issue_delayed(
        &mut self,
        out: &mut Vec<Output>,
        kind: OpKind,
        op: MgmtOp<'_>,
        rpc: Option<RpcRef>,
        timeout_ticks: u64,
    ) -> Option<u16> {
        if !self.serial_up {
            // The serial thread drops frames while the port is down: fail now instead of
            // after a timeout (or, for a shell enqueue, never). Engine-internal ops need no
            // answer: the reconnect resync re-issues what matters.
            self.fail_op(out, kind, None, rpc.as_ref(), ErrorCode::GatewayOffline.into());
            return None;
        }
        let req_id = self.next_req;
        self.next_req = self.next_req.checked_add(1).filter(|&v| v != 0).unwrap_or(1);
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        match encode_mgmt(seq, req_id, &op) {
            Ok(frame) => {
                self.pending_mgmt.push(PendingMgmt {
                    req_id,
                    op: kind,
                    rpc,
                    answer: MgmtAnswer::default(),
                    deadline: u64::MAX,
                    frame: Some(frame),
                    timeout_ticks,
                    holds_slot_until: u64::MAX,
                });
                self.send_next_mgmt(out);
                Some(req_id)
            }
            Err(_) => {
                let why = Error::new(ErrorCode::TooLong, "the request does not fit a console frame");
                self.fail_op(out, kind, Some(req_id), rpc.as_ref(), why);
                None
            }
        }
    }

    /// Ask for the registry.
    pub(super) fn list_nodes(&mut self, out: &mut Vec<Output>) {
        self.issue(out, OpKind::NodeList, MgmtOp::NodeList, None);
    }

    /// Ask for the queue, to reconcile what this side has on record with it.
    pub(super) fn sync_queue(&mut self, out: &mut Vec<Output>) {
        let op = MgmtOp::QueueList { node_addr: None };
        self.issue(out, OpKind::QueueSync, op, None);
    }

    /// Is the registry being asked for?
    pub(super) fn listing(&self) -> bool {
        self.pending_mgmt.iter().any(|p| matches!(p.op, OpKind::NodeList))
    }

    /// Send the oldest waiting request once the dongle's request slot is free. The gateway takes
    /// requests through a one-deep inbox: two sent back to back lose the second (it used to be
    /// the startup queue sync, every time), so one request is out at a time and the rest wait
    /// here in issue order ([`PAIRING_PICKUP_TICKS`] for the one op answered late).
    pub(super) fn send_next_mgmt(&mut self, out: &mut Vec<Output>) {
        let tick = self.tick;
        if self
            .pending_mgmt
            .iter()
            .any(|p| p.frame.is_none() && tick < p.holds_slot_until)
        {
            return;
        }
        let Some(p) = self.pending_mgmt.iter_mut().find(|p| p.frame.is_some()) else {
            return;
        };
        let frame = p.frame.take().expect("found by frame");
        p.deadline = tick + p.timeout_ticks;
        if matches!(p.op, OpKind::PairingOpen) {
            p.holds_slot_until = tick + PAIRING_PICKUP_TICKS;
        }
        out.push(Output::SerialSend(frame));
    }

    // ---- no answer -------------------------------------------------------------

    /// Give up on the requests whose time is up.
    pub(super) fn expire_mgmt(&mut self, out: &mut Vec<Output>) {
        let tick = self.tick;
        let (expired, kept): (Vec<PendingMgmt>, Vec<PendingMgmt>) = std::mem::take(&mut self.pending_mgmt)
            .into_iter()
            .partition(|p| tick >= p.deadline);
        self.pending_mgmt = kept;
        let mut resync_queue = false;
        for p in expired {
            log(out, format!("management op timed out (req {})", p.req_id));
            // An unanswered enqueue may still have landed on the device (only the reply
            // was lost): reconcile afterwards so such an orphan is dropped, not run with
            // nobody listening, which keeps the "not queued" answer below true. An unanswered
            // drop may never have landed: its dialogs already ended `dequeued`, so the item
            // left queued is just such an orphan.
            resync_queue |= matches!(p.op, OpKind::QueuePush { .. } | OpKind::QueueDrop { .. })
                || (matches!(p.op, OpKind::QueueSync) && self.queue_in_doubt);
            if matches!(p.op, OpKind::PairingOpen) {
                // The window's answer may still come: a late `Paired` is a node the gateway did
                // register, so it is reported when it lands (`on_late_pairing`), not dropped.
                self.late_pairing = Some(p.req_id);
            }
            let why = Error::new(ErrorCode::NoAnswer, "the dongle did not answer in time");
            self.fail_op(out, p.op, Some(p.req_id), p.rpc.as_ref(), why);
        }
        if resync_queue {
            self.sync_queue(out);
        }
    }

    /// The gateway restarted: the requests it had taken and not answered are gone. Those still
    /// waiting for the slot go to it as it is now, but for two kinds. One that drops a single item
    /// of its queue names it by a number of the old session, and would take a new command with that
    /// number. And a set waits with those that were in the queue, so they keep their order.
    pub(super) fn fail_after_restart(&mut self, out: &mut Vec<Output>) {
        let (gone, unsent): (Vec<PendingMgmt>, Vec<PendingMgmt>) =
            std::mem::take(&mut self.pending_mgmt).into_iter().partition(|p| {
                p.frame.is_none()
                    || match &p.op {
                        OpKind::QueueDropStale | OpKind::QueueDrop { item: Some(_), .. } => true,
                        OpKind::QueuePush {
                            push: Push::Cmd(cmd), ..
                        } => cmd.set().is_some(),
                        _ => false,
                    }
            });
        self.pending_mgmt = unsent;
        for p in gone {
            let why = ErrorCode::GatewayRestarted.into();
            self.fail_op(out, p.op, Some(p.req_id), p.rpc.as_ref(), why);
        }
        self.send_next_mgmt(out);
    }

    /// The serial link dropped: requests still waiting for the slot were never sent and won't be
    /// (the serial thread drops frames while the port is down), so fail them now. Sent ones wait
    /// out their deadline; the reconnect resync re-issues what the engine needs.
    pub(super) fn fail_unsent_mgmt(&mut self, out: &mut Vec<Output>) {
        self.fail_mgmt(out, |p| p.frame.is_some(), &ErrorCode::GatewayOffline.into());
    }

    /// Fail the requests that `which` picks, without waiting for their answers.
    pub(super) fn fail_mgmt(
        &mut self,
        out: &mut Vec<Output>,
        which: impl Fn(&PendingMgmt) -> bool,
        why: &Error,
    ) {
        let (failed, kept): (Vec<PendingMgmt>, Vec<PendingMgmt>) = std::mem::take(&mut self.pending_mgmt)
            .into_iter()
            .partition(which);
        self.pending_mgmt = kept;
        for p in failed {
            self.fail_op(out, p.op, Some(p.req_id), p.rpc.as_ref(), why.clone());
        }
    }

    /// An op that will never be answered (timeout, serial down, encode failure): tell
    /// whoever is waiting. An RPC gets its error response; a shell enqueue (which has no
    /// RPC id) gets a terminal `shell/rsp` error (it used to vanish silently while the
    /// client waited out its timeout); a pairing window resets the published state.
    /// `req_id` is `None` for an op failed before it was tracked.
    fn fail_op(
        &mut self,
        out: &mut Vec<Output>,
        op: OpKind,
        req_id: Option<u16>,
        rpc: Option<&RpcRef>,
        why: Error,
    ) {
        match op {
            OpKind::PairingOpen => {
                if let Some(req_id) = req_id {
                    self.end_pairing(out, req_id);
                }
            }
            OpKind::QueuePush { node, push } => self.on_push_failed(out, node, push, why.clone()),
            // The mirror took the new name when the update was queued: restore it from the
            // device (with the link down, the reconnect's listing does). A node may have been added
            // or removed although the answer was lost: the listing tells.
            OpKind::NodeUpdate { .. } | OpKind::NodeAdd { .. } | OpKind::NodeRemove { .. }
                if self.serial_up =>
            {
                self.list_nodes(out);
            }
            _ => {}
        }
        self.answer(out, rpc, Err::<(), _>(why));
    }

    /// A command that did not get into the gateway's queue: the dialog of a shell line ends; a set
    /// may wait for the next try, anything else is asked for again by the node.
    fn on_push_failed(&mut self, out: &mut Vec<Output>, node: u32, push: Push, why: Error) {
        match push {
            Push::Shell(origin) => {
                let why = Error::new(why.code, format!("not queued: {why}"));
                self.refuse_shell(out, node, origin.id, why);
            }
            Push::Cmd(cmd) => self.on_cmd_refused(out, node, cmd, why),
        }
    }

    // ---- answers ---------------------------------------------------------------

    pub(super) fn on_mgmt_chunk(
        &mut self,
        req_id: u16,
        chunk: u16,
        end: Option<MgmtResult>,
        data: &[u8],
        out: &mut Vec<Output>,
    ) {
        let Some(at) = self.pending_mgmt.iter().position(|p| p.req_id == req_id) else {
            if self.late_pairing == Some(req_id)
                && let Some(reply) = MgmtAnswer::default().push(chunk, end, data)
            {
                self.late_pairing = None;
                self.on_late_pairing(&reply, out);
            }
            return; // otherwise stale/unknown (e.g. a timed-out op answering late)
        };
        let Some(reply) = self.pending_mgmt[at].answer.push(chunk, end, data) else {
            return;
        };
        let done = self.pending_mgmt.remove(at);
        match reply.result {
            MgmtResult::Ok => self.on_done(done, &reply, out),
            refused => self.on_refused(done, refused, out),
        }
        self.send_next_mgmt(out);
    }

    fn on_done(&mut self, p: PendingMgmt, reply: &MgmtReply, out: &mut Vec<Output>) {
        let rpc = p.rpc.as_ref();
        match p.op {
            OpKind::Describe => {
                if let Ok(info) = reply.record::<DeviceInfo>() {
                    // A reply that decoded carried our schema tag (a foreign one is never
                    // decoded). Carries `firmware_version` too, so the status no longer depends
                    // on having seen a boot Hello.
                    self.gateway = info.into();
                    self.publish_status(out);
                }
                // Band + channel are what a cable-provisioned node must be told
                // (`nodes add --cable`): without them it was provisioned onto band 0 /
                // channel 0 whatever the gateway ran, unreachable on us915 or ch 1/2.
                let network = Network {
                    addr: topics::node_hex(self.gateway.addr),
                    band: self.gateway.band.name().to_string(),
                    channel: self.gateway.channel,
                };
                self.answer(out, rpc, Ok(network));
            }
            OpKind::NodeList => match reply.records::<NodeEntry>() {
                Ok(entries) => {
                    self.list_gaps = 0;
                    let entries: Vec<NodeEntryOwned> = entries.into_iter().map(Into::into).collect();
                    self.merge_registry(entries, out);
                    self.answer(out, rpc, Ok(self.node_payloads()));
                    if !self.registry_synced {
                        // The startup sync landed: replay what arrived before it (still
                        // unregistered senders are dropped now).
                        self.registry_synced = true;
                        for u in std::mem::take(&mut self.held) {
                            self.on_uplink(u, out);
                        }
                    }
                }
                Err(e) => {
                    // A lost chunk: a node missing from the list proves nothing. Merging would drop
                    // live nodes (clearing their retained topics, ending their dialogs), so
                    // the mirror stays as it is (and the startup sync pending) and the registry is
                    // listed again: a lost chunk is a transient. A few times in a row at most, so a
                    // link that keeps losing them can't loop; the next refresh tries again.
                    self.answer(out, rpc, Err::<(), _>(e.into()));
                    self.list_gaps = self.list_gaps.saturating_add(1);
                    if self.list_gaps <= LIST_GAP_RETRIES && !self.listing() {
                        self.list_nodes(out);
                    }
                }
            },
            OpKind::NodeAdd {
                addr,
                name,
                class,
                replaced,
            } => {
                log(out, format!("node {} added ({name})", topics::node_hex(addr)));
                self.provisional_node(addr, &name, class);
                // A (re-)added key may come with a counter that restarted: forget the old one.
                if let Some(i) = self.node_index(addr) {
                    self.nodes[i].last_counter = None;
                }
                self.answer(out, rpc, Ok(Added { replaced }));
                self.list_nodes(out);
            }
            OpKind::NodeRemove { addr } => {
                let gone = self.node_index(addr).map(|i| self.nodes.remove(i));
                self.node_gone(out, addr, gone, &ErrorCode::NodeGone.into());
                self.clear_tables(out);
                self.answer(out, rpc, Ok(()));
            }
            OpKind::NodeUpdate { .. } => {
                self.answer(out, rpc, Ok(()));
                self.list_nodes(out);
            }
            OpKind::NodeKeyReveal => {
                // The counter floors travel with the key: a `node_add` of it elsewhere
                // passes them back (the firmware's NodeAdd docs).
                let revealed = reply.record::<KeyRecord>().map(|k| RevealedKey {
                    addr: topics::node_hex(k.addr),
                    key: NodeKey(k.key),
                    tx_floor: k.tx_floor,
                    rx_floor: k.rx_floor,
                });
                self.answer(out, rpc, revealed.map_err(Error::from));
            }
            OpKind::NodeKeyRenew { addr } => {
                if let Some(i) = self.node_index(addr) {
                    self.nodes[i].entry.renewing = true;
                    self.nodes[i].changed = true;
                }
                self.answer(out, rpc, Ok(()));
            }
            OpKind::PairingOpen => {
                // Delayed resolution: a node joined (`on_paired` publishes the join).
                let joined = match reply.record::<Paired>() {
                    Ok(j) => {
                        if self.pairing.is_some_and(|w| w.req == p.req_id) {
                            self.pairing = None;
                        }
                        Some(self.on_paired(j, false, out))
                    }
                    Err(_) => {
                        log(out, "pairing window resolved");
                        self.end_pairing(out, p.req_id);
                        self.list_nodes(out);
                        None
                    }
                };
                self.answer(out, rpc, Ok(PairingEnd { joined }));
            }
            OpKind::QueuePush { node, push } => match reply.record::<QueueId>() {
                Ok(QueueId { item }) => match push {
                    Push::Shell(origin) => self.on_shell_queued(node, item, origin),
                    Push::Cmd(cmd) => self.on_cmd_queued(out, node, item, cmd),
                },
                // It is queued, as an item nobody can name: the listing finds and drops it.
                Err(e) => {
                    self.on_push_failed(out, node, push, e.into());
                    self.sync_queue(out);
                }
            },
            OpKind::QueueList => {
                let items = reply.records::<QueueEntry>().map(|entries| {
                    let item = |e: QueueEntry| QueueItem {
                        addr: topics::node_hex(e.node_addr),
                        r#ref: e.item,
                        age: e.age_s.into(),
                        ttl: e.ttl_s.into(),
                    };
                    entries.into_iter().map(item).collect::<Vec<_>>()
                });
                self.answer(out, rpc, items.map_err(Error::from));
            }
            OpKind::QueueSync => {
                // A list with a gap can't prove an item absent: skip rather than fail
                // live commands on a chunk loss; the next resync tries again.
                if let Ok(entries) = reply.records::<QueueEntry>() {
                    let device: Vec<(u32, u16)> = entries.iter().map(|e| (e.node_addr, e.item)).collect();
                    self.reconcile_queue(&device, out);
                    // What the gateway holds is known again: waiting sets may fit.
                    self.push_waiting(out);
                }
            }
            OpKind::QueueDrop { node, item } => {
                self.on_queue_dropped(out, node, item);
                self.answer(out, rpc, Ok(()));
            }
            // Best effort (the item's TTL is the backstop); one dropped makes room for a set
            // waiting in the bridge.
            OpKind::QueueDropStale => self.push_waiting(out),
            OpKind::PairingCancel | OpKind::RssiConfig => self.answer(out, rpc, Ok(())),
        }
    }

    fn on_refused(&mut self, p: PendingMgmt, result: MgmtResult, out: &mut Vec<Output>) {
        let rpc = p.rpc.as_ref();
        let mut why = Error::from(result);
        match p.op {
            OpKind::PairingOpen => {
                self.end_pairing(out, p.req_id);
                if result == MgmtResult::Timeout {
                    // Window expired unjoined: a normal outcome, not an error.
                    return self.answer(out, rpc, Ok(PairingEnd { joined: None }));
                }
            }
            OpKind::QueuePush { node, push } => {
                if result == MgmtResult::NotFound {
                    why = ErrorCode::UnknownNode.into();
                }
                self.on_push_failed(out, node, push, why.clone());
            }
            OpKind::QueueSync => log(out, format!("queue resync refused by the gateway: {result}")),
            OpKind::QueueDrop { node, item } if result == MgmtResult::NotFound => match item {
                Some(_) => why = Error::new(ErrorCode::NotFound, NO_SUCH_ITEM),
                // An empty queue, as asked for.
                None => {
                    self.on_queue_dropped(out, node, None);
                    return self.answer(out, rpc, Ok(()));
                }
            },
            // The mirror took the new name when the update was sent: restore it from the device. And a
            // node that is not there left while this side did not hear of it (the answer to an
            // earlier `node_remove` was lost), with its topics still to be cleared.
            OpKind::NodeUpdate { .. } | OpKind::NodeRemove { .. } => {
                if result == MgmtResult::NotFound {
                    why = ErrorCode::UnknownNode.into();
                }
                self.list_nodes(out);
            }
            OpKind::NodeKeyReveal | OpKind::NodeKeyRenew { .. } if result == MgmtResult::NotFound => {
                why = ErrorCode::UnknownNode.into();
            }
            _ => {}
        }
        self.answer(out, rpc, Err::<(), _>(why));
    }

    /// A `queue_drop` is done. The mirror was pruned when it was asked for; a shell line that was on its
    /// way to the gateway then has come into the mirror since, and went with the queue.
    fn on_queue_dropped(&mut self, out: &mut Vec<Output>, node: u32, item: Option<u16>) {
        if item.is_none() {
            self.drop_shell(out, node, None);
        }
        // Room for the sets that were asked for since.
        self.push_waiting(out);
    }
}
