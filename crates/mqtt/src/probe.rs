//! Who is on a port: the role probe (`Describe`; see `tower_host::mgmt`), which the bridge asks before it
//! drives a dongle and cable pairing before it gives a node a key.

use std::time::Duration;

use tower_host::link::Link;
use tower_host::mgmt::{AnswerError, DescribeOutcome, DeviceInfoOwned, describe};
use tower_host::session::Mismatch;
use tower_host::term::sanitize_line;
use tower_protocol::FrameDecoder;
use tower_protocol::mgmt::{DeviceRole, MgmtResult};

/// The role that was looked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    Gateway,
    Node,
}

/// What is on the port is not the board that was looked for, or does not say. The CLI maps each
/// to its documented exit code.
#[derive(Debug)]
pub enum Refusal {
    /// It is the other kind of board.
    WrongFirmware {
        port: String,
        firmware: String,
        wanted: Wanted,
    },
    /// It answered the management channel but declined the probe.
    ProbeRefused { port: String, result: MgmtResult },
    /// Its answer to the probe did not come whole.
    ProbeUnreadable { port: String, error: AnswerError },
    /// Its frames carry another schema tag: it was built from another checkout.
    ProtocolMismatch { port: String, mismatch: Mismatch },
    /// No answer to the probe (twice).
    DeviceTimeout { port: String },
    /// The serial link failed during the probe (a dead link, not a mute device).
    LinkFailed { port: String, error: std::io::Error },
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongFirmware {
                port,
                firmware,
                wanted,
            } => {
                let firmware = sanitize_line(firmware);
                match wanted {
                    Wanted::Gateway => write!(
                        f,
                        "{port} runs \"{firmware}\", the firmware of a node, not a gateway's; flash \
                         radio_gateway first"
                    ),
                    Wanted::Node => write!(f, "{port} runs \"{firmware}\", a gateway, not a node"),
                }
            }
            Self::ProbeRefused { port, result } => {
                write!(f, "{port}: device refused the role probe ({result})")
            }
            Self::ProbeUnreadable { port, error } => {
                write!(f, "{port}: the role probe: {error}")
            }
            Self::ProtocolMismatch { port, mismatch } => {
                write!(f, "{port}: {}; {}", mismatch.what(), mismatch.remedy())
            }
            Self::DeviceTimeout { port } => {
                write!(
                    f,
                    "{port}: no answer; is this a TOWER board with its firmware running?"
                )
            }
            Self::LinkFailed { port, error } => {
                write!(f, "{port}: serial link failed during the role probe: {error}")
            }
        }
    }
}

impl std::error::Error for Refusal {}

impl Refusal {
    /// The port it is about.
    pub fn port(&self) -> &str {
        match self {
            Self::WrongFirmware { port, .. }
            | Self::ProbeRefused { port, .. }
            | Self::ProbeUnreadable { port, .. }
            | Self::ProtocolMismatch { port, .. }
            | Self::DeviceTimeout { port }
            | Self::LinkFailed { port, .. } => port,
        }
    }
}

/// The terminal decision from one `Describe` role probe, factored out of [`probe`] so the
/// role gate is unit-testable without a serial port (the port open + boot-window retry loop
/// stays with the callers). `Retry` = an inconclusive (mute) probe: the caller tries once more
/// before giving up as a timeout.
enum GateDecision {
    Accept(DeviceInfoOwned),
    Reject(Refusal),
    Retry,
}

/// Map one `Describe` outcome onto the decision: another role than `wanted` or a
/// refused probe is the wrong firmware, a lockstep mismatch (the device's frames carry another
/// schema tag) a protocol mismatch, and a mute probe is retryable.
fn gate_describe(port: &str, wanted: Wanted, outcome: DescribeOutcome) -> GateDecision {
    let port = port.to_string();
    match outcome {
        DescribeOutcome::Info(info) => match (wanted, &info.role) {
            (Wanted::Gateway, DeviceRole::Gateway { .. }) | (Wanted::Node, DeviceRole::Node { .. }) => {
                GateDecision::Accept(info)
            }
            _ => GateDecision::Reject(Refusal::WrongFirmware {
                port,
                firmware: info.firmware_name,
                wanted,
            }),
        },
        DescribeOutcome::Refused(result) => GateDecision::Reject(Refusal::ProbeRefused { port, result }),
        DescribeOutcome::Unreadable(error) => GateDecision::Reject(Refusal::ProbeUnreadable { port, error }),
        DescribeOutcome::Mismatch(mismatch) => {
            GateDecision::Reject(Refusal::ProtocolMismatch { port, mismatch })
        }
        DescribeOutcome::Timeout => GateDecision::Retry,
        // A dead link isn't a mute device: retrying the same broken handle can't help, and
        // reporting "no answer" would send the operator chasing the firmware.
        DescribeOutcome::Failed(error) => GateDecision::Reject(Refusal::LinkFailed { port, error }),
    }
}

