//! Cable pairing from inside the gateway TUI: the same five-step flow as
//! `tower nodes add --port` (`client/pair_cable.rs`), reshaped for the bridge
//! process: the node's serial port is driven directly on a worker thread, while
//! the gateway-side steps (`node_add`, rollback `node_remove`) ride the engine's
//! own in-process RPC surface, the exact code path an MQTT client would hit.
//!
//! Wiring: the worker sends `FrontendCmd::Rpc` with `tui-cbl-*` ids into the
//! engine; the TUI event loop forwards the matching `Event::Rpc` responses back
//! over `rpc_rx`. Progress and the terminal outcome stream over `progress`.
//! The gateway's network parameters come from its startup `Describe` (settings
//! are boot-applied, so they cannot drift while the bridge runs).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;

use tower_protocol::FrameDecoder;
use tower_protocol::mgmt::{self, DeviceRole, MgmtOp, Provision};

use super::engine::{FrontendCmd, Input, NO_ANSWER, REBOOTED};
use super::payload::{RpcRequest, RpcResponse};
use super::topics;
use crate::client::{key_hex, mint_key};
use tower_host::mgmt::{DescribeOutcome, MgmtOutcome, describe, mgmt_roundtrip};
use tower_host::port::open_console;

/// The gateway's network parameters a provisioned node must be told.
#[derive(Clone, Copy)]
pub struct GwParams {
    pub addr: u32,
    pub band: u8,
    pub channel: u8,
}

/// Worker → TUI progress stream.
pub enum CableMsg {
    /// One human-readable step line for the modal.
    Progress(String),
    /// Paired: the node's address (the modal closes; the log records it).
    Done { addr: u32 },
    /// Terminal failure, shown in the modal until dismissed.
    Failed(String),
}

/// Distinct RPC ids across workers (a retry must never collide with a stale reply).
static RPC_NONCE: AtomicU64 = AtomicU64::new(0);

/// Spawn the cable-pairing worker for `node_port`. Detached: the thread owns its
/// channel ends and simply runs the flow to a terminal `Done`/`Failed` message.
pub fn spawn(
    node_port: String,
    gw: GwParams,
    input: Sender<Input>,
    rpc_rx: Receiver<RpcResponse>,
    progress: Sender<CableMsg>,
) {
    std::thread::Builder::new()
        .name("cable-pair".into())
        .spawn(move || {
            let outcome = run(&node_port, gw, &input, &rpc_rx, &progress);
            let _ = match outcome {
                Ok(addr) => progress.send(CableMsg::Done { addr }),
                Err(e) => progress.send(CableMsg::Failed(e)),
            };
        })
        .ok();
}

/// How long the engine may take to answer: longer than it waits for the dongle itself (8 s), so what
/// is reported is how the request ended, not that it had not yet.
const ANSWER_WITHIN: Duration = Duration::from_secs(12);

/// One engine RPC round-trip (send via the frontend surface, await the forwarded response).
fn rpc(
    input: &Sender<Input>,
    rpc_rx: &Receiver<RpcResponse>,
    op: &str,
    params: serde_json::Value,
) -> Result<RpcResponse, String> {
    let id = format!("tui-cbl-{}", RPC_NONCE.fetch_add(1, Ordering::Relaxed));
    input
        .send(Input::Frontend(FrontendCmd::Rpc(RpcRequest {
            id: id.clone(),
            op: op.into(),
            params,
        })))
        .map_err(|_| "engine gone".to_string())?;
    // Drain until OUR id answers (a stale reply from an abandoned worker is skipped).
    let deadline = std::time::Instant::now() + ANSWER_WITHIN;
    loop {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match rpc_rx.recv_timeout(remaining) {
            Ok(rsp) if rsp.id == id => return Ok(rsp),
            Ok(_stale) => continue,
            Err(_) => return Err(NO_ANSWER.into()),
        }
    }
}

