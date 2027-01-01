//! Pairing over the air: the window on `gateway/pairing`, and the node that joins in it.

use tower_host::mgmt::{MgmtReply, encode_mgmt};
use tower_protocol::mgmt::{MgmtOp, MgmtResult, Paired};
use tower_protocol::props::Class;

use super::mgmt::OpKind;
use super::rpc::RpcRef;
use super::{Engine, Event, Output, json, log};
use crate::api::request::{PAIRING_SLACK_S, PAIRING_WINDOW_DEFAULT_S, PAIRING_WINDOW_S};
use crate::api::{Error, ErrorCode};
use crate::payload::{self, PairingState};
use crate::topics;

/// The open window.
#[derive(Debug, Clone, Copy)]
pub(super) struct Window {
    /// The `PairingOpen` it is of. Only that request's outcome closes it: a `pairing_cancel` lets
    /// go of it before the dongle answers the cancelled request, whose answer must not close
    /// another window.
    pub(super) req: u16,
    /// The tick it ends at.
    until: u64,
    /// The registered node that asked to join in it (`GatewayEvent::JoinRefused`).
    pub(super) refused: Option<u32>,
}

impl Engine {
    /// Open a window of `window` seconds for the request `rpc`, which is answered when it ends.
    pub(super) fn open_pairing(
        &mut self,
        window: Option<u16>,
        rpc: Option<RpcRef>,
        out: &mut Vec<Output>,
    ) -> Result<(), Error> {
        let window = window.unwrap_or(PAIRING_WINDOW_DEFAULT_S);
        if !PAIRING_WINDOW_S.contains(&window) {
            let (least, most) = (PAIRING_WINDOW_S.start(), PAIRING_WINDOW_S.end());
            let why = format!("pairing_open: window is {least} to {most} seconds");
            return Err(Error::new(ErrorCode::BadArgument, why));
        }
        if self.pairing.is_some() {
            return Err(Error::new(ErrorCode::Busy, "a pairing window is already open"));
        }
        // A cancelled window stays open on the dongle until it takes the cancel and
        // answers the cancelled `PairingOpen`; a new one before that would be refused
        // `busy`, or open while the old answer is still on its way.
        if self
            .pending_mgmt
            .iter()
            .any(|p| matches!(p.op, OpKind::PairingOpen))
        {
            return Err(Error::new(
                ErrorCode::Busy,
                "the cancelled pairing window has not closed yet; try again",
            ));
        }
        // No key to mint: OTA pairing derives the link key on both ends (X25519).
        // The window shows as open once its request is queued (the dongle answers only
        // when it ends, or at once with a refusal, which closes it again).
        if let Some(req) = self.issue_delayed(
            out,
            OpKind::PairingOpen,
            MgmtOp::PairingOpen { window_s: window },
            rpc,
            u64::from(window) + PAIRING_SLACK_S,
        ) {
            self.pairing = Some(Window {
                req,
                until: self.tick + u64::from(window),
                refused: None,
            });
            self.publish_pairing(out, None);
        }
        Ok(())
    }

    /// A node joined (the `PairingOpen` answer, or a `late` one that arrived after this side gave
    /// up on the window): mirror it, log and publish it, refresh the registry. Returns the node's
    /// address as the RPC shows it.
    pub(super) fn on_paired(&mut self, j: Paired, late: bool, out: &mut Vec<Output>) -> String {
        // What it is, its first `NodeInfo` says.
        self.provisional_node(j.addr, "", Class::Sleeping);
        // A new key, and a counter that may have started over (a node that was reset).
        if let Some(i) = self.node_index(j.addr) {
            self.nodes[i].last_counter = None;
        }
        let hex = topics::node_hex(j.addr);
        let late = if late {
            " after the window's answer timed out: it is registered"
        } else {
            ""
        };
        log(out, format!("node {hex} paired{late}"));
        self.publish_pairing(out, Some(hex.clone()));
        self.list_nodes(out);
        hex
    }

    /// The answer to a `PairingOpen` that already timed out here (`late_pairing`). A `Paired`
    /// means the gateway registered a node after all (its window and commit ran past this side's
    /// slack): report it like a join, since dropping it would leave a registered node nobody was
    /// told about. Anything else (the window's expiry or a refusal) only confirms the timeout.
    pub(super) fn on_late_pairing(&mut self, reply: &MgmtReply, out: &mut Vec<Output>) {
        if reply.result != MgmtResult::Ok {
            return;
        }
        match reply.record::<Paired>() {
            Ok(j) => {
                let _ = self.on_paired(j, true, out);
            }
            Err(_) => log(
                out,
                "late pairing answer from the gateway did not decode: the list of nodes tells",
            ),
        }
    }

    /// The `PairingOpen` `req_id` ended unjoined (expired, refused, failed): back to `idle`, but
    /// only if its window is the one shown ([`Window::req`]); after a `pairing_cancel` it no
    /// longer is, and its answer must not close a window opened since.
    pub(super) fn end_pairing(&mut self, out: &mut Vec<Output>, req_id: u16) {
        if self.pairing.is_some_and(|w| w.req == req_id) {
            self.pairing = None;
            self.publish_pairing(out, None);
        }
    }

    /// The serial link dropped with a window open. Its answer will not come, and the gateway may have
    /// started over: for this side the window ends here. If it is still open there, the reconnect closes it
    /// ([`close_unknown_window`](Self::close_unknown_window)); who joined meanwhile is in the listing.
    pub(super) fn lose_window(&mut self, out: &mut Vec<Output>) {
        self.late_pairing = None;
        self.fail_mgmt(
            out,
            |p| matches!(p.op, OpKind::PairingOpen),
            &ErrorCode::GatewayOffline.into(),
        );
    }

    /// Close a window that the gateway may still have open and this side knows nothing of: one of a bridge
    /// that ran before, or of before the link dropped. Anybody could join in it unseen.
    pub(super) fn close_unknown_window(&mut self, out: &mut Vec<Output>) {
        self.issue(out, OpKind::PairingCancel, MgmtOp::PairingCancel, None);
    }

    /// Cancel the open window without waiting for the request slot, as the bridge ends with this. (Lost if
    /// the gateway has another request in its inbox; the next bridge closes it then.)
    pub(super) fn cancel_at_once(&mut self, out: &mut Vec<Output>) {
        if let Ok(frame) = encode_mgmt(self.seq, self.next_req, &MgmtOp::PairingCancel) {
            out.push(Output::SerialSend(frame));
        }
    }

    pub(super) fn publish_pairing(&self, out: &mut Vec<Output>, joined: Option<String>) {
        let p = payload::Pairing {
            state: match self.pairing {
                Some(_) => PairingState::Open,
                None => PairingState::Idle,
            },
            remaining: self.pairing.map(|w| w.until.saturating_sub(self.tick)),
            joined,
            refused: self.pairing.and_then(|w| w.refused).map(topics::node_hex),
        };
        out.push(Output::Publish {
            topic: topics::gateway_pairing(&self.prefix),
            payload: json(&p),
            retain: true,
        });
        out.push(Output::Event(Event::Pairing(p)));
    }
}
