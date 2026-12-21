//! Why a call of the running service failed: the one error of every call of its handle.

use crate::devices::DeviceError;

/// Why a call of the [`ServiceHandle`](crate::ServiceHandle) failed. Each has a code the window
/// explains ([`code`](Self::code)); the text is for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The service stopped: its hub thread ended, so nothing answers any more.
    Stopped,
    /// The link to the broker is down: nothing was sent.
    LinkDown,
    /// The link dropped before the gateway's answer came.
    LinkLost,
    /// No answer from the gateway within the request's answer time.
    Timeout,
    /// The gateway answered with an error (its text, docs/cli/mqtt-api.md's error table).
    Refused(String),
    /// A request topic (`gateway/cmd`, `nodes/+/set/+`, `nodes/+/shell/req`) published retained:
    /// the bridge refuses it (docs/cli/mqtt-api.md).
    RetainForbidden,
    /// What was given cannot be taken: a topic, a payload or a QoS that cannot be published,
    /// settings that do not check (why, for people). Nothing was sent or saved.
    Invalid(String),
    /// The data folder could not be written (the settings file; what failed, for people).
    Io(String),
    /// An action on a board failed.
    Device(DeviceError),
}

impl Error {
    /// The machine-readable code the window explains (`errors.<code>`); a board's failure has
    /// its own ([`DeviceError::code`]).
    pub fn code(&self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::LinkDown => "link_down",
            Self::LinkLost => "link_lost",
            Self::Timeout => "timeout",
            Self::Refused(_) => "failed",
            Self::RetainForbidden => "retain_forbidden",
            Self::Invalid(_) => "invalid",
            Self::Io(_) => "io",
            Self::Device(e) => e.code(),
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stopped => f.write_str("the service stopped"),
            Self::LinkDown => f.write_str("not connected to the broker"),
            Self::LinkLost => f.write_str("the broker link dropped before the answer"),
            Self::Timeout => f.write_str("no answer from the gateway"),
            Self::RetainForbidden => f.write_str("the gateway refuses a retained request"),
            Self::Refused(text) | Self::Invalid(text) | Self::Io(text) => f.write_str(text),
            Self::Device(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

impl From<DeviceError> for Error {
    fn from(e: DeviceError) -> Self {
        Self::Device(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_has_the_code_the_window_knows() {
        let text = || "why".to_string();
        let table = [
            (Error::Stopped, "stopped"),
            (Error::LinkDown, "link_down"),
            (Error::LinkLost, "link_lost"),
            (Error::Timeout, "timeout"),
            (Error::Refused(text()), "failed"),
            (Error::RetainForbidden, "retain_forbidden"),
            (Error::Invalid(text()), "invalid"),
            (Error::Io(text()), "io"),
            // A board's failure keeps its own code and its own words.
            (DeviceError::HeldByGateway.into(), "held_by_gateway"),
            (DeviceError::Gateway(text()).into(), "gateway"),
            (DeviceError::Failed(text()).into(), "failed"),
        ];
        for (error, code) in table {
            assert_eq!(error.code(), code, "{error:?}");
            assert!(!error.to_string().is_empty(), "{error:?}");
        }
        assert_eq!(
            Error::from(DeviceError::NoAnswer).to_string(),
            DeviceError::NoAnswer.to_string()
        );
    }
}
