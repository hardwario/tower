//! Why a tool call failed: the service's own error, or one of the tool layer's (an argument, a
//! node that is not there, no firmware set, a setting that cannot change, a pairing window that
//! is already open). Its text is what the model reads.

use crate::Error;
use crate::devices::DeviceError;

#[derive(Debug, PartialEq)]
pub(super) enum ToolError {
    /// The service refused or failed (its own words).
    Service(Error),
    /// The arguments do not fit the tool's schema (serde's words).
    Argument(String),
    /// No node of that address or name; the nodes there are, `name (address)`.
    NoSuchNode { key: String, known: Vec<String> },
    /// A node name that matches several nodes when case is ignored, and none exactly.
    AmbiguousNode { key: String, matches: Vec<String> },
    /// The program running the service offers no firmware images.
    NoFirmware,
    /// A settings change that cannot be made (why, naming the setting); nothing was changed.
    Setting(String),
    /// A pairing window is open already, with this many seconds left.
    PairingOpen { remaining_s: u64 },
    /// The thread that waits for a pairing window could not be started.
    NoThread(String),
}

impl From<Error> for ToolError {
    fn from(e: Error) -> Self {
        Self::Service(e)
    }
}

/// A board's failure outside a call of the service (reading a firmware image).
impl From<DeviceError> for ToolError {
    fn from(e: DeviceError) -> Self {
        Self::Service(e.into())
    }
}

impl std::fmt::Display for ToolError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Service(e) => e.fmt(f),
            Self::Argument(why) => write!(f, "invalid arguments: {why}"),
            Self::NoSuchNode { key, known } if known.is_empty() => {
                write!(f, "no node '{key}': the gateway has no nodes")
            }
            Self::NoSuchNode { key, known } => write!(f, "no node '{key}'; the nodes: {}", known.join(", ")),
            Self::AmbiguousNode { key, matches } => write!(
                f,
                "'{key}' matches {} nodes when case is ignored ({}): name one exactly or by its address",
                matches.len(),
                matches.join(", ")
            ),
            Self::NoFirmware => f.write_str("this app has no firmware images"),
            Self::Setting(why) => f.write_str(why),
            Self::PairingOpen { remaining_s } => write!(
                f,
                "a pairing window is already open ({remaining_s} s left); cancel_pairing closes it"
            ),
            Self::NoThread(e) => write!(f, "the pairing could not start: {e}"),
        }
    }
}
