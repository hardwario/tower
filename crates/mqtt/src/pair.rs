//! Cable pairing: a node on a USB cable gets its credentials from here, and the gateway learns of it
//! first. One flow for every front end (`tower nodes add --cable`, the gateway's screen, TOWER
//! Playground); what differs is how the gateway is asked ([`Registrar`]).
//!
//! 1. ask the board on the port who it is (it must be a node),
//! 2. learn the gateway's network (`describe`),
//! 3. **mint the AES key here** (the computer has the only cryptographic random generator),
//! 4. register the node on the gateway (`node_add`),
//! 5. install the credentials on the node (`Provision` over its serial port: a typed frame, never a
//!    shell line, so the key stays out of history and logs); the node acknowledges and restarts with
//!    its new identity.
//!
//! Steps 1 to 3 change nothing. When step 5 fails, the registration of step 4 is taken back, so that no
//! phantom peer is left behind; a node that was registered before stays, and the error says that its key
//! changed ([`Left`]).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use serde::de::DeserializeOwned;
use serde_json::Value;
use tower_host::link::Link;
use tower_host::mgmt::{MgmtOutcome, mgmt_roundtrip};
use tower_host::port::{OpenError, READ_TIMEOUT};
use tower_host::term::sanitize_line;
use tower_protocol::FrameDecoder;
use tower_protocol::mgmt::{DeviceRole, MAX_CHANNEL, MgmtOp, MgmtResult, Provision};

use crate::api::answer::{Added, Network};
use crate::api::request::ANSWER_WITHIN;
use crate::api::{Error, ErrorCode, NodeCredentials, NodeKey, Request, Response};
use crate::engine::{FrontendCmd, Input};
use crate::probe::{Refusal, Wanted, probe};
use crate::topics;

/// The gateway a node is paired with, however it is reached.
pub trait Registrar {
    /// The result of `request`, or why there is none.
    fn ask(&mut self, request: Request) -> Result<Value, Error>;
}

/// How far a pairing has come. Its `Display` is the line to show.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Probing {
        port: String,
    },
    /// The node that answered.
    Found {
        addr: u32,
        firmware: String,
        /// It has a gateway already: it gets a new key, and this gateway.
        paired: bool,
    },
    Registering,
    Provisioning,
}

impl std::fmt::Display for Step {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Probing { port } => write!(f, "asking the board on {port} who it is…"),
            Self::Found {
                addr,
                firmware,
                paired,
            } => write!(
                f,
                "node {} (\"{}\"){}",
                topics::node_hex(*addr),
                sanitize_line(firmware),
                if *paired {
                    ": paired already, pairing again"
                } else {
                    ""
                }
            ),
            Self::Registering => f.write_str("registering it on the gateway…"),
            Self::Provisioning => f.write_str("giving the node its key…"),
        }
    }
}

/// A node that was paired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Paired {
    pub addr: u32,
    /// The gateway it belongs to now.
    pub gateway: u32,
}

/// Why a node was not paired.
#[derive(Debug, thiserror::Error)]
pub enum PairError {
    #[error(transparent)]
    Port(#[from] OpenError),
    /// What is on the port is not a node, or does not say.
    #[error(transparent)]
    Refused(#[from] Refusal),
    /// The gateway names a network that no node can be given.
    #[error("the gateway's network: {0}")]
    Network(String),
    /// The gateway did not do its part.
    #[error("{doing}: {error}")]
    Gateway { doing: &'static str, error: Error },
    /// This computer has no random numbers for a key.
    #[error("{0}")]
    Key(String),
    /// The node did not take its credentials.
    #[error("{why}; {left}")]
    NotProvisioned { why: String, left: Left },
}

/// What the gateway has after a node did not take its credentials.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// Nothing: the registration was taken back.
    Nothing,
    /// A registration of a node that knows nothing of it.
    Registered,
    /// The node with its new key, which was registered before. It is not removed: that would take away
    /// its name and its place, and its old key is gone either way.
    NewKey,
}

impl std::fmt::Display for Left {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Nothing => "the gateway took its registration back",
            Self::Registered => "and the gateway did not take its registration back: remove the node there",
            Self::NewKey => {
                "the gateway already has the new key and the node may not: they do not talk until it is \
                 paired again"
            }
        })
    }
}

