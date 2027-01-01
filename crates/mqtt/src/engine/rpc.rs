//! The requests on `gateway/cmd` and of the front end in the process (the terminal screen, TOWER
//! Playground): what each asks of the dongle, and the answer to whoever asked.

use tower_protocol::mgmt::MgmtOp;
use tower_protocol::props::Class;

use super::mgmt::{NO_SUCH_ITEM, OpKind};
use super::nodes::nfc;
use super::{Engine, Event, Output, json, log};
use crate::api::request::RSSI_PERIOD_MAX_MS;
use crate::api::{Error, ErrorCode, NodeCredentials, Request, Response};
use crate::payload::RpcRequest;
use crate::topics;

/// Who asked, and so where the answer goes, with the id it names.
#[derive(Debug, Clone)]
pub(super) enum RpcRef {
    /// On `gateway/cmd`: answered on `gateway/rsp/{id}`.
    Mqtt(String),
    /// The front end in the process: answered as [`Event::Rpc`].
    Frontend(String),
}

impl Engine {
    /// A request off `gateway/cmd`.
    pub(super) fn on_rpc_message(&mut self, message: RpcRequest, out: &mut Vec<Output>) {
        let rpc = RpcRef::Mqtt(message.id);
        match Request::parse(&message.op, &message.params) {
            Ok(request) => self.on_rpc(request, rpc, out),
            Err(why) => self.answer(out, Some(&rpc), Err::<(), _>(why)),
        }
    }

    pub(super) fn on_rpc(&mut self, request: Request, rpc: RpcRef, out: &mut Vec<Output>) {
        if let Err(why) = self.run(request, rpc.clone(), out) {
            self.answer(out, Some(&rpc), Err::<(), _>(why));
        }
    }

