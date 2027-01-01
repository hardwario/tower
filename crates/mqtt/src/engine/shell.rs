//! The remote shell: a line from MQTT, queued for the node as a radio command, and the chunks of its
//! reply back to the dialog.

use tower_protocol::mgmt::{MgmtOp, TxOutcome};
use tower_protocol::msg::ShellResponse;
use tower_protocol::radio::{self, NodeCmd};

use super::mgmt::{OpKind, Push};
use super::queue::DEFAULT_QUEUE_TTL;
use super::{Engine, Event, Output, json, log};
use crate::api::{self, Error, ErrorCode};
use crate::{payload, topics};

/// Idle ticks before a delivered-but-unanswered remote shell command is failed (the
/// node executed it on its wake cycle; a healthy reply arrives within its RX window).
pub(super) const SHELL_REPLY_TIMEOUT_TICKS: u64 = 30;
/// Slack past a queued (undelivered) shell command's TTL before the host gives up on it
/// without the gateway's expiry report: the backstop for a report lost to a missed
/// gateway reboot or a serial drop, so a pending entry can never live forever.
pub(super) const SHELL_TTL_GRACE_TICKS: u64 = 30;

/// Where a remote-shell command came from (for response routing).
#[derive(Debug, Clone)]
pub(super) struct ShellOrigin {
    /// The request's id, echoed in every chunk.
    pub(super) id: String,
    line: String,
    cmd_id: u16,
    /// Requested queue TTL (0 = the gateway default): the host-side expiry backstop.
    ttl: u16,
}

/// A line that the gateway has queued for the node, until the reply is whole.
#[derive(Debug, Clone)]
pub(super) struct ShellLine {
    /// Its place in the gateway's queue.
    pub(super) item: u16,
    pub(super) id: String,
    pub(super) line: String,
    cmd_id: u16,
    /// Set once the gateway reports it delivered (awaiting the node's reply chunks).
    pub(super) delivered_tick: Option<u64>,
    /// Still in the gateway's queue as far as this host knows: neither reported delivered
    /// nor expired, nor dropped by [`Engine::on_shell_chunk`].
    pub(super) queued: bool,
    /// While undelivered: the tick past which the host stops waiting for the gateway's
    /// expiry report (queue TTL + grace).
    expires_tick: u64,
    next_chunk: u16,
    truncated: bool,
}

impl Engine {
    /// Enqueue one remote-shell line for `node` (from `nodes/{addr}/shell/req`).
    pub(super) fn on_shell_req(&mut self, node: u32, req: payload::ShellReq, out: &mut Vec<Output>) {
        if self.node_index(node).is_none() {
            return self.refuse_shell(out, node, req.id, ErrorCode::UnknownNode.into());
        }
        let too_long = || {
            let max = radio::RADIO_SHELL_CHUNK;
            let why = format!("line too long for the radio MTU (max {max} bytes)");
            Error::new(ErrorCode::TooLong, why)
        };
        if req.line.len() > radio::RADIO_SHELL_CHUNK {
            return self.refuse_shell(out, node, req.id, too_long());
        }
        let cmd_id = self.next_cmd;
        self.next_cmd = self.next_cmd.checked_add(1).filter(|&v| v != 0).unwrap_or(1);
        let mut env = [0u8; radio::MAX_RADIO_PAYLOAD];
        let Ok(n) = radio::encode_node_cmd(
            &NodeCmd::Shell {
                epoch: self.shell_epoch,
                cmd_id,
                line: &req.line,
            },
            &mut env,
        ) else {
            return self.refuse_shell(out, node, req.id, too_long());
        };
        let data = env[..n].to_vec();
        let origin = ShellOrigin {
            id: req.id,
            line: req.line,
            cmd_id,
            ttl: req.ttl,
        };
        // The borrow-carrying op is encoded immediately by `issue`. The enqueue carries no
        // RPC id: its failure (refusal, timeout, link down) answers on `shell/rsp` instead
        // (see `fail_op`).
        let op = MgmtOp::QueuePush {
            node_addr: node,
            ttl_s: req.ttl,
            data: &data,
        };
        let kind = OpKind::QueuePush {
            node,
            push: Push::Shell(origin),
        };
        self.issue(out, kind, op, None);
    }