/// Pair the node on the serial port `port`, as `name` if one is given (a node that had one keeps it, and
/// the bridge names a new one).
pub fn by_cable(
    port: &str,
    name: Option<&str>,
    gateway: &mut impl Registrar,
    mut progress: impl FnMut(Step),
) -> Result<Paired, PairError> {
    progress(Step::Probing { port: port.into() });
    let link = Link::open(port, false, READ_TIMEOUT)?;
    over(link, name, gateway, progress)
}

fn over(
    mut link: Link,
    name: Option<&str>,
    gateway: &mut impl Registrar,
    mut progress: impl FnMut(Step),
) -> Result<Paired, PairError> {
    let mut dec = FrameDecoder::new();
    let node = probe(&mut link, &mut dec, Wanted::Node)?;
    progress(Step::Found {
        addr: node.addr,
        firmware: node.firmware_name,
        paired: matches!(node.role, DeviceRole::Node { gw_addr: Some(_) }),
    });

    let network: Network = ask(gateway, "asking the gateway for its network", Request::Describe)?;
    let credentials = credentials(&network)?;
    let key = NodeKey::mint().map_err(PairError::Key)?;

    // The gateway first: a node that is sent to a gateway which does not know it is only rejected there.
    progress(Step::Registering);
    let add = Request::NodeAdd(NodeCredentials {
        addr: topics::node_hex(node.addr),
        key,
        name: name.map(Into::into),
        class: None, // the node says it itself
        tx_floor: 0,
        rx_floor: 0,
    });
    let added: Added = gateway
        .ask(add)
        .and_then(read)
        .map_err(|error| PairError::Gateway {
            doing: registering(error.code),
            error,
        })?;

    progress(Step::Provisioning);
    let provision = MgmtOp::Provision(Provision {
        key: key.0,
        ..credentials
    });
    let outcome = mgmt_roundtrip(&mut link, &mut dec, 0x7101, &provision, Duration::from_secs(4));
    let why = match outcome {
        MgmtOutcome::Reply(r) if r.result == MgmtResult::Ok => {
            return Ok(Paired {
                addr: node.addr,
                gateway: credentials.gw_addr,
            });
        }
        MgmtOutcome::Reply(r) => format!("the node refused its key ({})", r.result),
        MgmtOutcome::Timeout { .. } => "the node did not confirm its key".into(),
        MgmtOutcome::Failed(e) => format!("the serial link to the node failed ({e})"),
    };
    let left = if added.replaced {
        Left::NewKey
    } else {
        let addr = topics::node_hex(node.addr);
        match gateway.ask(Request::NodeRemove { addr }) {
            Ok(_) => Left::Nothing,
            Err(_) => Left::Registered,
        }
    };
    Err(PairError::NotProvisioned { why, left })
}

fn ask<T: DeserializeOwned>(
    gateway: &mut impl Registrar,
    doing: &'static str,
    request: Request,
) -> Result<T, PairError> {
    gateway
        .ask(request)
        .and_then(read)
        .map_err(|error| PairError::Gateway { doing, error })
}

fn read<T: DeserializeOwned>(result: Value) -> Result<T, Error> {
    Response::new(String::new(), Ok(result)).into_result()
}

/// What a node of the gateway's `network` is given (its key comes later). Nothing is guessed: on a wrong
/// band or channel it could never reach the gateway, and a guessed EU 868 would transmit out of band in
/// the US.
fn credentials(network: &Network) -> Result<Provision, PairError> {
    let wrong = |why: String| PairError::Network(why);
    let gw_addr = topics::parse_node_hex(&network.addr)
        .ok_or_else(|| wrong(format!("no such address: {}", sanitize_line(&network.addr))))?;
    let band = network
        .band()
        .ok_or_else(|| wrong(format!("no such band: {}", sanitize_line(&network.band))))?;
    // A channel off the plan would tune the node off-band (the dongle once reported a stored
    // record of another app as channel 104).
    if network.channel > MAX_CHANNEL {
        return Err(wrong(format!(
            "channel {} is outside 0..={MAX_CHANNEL}; correct the gateway's `channel` setting",
            network.channel
        )));
    }
    Ok(Provision {
        addr: None,
        gw_addr,
        key: [0; 16],
        band,
        channel: network.channel,
    })
}