    /// Ask the dongle; its answer is the request's. An error is one found here.
    fn run(&mut self, request: Request, rpc: RpcRef, out: &mut Vec<Output>) -> Result<(), Error> {
        let rpc = Some(rpc);
        let (kind, op) = match &request {
            Request::Describe => (OpKind::Describe, MgmtOp::Describe),
            Request::Reboot => {
                // A hardware reset through the port's modem lines (on the Radio Dongle they drive
                // the chip's reset, as `tower reset` does), so it also reboots a wedged gateway.
                // Its next `Hello`, a new session, runs the usual reboot resync.
                if !self.serial_up {
                    return Err(ErrorCode::GatewayOffline.into());
                }
                log(out, "rebooting the gateway (reset line)");
                out.push(Output::SerialReset);
                self.answer(out, rpc.as_ref(), Ok(()));
                return Ok(());
            }
            Request::RssiConfig { period_ms } => {
                if *period_ms > RSSI_PERIOD_MAX_MS {
                    let why = format!("rssi_config: period_ms is at most {RSSI_PERIOD_MAX_MS}");
                    return Err(Error::new(ErrorCode::BadArgument, why));
                }
                let op = MgmtOp::RssiConfig {
                    period_ms: *period_ms,
                };
                (OpKind::RssiConfig, op)
            }
            Request::NodeList => (OpKind::NodeList, MgmtOp::NodeList),
            Request::NodeAdd(node) => return self.add_node(node, rpc, out),
            Request::NodeRename { addr, name } => return self.rename_node(addr, name, rpc, out),
            Request::NodeRemove { addr } => {
                let addr = self.node_named(addr)?;
                (OpKind::NodeRemove { addr }, MgmtOp::NodeRemove { addr })
            }
            Request::NodeKeyReveal { addr } => {
                let addr = self.node_named(addr)?;
                (OpKind::NodeKeyReveal, MgmtOp::NodeKeyReveal { addr })
            }
            Request::NodeKeyRenew { addr } => {
                let addr = self.node_named(addr)?;
                (OpKind::NodeKeyRenew { addr }, MgmtOp::NodeKeyRenew { addr })
            }
            Request::PairingOpen { window } => return self.open_pairing(*window, rpc, out),
            Request::PairingCancel => {
                self.pairing = None;
                self.publish_pairing(out, None);
                (OpKind::PairingCancel, MgmtOp::PairingCancel)
            }
            Request::QueueList { addr } => {
                // One that names no node is an error, not "all".
                let node_addr = addr.as_deref().map(|addr| self.node_named(addr)).transpose()?;
                (OpKind::QueueList, MgmtOp::QueueList { node_addr })
            }
            Request::QueueDrop { addr, r#ref: item } => {
                let node = self.node_named(addr)?;
                let i = self.node_index(node).ok_or(ErrorCode::UnknownNode)?;
                let item = item.map(std::num::NonZero::get);
                let known = |item| {
                    self.nodes[i]
                        .queue_entries()
                        .iter()
                        .any(|q| q.r#ref == Some(item))
                };
                if !self.serial_up && item.is_some_and(|item| !known(item)) {
                    return Err(Error::new(ErrorCode::NotFound, NO_SUCH_ITEM));
                }
                // Prune the mirror now (the device answer confirms; a NotFound still
                // clears our side, which matches "it isn't queued anymore"). Without a
                // ref the device drops the node's WHOLE queue, so the mirror drops every
                // undelivered entry too, with what waits here and what is on its way there: no
                // phantoms. Delivered entries are no longer on the device; they stay, awaiting the
                // node's reply.
                self.drop_shell(out, node, item);
                self.take_back(out, i, item, |_| true, &ErrorCode::Dequeued.into());
                if item.is_none() {
                    self.nodes[i].queue.describe_asked = false;
                }
                if !self.serial_up {
                    // The reconnect's listing drops what the gateway still holds of it.
                    self.answer(out, rpc.as_ref(), Ok(()));
                    return Ok(());
                }
                let op = MgmtOp::QueueDrop {
                    node_addr: node,
                    item,
                };
                (OpKind::QueueDrop { node, item }, op)
            }
        };
        self.issue(out, kind, op, rpc);
        Ok(())
    }

    /// Cable pairing: the client provisioned the node on its own serial port and registers it here,
    /// with a freshly minted key (both floors 0). A key moved from another gateway (a `node_key_reveal`
    /// there) must bring that answer's `tx_floor` / `rx_floor` along, or this gateway may repeat the
    /// key's old nonces.
    fn add_node(
        &mut self,
        node: &NodeCredentials,
        rpc: Option<RpcRef>,
        out: &mut Vec<Output>,
    ) -> Result<(), Error> {
        let addr = topics::parse_node_hex(&node.addr).ok_or_else(|| {
            let why = "node_add: addr is the node's radio address (0xHHHHHHHH)";
            Error::new(ErrorCode::BadArgument, why)
        })?;
        let known = self.node_index(addr).map(|i| &self.nodes[i]);
        let replaced = known.is_some();
        let mut name = nfc(node.name.as_deref().unwrap_or_default());
        if name.is_empty()
            && let Some(known) = known
        {
            // Paired again without a word about the name: it keeps the one it has.
            name = known.entry.name.clone();
        }
        if !name.is_empty() {
            self.check_name(&name, addr)?;
        }
        let class = node.class.map_or(Class::Sleeping, Class::from);
        let op = MgmtOp::NodeAdd {
            addr,
            key: node.key.0,
            name: &name,
            class,
            tx_floor: node.tx_floor,
            rx_floor: node.rx_floor,
        };
        let kind = OpKind::NodeAdd {
            addr,
            name: name.clone(),
            class,
            replaced,
        };
        self.issue(out, kind, op, rpc);
        Ok(())
    }

    fn rename_node(
        &mut self,
        addr: &str,
        name: &str,
        rpc: Option<RpcRef>,
        out: &mut Vec<Output>,
    ) -> Result<(), Error> {
        // Only a mirrored node: `check_name` needs the other names to refuse a duplicate.
        // Before the startup listing lands, every node is unknown here.
        let addr = self.node_named(addr)?;
        let i = self.node_index(addr).ok_or(ErrorCode::UnknownNode)?;
        let name = nfc(name);
        self.check_name(&name, addr)?;
        let op = MgmtOp::NodeUpdate {
            addr,
            name: Some(&name),
            class: None,
            table: None,
        };
        // Mirror the name now: the node's next `NodeInfo` may land before the gateway
        // answers, and an unnamed mirror would auto-name it over the operator's choice.
        // Only a queued rename, though: one refused up front never reaches the dongle.
        if self.issue(out, OpKind::NodeUpdate { addr }, op, rpc).is_some() {
            self.nodes[i].entry.name = name;
        }
        Ok(())
    }

    /// Answer a request, if there is one (the engine has requests of its own): where the answer goes is
    /// carried since it came in. (It used to key off a `tui-` id prefix, so any MQTT client could steer
    /// responses into the TUI or the cable-pairing worker, e.g. answer its predictable `tui-cbl-N`
    /// itself.)
    pub(super) fn answer<T: serde::Serialize>(
        &self,
        out: &mut Vec<Output>,
        rpc: Option<&RpcRef>,
        outcome: Result<T, Error>,
    ) {
        let Some(rpc) = rpc else { return };
        let outcome = outcome.map(|result| serde_json::to_value(result).unwrap_or_default());
        out.push(match rpc {
            RpcRef::Frontend(id) => Output::Event(Event::Rpc(Response::new(id.clone(), outcome))),
            RpcRef::Mqtt(id) => Output::Publish {
                topic: topics::gateway_rsp(&self.prefix, id),
                payload: json(&Response::new(id.clone(), outcome)),
                retain: false,
            },
        });
    }
}
