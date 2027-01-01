//! The exit codes of `tower`: a documented, stable contract (docs/cli/cli.md, *Exit codes*), so that
//! scripts and CI can branch on *why* a command failed, not just that it did. A command fails by its
//! error, and [`code`] is the one place that says what a kind of error exits with.
//!
//! | Code | Meaning |
//! |------|---------|
//! | 0 | done |
//! | 1 | tool error: I/O (a port that fails in the middle of a command, a stream's link lost under `--no-reconnect`), a bad file, an answer that came in part; also `flash` and `erase` refusing a readout-protected board (the message names the way out), and `protect` and `unprotect` not confirmed |
//! | 2 | usage error (clap exits by itself) |
//! | 3 | the command reached the device and failed there |
//! | 4 | the gateway is not online |
//! | 124 | no answer in time |
//! | 125 | the device was built from another checkout |
//! | 126 | the wrong firmware is on the board |

use anyhow::Error;
use tower_host::session::Mismatch;
use tower_mqtt::api::ErrorCode;
use tower_mqtt::bridge::StartError;
use tower_mqtt::client::ClientError;
use tower_mqtt::pair::PairError;
use tower_mqtt::probe::Refusal;

pub(crate) const OK: u8 = 0;
pub(crate) const ERROR: u8 = 1;
/// The device took the command and says that it failed (its reason is on stderr): its shell refused it
/// or could not do it (`exec`, `nodes shell`), or a node did not take a value (`nodes set`). One code
/// for every reason: what a script can do about it does not depend on which it was.
pub(crate) const COMMAND_FAILED: u8 = 3;
/// The bridge is not running, or its dongle does not answer.
pub(crate) const GATEWAY_OFFLINE: u8 = 4;
/// Nobody answered at all: a board on a live link, the gateway, a node within the time given. An answer
/// that breaks off is [`ERROR`].
pub(crate) const NO_ANSWER: u8 = 124;
/// The device's frames carry another console schema tag: it was built from another checkout than this
/// `tower`, so every frame would silently mis-decode, and a command refuses rather than emitting junk.
/// Distinct from a plain timeout so that CI can branch on it.
pub(crate) const PROTOCOL_MISMATCH: u8 = 125;
/// The board answered who it is with the wrong role, or refused to: `tower gateway` at a node, or
/// `tower nodes add --cable` at a gateway. Distinct from 124 and 125 so that a script can say "flash the
/// right firmware" instead of "check the cable".
pub(crate) const WRONG_FIRMWARE: u8 = 126;

/// Why a command got nothing useful out of the board on its cable.
#[derive(Debug, thiserror::Error)]
pub(crate) enum BoardError {
    /// Frames arrived, and every one was refused for its schema tag.
    #[error("{}; {}", .0.what(), .0.remedy())]
    Mismatch(Mismatch),
    #[error("no answer from the board")]
    Silent,
    /// Its output was cut off or lost a part, which a good result does not make up for.
    #[error("the board's answer is incomplete")]
    Incomplete,
}

/// What a command that failed with `e` exits with.
pub(crate) fn code(e: &Error) -> u8 {
    e.chain()
        .find_map(|cause| {
            if let Some(e) = cause.downcast_ref::<BoardError>() {
                return Some(match e {
                    BoardError::Mismatch(_) => PROTOCOL_MISMATCH,
                    BoardError::Silent => NO_ANSWER,
                    BoardError::Incomplete => ERROR,
                });
            }
            if let Some(refusal) = refusal(cause) {
                return Some(of_refusal(refusal));
            }
            match cause.downcast_ref::<ClientError>() {
                Some(ClientError::Offline) => return Some(GATEWAY_OFFLINE),
                Some(ClientError::NoAnswer) => return Some(NO_ANSWER),
                Some(ClientError::Schema(_)) => return Some(PROTOCOL_MISMATCH),
                Some(ClientError::Refused(e)) => return Some(of_gateway(e.code)),
                _ => {}
            }
            match cause.downcast_ref::<PairError>() {
                Some(PairError::Gateway { error, .. }) => Some(of_gateway(error.code)),
                _ => None,
            }
        })
        .unwrap_or(ERROR)
}

/// The gateway does not do it, or cannot reach the node.
pub(crate) fn of_gateway(code: ErrorCode) -> u8 {
    match code {
        ErrorCode::GatewayOffline => GATEWAY_OFFLINE,
        ErrorCode::NoAnswer | ErrorCode::Expired => NO_ANSWER,
        _ => ERROR,
    }
}

/// What was for the node (a command, a value) did not do there.
pub(crate) fn of_node(code: ErrorCode) -> u8 {
    if code.is_the_nodes() {
        COMMAND_FAILED
    } else {
        of_gateway(code)
    }
}