/// What failed when `node_add` did. One that was never answered may have been carried out all the same,
/// and this side cannot tell: say what may be on the gateway.
fn registering(code: ErrorCode) -> &'static str {
    match code {
        ErrorCode::NoAnswer | ErrorCode::GatewayRestarted => {
            "registering the node on the gateway (which may have done it all the same: pair the node \
             again, or remove it there if it was new)"
        }
        _ => "registering the node on the gateway",
    }
}

// ---- in the bridge's own process ----------------------------------------------------

/// How the `id` of every request of a pairing in this process begins: the front end hands the answers
/// with such an id ([`Event::Rpc`](crate::engine::Event::Rpc)) to the worker.
pub const RPC_ID: &str = "cable-";

/// Distinct ids across workers (a retry must never collide with a stale reply).
static RPC_NONCE: AtomicU64 = AtomicU64::new(0);

/// The bridge in this process, asked through its front end's channel: the exact code path of an MQTT
/// client's request.
pub struct InProcess {
    pub frontend: Sender<Input>,
    pub answers: Receiver<Response>,
}

impl Registrar for InProcess {
    fn ask(&mut self, request: Request) -> Result<Value, Error> {
        let id = format!("{RPC_ID}{}", RPC_NONCE.fetch_add(1, Ordering::Relaxed));
        let command = FrontendCmd::Rpc {
            id: id.clone(),
            request,
        };
        let gone = |_| Error::new(ErrorCode::NoAnswer, "the bridge has ended");
        self.frontend.send(Input::Frontend(command)).map_err(gone)?;
        // Until OUR id answers (a stale reply to an abandoned worker is skipped).
        let deadline = Instant::now() + ANSWER_WITHIN;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.answers.recv_timeout(left) {
                Ok(answer) if answer.id == id => return answer.into_result(),
                Ok(_) => {}
                Err(_) => return Err(ErrorCode::NoAnswer.into()),
            }
        }
    }
}

/// What a pairing in the background reports: its steps, then its end.
#[derive(Debug)]
pub enum Progress {
    Step(Step),
    Ended(Result<Paired, PairError>),
}

