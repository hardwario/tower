//! Why a call of the running service failed: the one error of every call of its handle.

use tower_host::session::MAX_LINE;
use tower_mqtt::{api, topics};

use crate::devices::DeviceError;
use crate::property::NotSettable;

/// Why a call of the [`ServiceHandle`](crate::ServiceHandle) failed. Each has a code the window
/// explains ([`code`](Self::code)); the text is for people.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// The service stopped: its hub thread ended, so nothing answers any more.
    Stopped,
    /// The link to the broker is down: nothing was sent.
    LinkDown,
    /// The app's broker runs without a gateway (no dongle, or it did not start): nothing was sent.
    NoGateway,
    /// The link dropped before the gateway's answer came.
    LinkLost,
    /// No answer from the gateway within the request's answer time.
    Timeout,
    /// The gateway answered with an error, in its words (docs/cli/mqtt-api.md, *Errors*).
    Refused(api::Error),
    /// A request topic (`gateway/cmd`, `nodes/+/set/+`, `nodes/+/shell/req`) published retained:
    /// the bridge refuses it (docs/cli/mqtt-api.md).
    RetainForbidden,
    /// What was given cannot be taken: a topic, a payload or a QoS that cannot be published,
    /// settings that do not check (why, for people). Nothing was sent or saved.
    Invalid(String),
    /// No node of that address in the gateway's registry.
    UnknownNode(u32),
    /// The node's property table is not known yet (it has not introduced itself to this gateway, or
    /// not yet described its app), so a set cannot be checked against it.
    KindUnknown(u32),
    /// The node's table has no property of that name.
    NoSuchProperty { kind: &'static str, property: String },
    /// The property cannot be set over the radio.
    NotSettable {
        property: &'static str,
        why: NotSettable,
    },
    /// A value the property does not take (why, for people). Nothing was sent.
    BadValue(String),
    /// The gateway's serial link to its dongle is down: the bridge refuses a set until it is back.
    SerialDown,
    /// The gateway's dongle was set to another band, but did not restart: the change waits for its next
    /// start.
    BandWaits,
    /// Settings made from a base that changed meanwhile; nothing was saved.
    SettingsChanged,
    /// A node is being paired (an open window, or by cable), which the change would cut off: it
    /// stops the gateway. Nothing was saved.
    Pairing,
    /// The data folder could not be written (the settings file; what failed, for people).
    Io(String),
    /// No console is open.
    NoConsole,
    /// The console's board cannot be reached now. Nothing was sent.
    ConsoleDown,
    /// The line is longer than a board takes in one piece. Nothing was sent.
    LineTooLong,
    /// Node-RED does not run now (`FlowsState` says why).
    FlowsNotRunning,
    /// There is no such rule (any more).
    NoRule,
    /// A rule that a change of a value starts was to change the same value step by step, without a pause: it
    /// would go on for ever.
    RuleStartsItself,
    /// A rule was to change a value the node has not told yet (the other state of a relay).
    ValueUnknown,
    /// An action on a board failed.
    Device(DeviceError),
}

