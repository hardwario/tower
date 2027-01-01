//! Why something the gateway was asked for did not happen: one code to branch on and one sentence to
//! read, the same in an RPC response, a remote shell dialog and a rejected set.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};
use tower_host::mgmt::AnswerError;
use tower_protocol::mgmt::MgmtResult;
use tower_protocol::msg::ShellResult;

/// What a program branches on. docs/cli/mqtt-api.md, *Errors*, lists them all.
#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    // ---- what was asked for is wrong ----
    /// No operation of this name.
    UnknownOp,
    /// A parameter, a value or an argument that is missing, malformed or out of its range.
    BadArgument,
    /// No such node in the gateway's registry.
    UnknownNode,
    /// No such property, queue item or shell command.
    NotFound,
    /// The property is not settable, or the shell line runs on the USB cable only.
    Denied,
    /// A shell line longer than a radio frame takes.
    TooLong,
    // ---- not now, or not here ----
    /// The registry or the queue has no room.
    Full,
    /// Something that excludes it is under way.
    Busy,
    /// The node's properties are not known yet: it has been asked for them.
    NotReady,
    /// The dongle does not do this.
    Unsupported,
    /// The memory of the dongle, or of the node, did not take it.
    Storage,
    /// The node ran the shell line and it failed for a reason of its own.
    Failed,
    // ---- nobody did it, or nobody can tell ----
    /// The bridge has no dongle (`gateway/status` is `degraded`), or it stops.
    GatewayOffline,
    /// The dongle restarted in the middle of it.
    GatewayRestarted,
    /// No answer in time, from the dongle or from the node: it may have been done all the same.
    NoAnswer,
    /// A part of the answer was lost on the serial link.
    Incomplete,
    /// It waited in the queue for its whole lifetime, and the node did not confirm it.
    Expired,
    /// It is not in the gateway's queue any more, and nothing tells what became of it.
    Lost,
    /// It was taken out of the queue.
    Dequeued,
    /// The node was removed, or runs another app now.
    NodeGone,
}

impl ErrorCode {
    /// All of them, in the order of docs/cli/mqtt-api.md.
    pub const ALL: [Self; 20] = [
        Self::UnknownOp,
        Self::BadArgument,
        Self::UnknownNode,
        Self::NotFound,
        Self::Denied,
        Self::TooLong,
        Self::Full,
        Self::Busy,
        Self::NotReady,
        Self::Unsupported,
        Self::Storage,
        Self::Failed,
        Self::GatewayOffline,
        Self::GatewayRestarted,
        Self::NoAnswer,
        Self::Incomplete,
        Self::Expired,
        Self::Lost,
        Self::Dequeued,
        Self::NodeGone,
    ];

    /// What the code means, for an error that has nothing to add.
    pub fn text(self) -> &'static str {
        match self {
            Self::UnknownOp => "no such operation",
            Self::BadArgument => "bad argument",
            Self::UnknownNode => "no such node on this gateway",
            Self::NotFound => "not found",
            Self::Denied => "not allowed over the radio",
            Self::TooLong => "too long for a radio frame",
            Self::Full => "no room left on the gateway",
            Self::Busy => "busy with something that excludes it",
            Self::NotReady => "the node's properties are not known yet",
            Self::Unsupported => "not supported by this gateway",
            Self::Storage => "the device could not store it",
            Self::Failed => "failed",
            Self::GatewayOffline => "the gateway's dongle is not connected",
            Self::GatewayRestarted => "the gateway restarted before it answered",
            Self::NoAnswer => "no answer in time",
            Self::Incomplete => "a part of the answer was lost on the serial link",
            Self::Expired => "the node did not take it in time",
            Self::Lost => "no longer queued on the gateway",
            Self::Dequeued => "taken out of the queue",
            Self::NodeGone => "the node was removed",
        }
    }

    /// The node itself said so: it ran the shell line, and this is how the command ended. (In a shell
    /// dialog every other code means that the line did not run, or that nobody can tell.)
    pub fn is_the_nodes(self) -> bool {
        matches!(
            self,
            Self::NotFound | Self::BadArgument | Self::Storage | Self::Denied | Self::Busy | Self::Failed
        )
    }
}

/// `{"code","message"}`.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub code: ErrorCode,
    /// One sentence for a person; its wording may change.
    pub message: Cow<'static, str>,
}

impl Error {
    pub fn new(code: ErrorCode, message: impl Into<Cow<'static, str>>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<ErrorCode> for Error {
    fn from(code: ErrorCode) -> Self {
        Self::new(code, code.text())
    }
}

/// The dongle's refusal of a management request. (`Ok` is none, and what it means by `NotFound` the
/// request tells: `engine::mgmt` says `unknown_node` where it named a node.)
impl From<MgmtResult> for Error {
    fn from(result: MgmtResult) -> Self {
        match result {
            MgmtResult::Unsupported => ErrorCode::Unsupported,
            MgmtResult::BadArgument => ErrorCode::BadArgument,
            MgmtResult::NotFound => ErrorCode::NotFound,
            MgmtResult::Full => ErrorCode::Full,
            MgmtResult::Busy => ErrorCode::Busy,
            MgmtResult::Storage => ErrorCode::Storage,
            MgmtResult::Timeout | MgmtResult::Ok => ErrorCode::NoAnswer,
        }
        .into()
    }
}

impl From<AnswerError> for Error {
    fn from(e: AnswerError) -> Self {
        Self::new(ErrorCode::Incomplete, e.to_string())
    }
}

/// How a shell command ended on the node; `None`: it did what it was asked.
pub fn of_shell(result: ShellResult) -> Option<Error> {
    let code = match result {
        ShellResult::Ok => return None,
        ShellResult::NotFound => ErrorCode::NotFound,
        ShellResult::BadArgument => ErrorCode::BadArgument,
        ShellResult::Storage => ErrorCode::Storage,
        ShellResult::Denied => ErrorCode::Denied,
        ShellResult::Busy => ErrorCode::Busy,
        ShellResult::Failed => ErrorCode::Failed,
    };
    Some(Error::new(code, result.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_is_a_code_and_a_sentence() {
        let error = Error::from(ErrorCode::UnknownNode);
        let text = r#"{"code":"unknown_node","message":"no such node on this gateway"}"#;
        assert_eq!(serde_json::to_string(&error).unwrap(), text);
        assert_eq!(serde_json::from_str::<Error>(text).unwrap(), error);
    }

    /// A new code goes into the list, which is what holds the documentation to the code.
    #[test]
    fn the_list_of_codes_is_whole() {
        for (i, code) in ErrorCode::ALL.into_iter().enumerate() {
            assert_eq!(code as usize, i, "{code:?}");
        }
        assert_eq!(ErrorCode::NodeGone as usize + 1, ErrorCode::ALL.len());
    }

    /// A failed command is told from a line that never ran by its code.
    #[test]
    fn the_nodes_own_failures_are_told_apart() {
        assert_eq!(of_shell(ShellResult::Ok), None);
        for result in [
            ShellResult::NotFound,
            ShellResult::BadArgument,
            ShellResult::Storage,
            ShellResult::Denied,
            ShellResult::Busy,
            ShellResult::Failed,
        ] {
            assert!(of_shell(result).unwrap().code.is_the_nodes(), "{result:?}");
        }
        for code in [ErrorCode::Full, ErrorCode::Expired, ErrorCode::TooLong] {
            assert!(!code.is_the_nodes());
        }
    }
}
