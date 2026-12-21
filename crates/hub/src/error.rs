//! Why a call of the running service failed.

/// Why an RPC ([`ServiceHandle::rpc`](crate::ServiceHandle::rpc)) got no answer.
#[derive(Clone, Debug, PartialEq)]
pub enum RpcError {
    /// The link to the broker is down: nothing was sent.
    LinkDown,
    /// The link dropped before the answer came.
    LinkLost,
    /// No answer within the timeout.
    Timeout,
    /// The gateway answered with an error (its text, docs/cli/mqtt-api.md's error table).
    Failed(String),
    /// The service stopped.
    Stopped,
}

impl std::fmt::Display for RpcError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LinkDown => f.write_str("not connected to the broker"),
            Self::LinkLost => f.write_str("the broker link dropped before the answer"),
            Self::Timeout => f.write_str("no answer from the gateway"),
            Self::Failed(error) => f.write_str(error),
            Self::Stopped => f.write_str("the service stopped"),
        }
    }
}

impl std::error::Error for RpcError {}

/// Why [`ServiceHandle::publish`](crate::ServiceHandle::publish) sent nothing.
#[derive(Clone, Debug, PartialEq)]
pub enum PublishError {
    /// The link to the broker is down.
    LinkDown,
    /// A request topic (`gateway/cmd`, `nodes/+/set/+`, `nodes/+/shell/req`) published retained:
    /// the bridge refuses it (docs/cli/mqtt-api.md).
    RetainForbidden,
    /// The topic, the payload or the QoS cannot be published (why, for people).
    Invalid(String),
    /// The service stopped.
    Stopped,
}

impl std::fmt::Display for PublishError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LinkDown => f.write_str("not connected to the broker"),
            Self::RetainForbidden => f.write_str("the gateway refuses a retained request"),
            Self::Invalid(why) => f.write_str(why),
            Self::Stopped => f.write_str("the service stopped"),
        }
    }
}

impl std::error::Error for PublishError {}