/// Ask the board on `link` who it is: a board of the role `wanted`, or the refusal. Twice at the most,
/// as the first question can land in a boot burst or in a compaction of the storage.
pub(crate) fn probe(
    link: &mut Link,
    dec: &mut FrameDecoder,
    wanted: Wanted,
) -> Result<DeviceInfoOwned, Refusal> {
    let port = link.port().to_string();
    for req_id in [0x7000, 0x7001] {
        let outcome = describe(link, dec, req_id, Duration::from_secs(4));
        match gate_describe(&port, wanted, outcome) {
            GateDecision::Accept(info) => return Ok(info),
            GateDecision::Reject(refusal) => return Err(refusal),
            GateDecision::Retry => {}
        }
    }
    Err(Refusal::DeviceTimeout { port })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_host::mock::MockPort;
    use tower_protocol::mgmt::{Band, DeviceInfo};
    use tower_protocol::msg::{Hello, MgmtResponse};
    use tower_protocol::{CONSOLE_TAG, MAX_WIRE, MsgType, encode_frame_with_tag};

    /// The schema tag of a device built from another checkout.
    const FOREIGN: u16 = CONSOLE_TAG ^ 0x8000;

    const GATEWAY: DeviceRole = DeviceRole::Gateway {
        capacity: 32,
        nodes: 0,
    };
    const NODE: DeviceRole = DeviceRole::Node {
        gw_addr: Some(0xAB12),
    };

    /// A postcard `DeviceInfo` record for the given role (the `Describe` reply body).
    fn device_info(role: DeviceRole) -> Vec<u8> {
        postcard::to_stdvec(&DeviceInfo {
            role,
            addr: 0xAB12,
            band: Band::Eu868,
            channel: 0,
            firmware_name: "radio_button",
            firmware_version: "v0.1.0",
        })
        .unwrap()
    }

    /// A single-chunk `MgmtResponse` wire frame answering `req_id`, carrying schema `tag`.
    fn mgmt_response_tagged(tag: u16, req_id: u16, result: MgmtResult, data: &[u8]) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame_with_tag(
            tag,
            MsgType::MgmtResponse,
            0,
            &MgmtResponse {
                req_id,
                chunk: 0,
                end: Some(result),
                data,
            },
            &mut buf,
        )
        .unwrap();
        buf[..n].to_vec()
    }

    /// [`mgmt_response_tagged`] with this build's tag.
    fn mgmt_response(req_id: u16, result: MgmtResult, data: &[u8]) -> Vec<u8> {
        mgmt_response_tagged(CONSOLE_TAG, req_id, result, data)
    }

    /// A boot `Hello` carrying schema `tag`.
    fn hello_frame(tag: u16) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame_with_tag(
            tag,
            MsgType::Hello,
            0,
            &Hello {
                firmware_name: "radio_gateway",
                firmware_version: "v0.1.0",
                session_id: 1,
            },
            &mut buf,
        )
        .unwrap();
        buf[..n].to_vec()
    }

    /// Run the real `describe()` role probe over a port scripted with a Hello (which the
    /// probe only lockstep-checks) followed by a `Describe` reply, then classify it through
    /// the gate.
    fn gate_scripted(result: MgmtResult, data: &[u8]) -> GateDecision {
        let mut m = MockPort::default();
        m.feed(hello_frame(CONSOLE_TAG));
        m.feed(mgmt_response(0x7000, result, data));
        let mut dec = FrameDecoder::new();
        let outcome = describe(&mut m, &mut dec, 0x7000, Duration::from_millis(300));
        gate_describe("/dev/ttyTEST", Wanted::Gateway, outcome)
    }

    #[test]
    fn wrong_role_node_is_the_wrong_firmware() {
        // The role-gate contract: a dongle running node firmware answers the probe honestly
        // with role Node, and the gate refuses it as the wrong firmware (the CLI's 126,
        // distinct from 124/125 so a script can say "flash the gateway firmware", not "check
        // the cable"), naming what it runs.
        match gate_scripted(MgmtResult::Ok, &device_info(NODE)) {
            GateDecision::Reject(r @ Refusal::WrongFirmware { .. }) => assert_eq!(
                r.to_string(),
                "/dev/ttyTEST runs \"radio_button\", the firmware of a node, not a gateway's; \
                 flash radio_gateway first"
            ),
            _ => panic!("a node-role device must be refused"),
        }
    }

    #[test]
    fn an_unreadable_answer_is_refused_as_such() {
        // An OK answer without its `DeviceInfo`: neither a gateway nor "the wrong firmware".
        match gate_scripted(MgmtResult::Ok, &[]) {
            GateDecision::Reject(Refusal::ProbeUnreadable { .. }) => {}
            _ => panic!("an answer that cannot be read must be refused"),
        }
    }

    #[test]
    fn refused_probe_is_refused() {
        // The device answered the management channel but declined the op (a wrong/older role
        // returns a non-OK result, no DeviceInfo record): still the wrong firmware (126).
        match gate_scripted(MgmtResult::Unsupported, &[]) {
            GateDecision::Reject(Refusal::ProbeRefused { result, .. }) => {
                assert_eq!(result, MgmtResult::Unsupported);
            }
            _ => panic!("a refused role probe must be rejected"),
        }
    }

    #[test]
    fn gateway_role_is_accepted() {
        match gate_scripted(MgmtResult::Ok, &device_info(GATEWAY)) {
            GateDecision::Accept(info) => {
                assert_eq!(info.role, GATEWAY);
                assert_eq!(info.addr, 0xAB12);
            }
            _ => panic!("a gateway must be accepted"),
        }
    }

    /// The other way round for cable pairing: a gateway on the port is no node to pair.
    #[test]
    fn a_node_is_wanted_for_pairing() {
        let on_the_port = |role| {
            let info: DeviceInfoOwned = postcard::from_bytes::<DeviceInfo>(&device_info(role))
                .unwrap()
                .into();
            gate_describe("/dev/ttyTEST", Wanted::Node, DescribeOutcome::Info(info))
        };
        assert!(matches!(on_the_port(NODE), GateDecision::Accept(_)));
        let GateDecision::Reject(refusal) = on_the_port(GATEWAY) else {
            panic!("a gateway must be refused");
        };
        assert!(
            refusal.to_string().ends_with("a gateway, not a node"),
            "{refusal}"
        );
    }

    #[test]
    fn schema_mismatch_is_refused_and_mute_retries() {
        // The two non-Describe outcomes of the gate: a schema mismatch is the lockstep failure
        // (125, not retryable); a mute probe is inconclusive and asks for a retry.
        let m = Mismatch {
            tag: FOREIGN,
            device: None,
        };
        match gate_describe("/dev/ttyTEST", Wanted::Gateway, DescribeOutcome::Mismatch(m)) {
            GateDecision::Reject(Refusal::ProtocolMismatch { .. }) => {}
            _ => panic!("a schema mismatch must be refused"),
        }
        assert!(matches!(
            gate_describe("/dev/ttyTEST", Wanted::Gateway, DescribeOutcome::Timeout),
            GateDecision::Retry
        ));
    }

    #[test]
    fn a_gateway_from_another_checkout_is_a_protocol_mismatch() {
        // A gateway built from another checkout: its boot Hello and its Describe reply carry
        // another schema tag. Neither is interpreted (the reply's fields could mis-decode); the
        // probe reports the mismatch, naming the firmware its Hello announced, and the gate
        // refuses it before the bridge starts.
        let outcome = {
            let mut m = MockPort::default();
            m.feed(hello_frame(FOREIGN));
            m.feed(mgmt_response_tagged(
                FOREIGN,
                0x7000,
                MgmtResult::Ok,
                &device_info(GATEWAY),
            ));
            describe(
                &mut m,
                &mut FrameDecoder::new(),
                0x7000,
                Duration::from_millis(300),
            )
        };
        match outcome {
            DescribeOutcome::Mismatch(ref m) => {
                assert_eq!(m.tag, FOREIGN);
                assert_eq!(m.device.as_deref(), Some("radio_gateway v0.1.0"));
            }
            _ => panic!("a foreign-tag reply must be a mismatch"),
        }
        match gate_describe("/dev/ttyTEST", Wanted::Gateway, outcome) {
            GateDecision::Reject(Refusal::ProtocolMismatch { .. }) => {}
            _ => panic!("a gateway from another checkout must be refused"),
        }
    }
}