/// A dead link and an answer cut short are plain errors.
fn of_refusal(refusal: &Refusal) -> u8 {
    match refusal {
        Refusal::WrongFirmware { .. } | Refusal::ProbeRefused { .. } => WRONG_FIRMWARE,
        Refusal::ProtocolMismatch { .. } => PROTOCOL_MISMATCH,
        Refusal::DeviceTimeout { .. } => NO_ANSWER,
        Refusal::LinkFailed { .. } | Refusal::ProbeUnreadable { .. } => ERROR,
    }
}

/// A board that was asked who it is and is not what the command needs.
fn refusal<'a>(cause: &'a (dyn std::error::Error + 'static)) -> Option<&'a Refusal> {
    if let Some(StartError::Refused(r)) = cause.downcast_ref() {
        return Some(r);
    }
    match cause.downcast_ref::<PairError>() {
        Some(PairError::Refused(r)) => Some(r),
        _ => None,
    }
}

/// The schema mismatch that `e` is about, which has a banner of its own.
pub(crate) fn mismatch(e: &Error) -> Option<&Mismatch> {
    e.chain()
        .find_map(|cause| match cause.downcast_ref::<BoardError>() {
            Some(BoardError::Mismatch(m)) => Some(m),
            _ => match refusal(cause) {
                Some(Refusal::ProtocolMismatch { mismatch, .. }) => Some(mismatch),
                _ => None,
            },
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_mqtt::api;
    use tower_mqtt::pair::Left;
    use tower_mqtt::probe::Wanted;
    use tower_protocol::mgmt::MgmtResult;

    /// Distinct codes, so that a script can say "flash the gateway firmware" (126), "rebuild from one
    /// checkout" (125) or "check the cable" (124), however deep the reason is.
    #[test]
    fn a_refused_board_has_the_documented_codes() {
        let port = || "/dev/ttyTEST".to_string();
        let mismatch = || Mismatch { tag: 0, device: None };
        type Refused = fn(String) -> Refusal;
        let refusals: [(Refused, u8); 5] = [
            (
                |port| Refusal::WrongFirmware {
                    port,
                    firmware: "radio_button".into(),
                    wanted: Wanted::Gateway,
                },
                126,
            ),
            (
                |port| Refusal::ProbeRefused {
                    port,
                    result: MgmtResult::Unsupported,
                },
                126,
            ),
            (
                |port| Refusal::ProtocolMismatch {
                    port,
                    mismatch: Mismatch { tag: 0, device: None },
                },
                125,
            ),
            (|port| Refusal::DeviceTimeout { port }, 124),
            (
                |port| Refusal::LinkFailed {
                    port,
                    error: std::io::ErrorKind::BrokenPipe.into(),
                },
                1,
            ),
        ];
        for (refusal, expected) in refusals {
            let start = Error::new(StartError::Refused(refusal(port()))).context("starting");
            assert_eq!(code(&start), expected, "{start:#}");
            let pair = Error::new(PairError::Refused(refusal(port())));
            assert_eq!(code(&pair), expected, "{pair:#}");
            assert_eq!(super::mismatch(&start).is_some(), expected == 125);
        }
        assert_eq!(code(&BoardError::Mismatch(mismatch()).into()), 125);
        assert_eq!(code(&BoardError::Silent.into()), 124);
        assert_eq!(code(&BoardError::Incomplete.into()), 1);
    }

    #[test]
    fn a_gateway_that_does_not_do_it_has_them_too() {
        let refused = |c: ErrorCode| ClientError::Refused(c.into());
        for (e, expected) in [
            (ClientError::Offline, 4),
            (refused(ErrorCode::GatewayOffline), 4),
            (ClientError::NoAnswer, 124),
            (refused(ErrorCode::NoAnswer), 124),
            (ClientError::Schema(8), 125),
            (refused(ErrorCode::UnknownNode), 1),
            // Of the gateway's own request, not of a command that the node ran.
            (refused(ErrorCode::BadArgument), 1),
            (ClientError::Lost("x".into()), 1),
        ] {
            let e = Error::new(e).context("asking");
            assert_eq!(code(&e), expected, "{e:#}");
        }
        let pairing = PairError::Gateway {
            doing: "registering",
            error: api::Error::from(ErrorCode::GatewayOffline),
        };
        assert_eq!(code(&pairing.into()), 4);
        let left = PairError::NotProvisioned {
            why: "x".into(),
            left: Left::Nothing,
        };
        assert_eq!(code(&left.into()), 1);
        assert_eq!(of_node(ErrorCode::Denied), 3);
        assert_eq!(of_node(ErrorCode::Expired), 124);
        assert_eq!(of_node(ErrorCode::Full), 1);
    }
}