/// [`by_cable`] on a thread of its own, for a front end that has a screen to draw meanwhile.
pub fn in_background(
    port: String,
    mut gateway: InProcess,
    progress: Sender<Progress>,
) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("cable-pair".into())
        .spawn(move || {
            let ended = by_cable(&port, None, &mut gateway, |step| {
                let _ = progress.send(Progress::Step(step));
            });
            let _ = progress.send(Progress::Ended(ended));
        })
        .map(drop)
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tower_host::mock::MockPort;
    use tower_protocol::mgmt::{Band, DeviceInfo};
    use tower_protocol::msg::MgmtResponse;
    use tower_protocol::{MAX_WIRE, MsgType, encode_frame};

    use super::*;

    /// A gateway that answers from a list, and what it was asked.
    struct Gateway {
        network: Value,
        added: Result<Value, Error>,
        removed: Result<Value, Error>,
        asked: Vec<Request>,
    }

    impl Gateway {
        fn new() -> Self {
            Self {
                network: json!({ "addr": "0x0000cafe", "band": "us915", "channel": 2 }),
                added: Ok(json!({ "replaced": false })),
                removed: Ok(Value::Null),
                asked: Vec::new(),
            }
        }

        fn ops(&self) -> Vec<String> {
            self.asked.iter().map(|r| r.parts().0).collect()
        }
    }

    impl Registrar for Gateway {
        fn ask(&mut self, request: Request) -> Result<Value, Error> {
            self.asked.push(request.clone());
            match request {
                Request::Describe => Ok(self.network.clone()),
                Request::NodeAdd(_) => self.added.clone(),
                Request::NodeRemove { .. } => self.removed.clone(),
                other => panic!("{other:?}"),
            }
        }
    }

    fn answer(req_id: u16, end: MgmtResult, data: &[u8]) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let response = MgmtResponse {
            req_id,
            chunk: 0,
            end: Some(end),
            data,
        };
        let n = encode_frame(MsgType::MgmtResponse, 0, &response, &mut buf).unwrap();
        buf[..n].to_vec()
    }

    /// A node on the cable that says who it is and answers `Provision` with `provisioned`.
    fn node(provisioned: MgmtResult) -> Link {
        let info = DeviceInfo {
            role: DeviceRole::Node { gw_addr: None },
            addr: 0xAB12,
            band: Band::Eu868,
            channel: 0,
            firmware_name: "radio_button",
            firmware_version: "v1.2.0",
        };
        let info = answer(0x7000, MgmtResult::Ok, &postcard::to_stdvec(&info).unwrap());
        // A byte a read: the answer to one question must not be read with that to the one before.
        let port = MockPort::new([info, answer(0x7101, provisioned, &[])].concat()).in_chunks(1);
        Link::mock("/dev/ttyTEST", port)
    }

    #[test]
    fn a_node_is_registered_and_then_given_its_key() {
        let mut gateway = Gateway::new();
        let mut steps = Vec::new();
        let paired = over(node(MgmtResult::Ok), Some("hall"), &mut gateway, |s| {
            steps.push(s)
        });
        let expected = Paired {
            addr: 0xAB12,
            gateway: 0xCAFE,
        };
        assert_eq!(paired.unwrap(), expected);
        assert_eq!(gateway.ops(), ["describe", "node_add"]);
        let Request::NodeAdd(added) = &gateway.asked[1] else {
            panic!("{:?}", gateway.asked);
        };
        assert_eq!(
            (added.addr.as_str(), added.name.as_deref()),
            ("0x0000ab12", Some("hall"))
        );
        assert_ne!(added.key, NodeKey([0; 16]));
        assert_eq!(steps.len(), 3);
        assert_eq!(steps[0].to_string(), "node 0x0000ab12 (\"radio_button\")");
    }

    /// Only a node this pairing registered is removed again.
    #[test]
    fn a_node_that_was_there_before_stays() {
        let left = |gateway: &mut Gateway| match over(node(MgmtResult::Storage), None, gateway, |_| {}) {
            Err(PairError::NotProvisioned { left, .. }) => left,
            other => panic!("{other:?}"),
        };
        let mut new = Gateway::new();
        assert_eq!(left(&mut new), Left::Nothing);
        assert_eq!(new.ops().last().unwrap(), "node_remove");

        let mut deaf = Gateway::new();
        deaf.removed = Err(ErrorCode::NoAnswer.into());
        assert_eq!(left(&mut deaf), Left::Registered);

        let mut before = Gateway::new();
        before.added = Ok(json!({ "replaced": true }));
        assert_eq!(left(&mut before), Left::NewKey);
        assert_eq!(before.ops().last().unwrap(), "node_add", "not removed");
    }

    /// A gateway that refused has nothing to clean up; one that never answered may have.
    #[test]
    fn an_unanswered_registration_may_have_happened() {
        let error = |code: ErrorCode| {
            let mut gateway = Gateway::new();
            gateway.added = Err(code.into());
            over(node(MgmtResult::Ok), None, &mut gateway, |_| {})
                .unwrap_err()
                .to_string()
        };
        assert!(error(ErrorCode::NoAnswer).contains("may have"));
        assert!(!error(ErrorCode::Full).contains("may have"));
    }

    #[test]
    fn a_node_is_given_no_network_that_cannot_be() {
        for (network, what) in [
            (
                json!({ "addr": "0x0000cafe", "band": "eu868", "channel": 104 }),
                "channel 104",
            ),
            (
                json!({ "addr": "0x0000cafe", "band": "us433", "channel": 0 }),
                "us433",
            ),
            (json!({ "addr": "gw", "band": "eu868", "channel": 0 }), "gw"),
            (json!({ "addr": "0x0000cafe", "channel": 0 }), "band"),
        ] {
            let mut gateway = Gateway::new();
            gateway.network = network;
            let error = over(node(MgmtResult::Ok), None, &mut gateway, |_| {}).unwrap_err();
            assert!(error.to_string().contains(what), "{error}");
            assert_eq!(gateway.ops(), ["describe"], "nothing registered");
        }
    }

    /// The user reads why, whatever went wrong: a port that another program holds too.
    #[test]
    fn a_port_that_does_not_open_says_why() {
        let port = "/dev/tower-no-such-port";
        let error = by_cable(port, None, &mut Gateway::new(), |_| {}).unwrap_err();
        let PairError::Port(open) = &error else {
            panic!("{error:?}");
        };
        assert!(!open.reason.is_empty());
        assert!(
            error.to_string().contains(port) && error.to_string().contains(&open.reason),
            "{error}"
        );
    }
}