    /// The gateway queued a line as `item`.
    pub(super) fn on_shell_queued(&mut self, node: u32, item: u16, origin: ShellOrigin) {
        let Some(i) = self.node_index(node) else {
            return;
        };
        let ttl = match origin.ttl {
            0 => DEFAULT_QUEUE_TTL,
            t => t as u64,
        };
        self.nodes[i].shell.push(ShellLine {
            item,
            id: origin.id,
            line: origin.line,
            cmd_id: origin.cmd_id,
            delivered_tick: None,
            queued: true,
            expires_tick: self.tick + ttl + SHELL_TTL_GRACE_TICKS,
            next_chunk: 0,
            truncated: false,
        });
        self.nodes[i].changed = true;
    }

    /// One remote-shell response chunk from a node → the MQTT dialog + frontend.
    pub(super) fn on_shell_chunk(&mut self, src: u32, chunk: &ShellResponse<'_>, out: &mut Vec<Output>) {
        let Some(i) = self.node_index(src) else {
            return;
        };
        let Some(at) = self.nodes[i]
            .shell
            .iter()
            .position(|line| line.cmd_id == chunk.cmd_id)
        else {
            log(
                out,
                format!(
                    "node {}: shell chunk for unknown cmd_id {}",
                    topics::node_hex(src),
                    chunk.cmd_id
                ),
            );
            return;
        };
        // A reply chunk proves the command reached the node, whatever the gateway reported. When
        // the node's ACK of the downlink was lost (another node transmitting over it), the
        // gateway keeps the item and sends it again after every uplink of that node, each chunk
        // of this reply included, though the node does not listen mid-reply: every attempt holds
        // the gateway's single radio loop out of receive for up to ~0.5 s, long enough to starve
        // the other nodes' uplinks (bench 2026-10-19: in a two-node soak 44 of 118 shell
        // downlinks went unconfirmed, and the other node's clicks and replies were lost behind
        // the retries). So drop it from the queue now (the node's dedup answers a copy that
        // still gets through).
        let tick = self.tick;
        let line = &mut self.nodes[i].shell[at];
        let item = line.item;
        let left = std::mem::take(&mut line.queued);
        line.truncated |= line.next_chunk != chunk.chunk;
        line.next_chunk = chunk.chunk.wrapping_add(1);
        // The reply timeout counts from the last sign of life: a long streamed reply is cut
        // only once the node goes quiet. A chunk also proves the command delivered, should its
        // delivery report come later (or be lost).
        line.delivered_tick = Some(tick);
        let error = chunk.end.and_then(api::error::of_shell);
        let rsp = payload::ShellRsp {
            id: line.id.clone(),
            chunk: chunk.chunk,
            text: chunk.text.to_string(),
            truncated: line.truncated,
            done: chunk.end.is_some(),
            ok: chunk.end.map(|_| error.is_none()),
            error,
        };
        if chunk.end.is_some() {
            self.nodes[i].shell.remove(at);
        }
        self.nodes[i].changed |= left || chunk.end.is_some();
        if left {
            self.drop_stale(out, src, item);
        }
        self.publish_shell(out, src, rsp);
    }