fn run(
    node_port: &str,
    gw: GwParams,
    input: &Sender<Input>,
    rpc_rx: &Receiver<RpcResponse>,
    progress: &Sender<CableMsg>,
) -> Result<u32, String> {
    let say = |s: String| {
        let _ = progress.send(CableMsg::Progress(s));
    };
    // A channel off the plan would tune the node off-band: refuse it rather than provision it.
    if gw.channel > tower_protocol::mgmt::MAX_CHANNEL {
        return Err(format!(
            "the gateway reports channel {}, outside 0..={}; fix its `channel` setting",
            gw.channel,
            tower_protocol::mgmt::MAX_CHANNEL
        ));
    }

    // 1. Probe the node's port (role must be Node).
    say(format!("probing {node_port}…"));
    let mut sp = open_console(node_port, false).map_err(|e| format!("open {node_port}: {e}"))?;
    let mut dec = FrameDecoder::new();
    let node_info = match describe(&mut *sp, &mut dec, 0x7100, Duration::from_secs(4)) {
        DescribeOutcome::Info(info) => info,
        DescribeOutcome::Refused(code) => return Err(format!("role probe refused (code {code})")),
        // A node built from another checkout (its frames carry another schema tag): refuse
        // before provisioning anything.
        DescribeOutcome::Mismatch(m) => {
            return Err(format!("{}; {}", m.what(), m.remedy()));
        }
        DescribeOutcome::Timeout => {
            return Err("no answer; is this a TOWER node?".into());
        }
        DescribeOutcome::Failed(e) => {
            return Err(format!("serial link failed during the role probe: {e}"));
        }
    };
    if node_info.role != DeviceRole::Node {
        return Err(format!(
            "\"{}\" is a {:?}, not a node",
            node_info.firmware_name, node_info.role
        ));
    }
    let node_addr = node_info.addr;
    say(format!(
        "node {} (\"{}\"){}",
        topics::node_hex(node_addr),
        node_info.firmware_name,
        if node_info.provisioned {
            ": already provisioned, re-pairing"
        } else {
            ""
        }
    ));

    // 2. Mint the AES key (host CSPRNG, the only legitimate key source).
    let key = mint_key().map_err(|e| e.to_string())?;

    // 3. Register on the gateway FIRST (a node provisioned toward a gateway that
    //    doesn't know it would uplink into rejection).
    say("registering on the gateway…".into());
    let rsp = rpc(
        input,
        rpc_rx,
        "node_add",
        serde_json::json!({
            "addr": topics::node_hex(node_addr),
            "key": key_hex(&key),
            "name": "",
            "sleeping": true,
        }),
    )
    .and_then(|rsp| match rsp.ok {
        true => Ok(rsp),
        false => Err(rsp.error.unwrap_or_else(|| "gateway refused node_add".into())),
    })
    .map_err(|e| format!("{}: {e}", registering(&e)))?;

    // 4. Install the credentials on the node; it acks and reboots. A failure
    //    rolls the gateway registration back ([`undo`]).
    say("provisioning the node…".into());
    let outcome = mgmt_roundtrip(
        &mut *sp,
        &mut dec,
        0x7101,
        &MgmtOp::Provision(Provision {
            addr: None,
            gw_addr: gw.addr,
            key,
            band: gw.band,
            channel: gw.channel,
        }),
        Duration::from_secs(4),
    );
    match outcome {
        MgmtOutcome::Reply(r) if r.result == mgmt::MGMT_OK => Ok(node_addr),
        other => {
            let undone = undo(&rsp.data, || {
                let addr = serde_json::json!({ "addr": topics::node_hex(node_addr) });
                rpc(input, rpc_rx, "node_remove", addr).is_ok_and(|r| r.ok)
            });
            Err(format!("{}; {undone}", not_provisioned(&other)))
        }
    }
}

/// What failed when `node_add` did, by its `error` (which follows it). One never answered may have
/// been carried out all the same, and this side cannot tell: say what may be on the gateway.
pub fn registering(error: &str) -> &'static str {
    match error {
        NO_ANSWER | REBOOTED => {
            "registering the node on the gateway (which may have done it all the same: pair the node \
             again, or remove it there if it was new)"
        }
        _ => "registering the node on the gateway",
    }
}

/// After a node did not take its credentials: `remove` it from the gateway again, so no phantom
/// peer stays there. Not a node that was registered before (`replaced` in `added`, the answer to
/// `node_add`): removing it would take away its name and its place, and its key is gone either
/// way. Says what the gateway has now.
pub fn undo(added: &serde_json::Value, remove: impl FnOnce() -> bool) -> &'static str {
    if added.get("replaced").and_then(|v| v.as_bool()) == Some(true) {
        "the gateway already has the new key and the node may not: they do not talk until it is paired again"
    } else if remove() {
        "gateway registration rolled back"
    } else {
        "and the gateway did not take its registration back: remove the node there"
    }
}

/// Why a node was not provisioned.
pub fn not_provisioned(outcome: &MgmtOutcome) -> String {
    match outcome {
        MgmtOutcome::Reply(r) => format!(
            "node refused provisioning ({})",
            super::payload::mgmt_error_str(r.result).unwrap_or("unknown")
        ),
        MgmtOutcome::Timeout { .. } => "node did not ack provisioning".into(),
        MgmtOutcome::Failed(e) => format!("serial link to the node failed ({e})"),
    }
}

#[cfg(test)]
mod tests {
    use super::{MgmtOutcome, NO_ANSWER, not_provisioned, registering, undo};

    /// Only a node this pairing registered is removed again.
    #[test]
    fn a_node_that_was_there_before_stays() {
        let new = serde_json::json!({ "replaced": false });
        assert!(undo(&new, || true).contains("rolled back"));
        assert!(undo(&new, || false).contains("remove the node there"));
        let before = serde_json::json!({ "replaced": true });
        assert!(undo(&before, || panic!("not removed")).contains("paired again"));
    }

    /// A gateway that refused has nothing to clean up; one that never answered may have.
    #[test]
    fn an_unanswered_registration_may_have_happened() {
        assert!(registering(NO_ANSWER).contains("may have"));
        assert!(!registering("capacity exhausted").contains("may have"));
    }

    /// The user reads why, whatever went wrong.
    #[test]
    fn a_failed_pairing_says_why() {
        let lost = MgmtOutcome::Failed(std::io::Error::other("unplugged"));
        assert!(not_provisioned(&lost).contains("unplugged"));
    }
}