impl Error {
    /// The machine-readable code the window explains (`errors.<code>`); a board's failure has
    /// its own ([`DeviceError::code`]). The gateway's refusals are one code here; which one it was says
    /// [`refusal`](Self::refusal).
    pub fn code(&self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::LinkDown => "link_down",
            Self::NoGateway => "no_gateway",
            Self::LinkLost => "link_lost",
            Self::Timeout => "timeout",
            Self::Refused(_) => "refused",
            Self::RetainForbidden => "retain_forbidden",
            Self::Invalid(_) => "invalid",
            Self::UnknownNode(_) => "unknown_node",
            Self::KindUnknown(_) => "kind_unknown",
            Self::NoSuchProperty { .. } => "no_such_property",
            Self::NotSettable { .. } => "not_settable",
            Self::BadValue(_) => "bad_value",
            Self::SerialDown => "serial_down",
            Self::BandWaits => "band_waits",
            Self::SettingsChanged => "settings_changed",
            Self::Pairing => "pairing",
            Self::Io(_) => "io",
            Self::NoConsole => "no_console",
            Self::ConsoleDown => "console_down",
            Self::LineTooLong => "line_too_long",
            Self::FlowsNotRunning => "flows_not_running",
            Self::NoRule => "no_rule",
            Self::RuleStartsItself => "rule_starts_itself",
            Self::ValueUnknown => "value_unknown",
            Self::Device(e) => e.code(),
        }
    }

    /// The gateway's own code when it refused (`refusals.<code>` of the window).
    pub fn refusal(&self) -> Option<api::ErrorCode> {
        match self {
            Self::Refused(e) => Some(e.code),
            _ => None,
        }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Stopped => f.write_str("the service stopped"),
            Self::LinkDown => f.write_str("not connected to the broker"),
            Self::NoGateway => f.write_str("the gateway is not running"),
            Self::LinkLost => f.write_str("the broker link dropped before the answer"),
            Self::Timeout => f.write_str("no answer from the gateway"),
            Self::RetainForbidden => f.write_str("the gateway refuses a retained request"),
            Self::UnknownNode(addr) => write!(f, "the gateway has no node {}", topics::node_hex(*addr)),
            Self::KindUnknown(addr) => write!(
                f,
                "the properties of node {} are not known yet (it has not described itself to this \
                 gateway), so the set cannot be checked; try again once its values appear",
                topics::node_hex(*addr)
            ),
            Self::NoSuchProperty { kind, property } => {
                write!(f, "a {kind} node has no property '{property}'")
            }
            Self::NotSettable { property, why } => write!(f, "'{property}' is {why}"),
            Self::SerialDown => f.write_str("the gateway's serial link to its dongle is down"),
            Self::BandWaits => {
                f.write_str("the dongle is set to the new band, but did not restart: plug it out and in again")
            }
            Self::SettingsChanged => f.write_str("the settings changed meanwhile; read them again"),
            Self::Pairing => f.write_str(
                "a node is being paired, and the change stops the gateway: finish or cancel the pairing first",
            ),
            Self::NoConsole => f.write_str("no console is open"),
            Self::ConsoleDown => f.write_str("the board cannot be reached now"),
            Self::LineTooLong => write!(f, "a line has {MAX_LINE} bytes at most"),
            Self::FlowsNotRunning => f.write_str("Node-RED is not running"),
            Self::NoRule => f.write_str("there is no such rule"),
            Self::RuleStartsItself => {
                f.write_str("the rule would start itself again and again: it changes the value it waits for")
            }
            Self::ValueUnknown => f.write_str("the node has not told its value yet"),
            Self::Refused(e) => e.fmt(f),
            Self::Invalid(text) | Self::BadValue(text) | Self::Io(text) => f.write_str(text),
            Self::Device(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for Error {}

/// As the window explains it: its code, the gateway's own code when it refused, the text for people.
impl serde::Serialize for Error {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct as _;
        let mut fields = s.serialize_struct("Error", 3)?;
        fields.serialize_field("code", self.code())?;
        fields.serialize_field("refusal", &self.refusal())?;
        fields.serialize_field("message", &self.to_string())?;
        fields.end()
    }
}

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
            (Error::NoGateway, "no_gateway"),
            (Error::LinkLost, "link_lost"),
            (Error::Timeout, "timeout"),
            (Error::Refused(api::ErrorCode::Full.into()), "refused"),
            (Error::RetainForbidden, "retain_forbidden"),
            (Error::Invalid(text()), "invalid"),
            (Error::UnknownNode(7), "unknown_node"),
            (Error::KindUnknown(7), "kind_unknown"),
            (
                Error::NoSuchProperty {
                    kind: "button",
                    property: text(),
                },
                "no_such_property",
            ),
            (
                Error::NotSettable {
                    property: "heartbeat",
                    why: NotSettable::Measured,
                },
                "not_settable",
            ),
            (Error::BadValue(text()), "bad_value"),
            (Error::SerialDown, "serial_down"),
            (Error::BandWaits, "band_waits"),
            (Error::SettingsChanged, "settings_changed"),
            (Error::Pairing, "pairing"),
            (Error::Io(text()), "io"),
            (Error::NoConsole, "no_console"),
            (Error::ConsoleDown, "console_down"),
            (Error::LineTooLong, "line_too_long"),
            (Error::FlowsNotRunning, "flows_not_running"),
            (Error::NoRule, "no_rule"),
            (Error::RuleStartsItself, "rule_starts_itself"),
            (Error::ValueUnknown, "value_unknown"),
            // A board's failure keeps its own code and its own words.
            (DeviceError::HeldByGateway.into(), "held_by_gateway"),
            (DeviceError::Gateway(text()).into(), "gateway"),
            (DeviceError::NotAGateway(text()).into(), "not_a_gateway"),
            (DeviceError::SameNumber.into(), "same_number"),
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