    /// The gateway reports a line delivered, or that its time in the queue is up.
    pub(super) fn on_shell_outcome(
        &mut self,
        i: usize,
        item: u16,
        outcome: TxOutcome,
        out: &mut Vec<Output>,
    ) {
        let tick = self.tick;
        let node = &mut self.nodes[i];
        let Some(at) = node.shell.iter().position(|line| line.item == item) else {
            return;
        };
        if outcome == TxOutcome::Delivered {
            // It stays listed until the node's reply is whole.
            let line = &mut node.shell[at];
            line.delivered_tick = Some(tick);
            node.changed |= std::mem::take(&mut line.queued);
            return;
        }
        let line = node.shell.remove(at);
        // An item whose transmit went unacknowledged (the node may have run it, only its ACK
        // lost) lapses the same way: say what is known.
        let why = Error::new(
            ErrorCode::Expired,
            "its time in the queue was up without a confirmed delivery",
        );
        self.end_shell(out, i, vec![line], &why);
    }

    /// Remote-shell timeouts: delivered but never answered; or never delivered and
    /// past its queue TTL with no expiry report (lost to a missed gateway reboot
    /// or link drop), so no pending entry can outlive its TTL.
    pub(super) fn expire_shell(&mut self, out: &mut Vec<Output>) {
        let tick = self.tick;
        for i in 0..self.nodes.len() {
            let (dead, keep): (Vec<ShellLine>, Vec<ShellLine>) = std::mem::take(&mut self.nodes[i].shell)
                .into_iter()
                .partition(|line| match line.delivered_tick {
                    Some(t) => tick >= t + SHELL_REPLY_TIMEOUT_TICKS,
                    None => tick >= line.expires_tick,
                });
            self.nodes[i].shell = keep;
            let (mute, lapsed) = dead.into_iter().partition(|line| line.delivered_tick.is_some());
            let why = Error::new(
                ErrorCode::NoAnswer,
                "the node has the command, and no reply came from it",
            );
            self.end_shell(out, i, mute, &why);
            let why = Error::new(
                ErrorCode::Expired,
                "its time in the queue was up, and the gateway did not report a delivery",
            );
            self.end_shell(out, i, lapsed, &why);
        }
    }

    /// End the shell dialogs of `node` whose commands a `queue_drop` took from the gateway's queue:
    /// that of `item`, or (`None`) all not yet delivered.
    pub(super) fn drop_shell(&mut self, out: &mut Vec<Output>, node: u32, item: Option<u16>) {
        let Some(i) = self.node_index(node) else {
            return;
        };
        let (gone, keep) =
            std::mem::take(&mut self.nodes[i].shell)
                .into_iter()
                .partition(|line| match item {
                    Some(it) => line.item == it,
                    None => line.delivered_tick.is_none(),
                });
        self.nodes[i].shell = keep;
        self.end_shell(out, i, gone, &ErrorCode::Dequeued.into());
    }

    /// End the dialogs of `lines`, which are out of node `i`'s row already.
    pub(super) fn end_shell(&mut self, out: &mut Vec<Output>, i: usize, lines: Vec<ShellLine>, why: &Error) {
        self.nodes[i].changed |= !lines.is_empty();
        for line in lines {
            self.shell_error(out, self.nodes[i].entry.addr, &line, why.clone());
        }
    }

    /// Publish a terminal error for a queued shell command (dialog + rsp topic).
    pub(super) fn shell_error(&self, out: &mut Vec<Output>, node: u32, line: &ShellLine, why: Error) {
        let rsp = payload::ShellRsp::failed(line.id.clone(), line.next_chunk, line.truncated, why);
        self.publish_shell(out, node, rsp);
    }

    /// The end of a dialog whose line never was in the gateway's queue.
    pub(super) fn refuse_shell(&self, out: &mut Vec<Output>, node: u32, id: String, why: Error) {
        self.publish_shell(out, node, payload::ShellRsp::failed(id, 0, false, why));
    }

    fn publish_shell(&self, out: &mut Vec<Output>, node: u32, rsp: payload::ShellRsp) {
        out.push(Output::Publish {
            topic: topics::node_shell_rsp(&self.prefix, node),
            payload: json(&rsp),
            retain: false,
        });
        out.push(Output::Event(Event::Shell { node, rsp }));
    }
}
