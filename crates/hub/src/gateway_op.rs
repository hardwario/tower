//! What the front ends ask of the gateway: the requests of docs/cli/mqtt-api.md, section 4, each
//! with its params and its answer time.

use std::time::Duration;

/// What the front ends ask of the gateway
/// ([`ServiceHandle::gateway`](crate::ServiceHandle::gateway); docs/cli/mqtt-api.md, section 4).
/// An `addr` is a node's address or its current name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GatewayOp {
    /// Over-the-air pairing; it answers when the window resolves: `{joined, sas}`, or
    /// `{joined: null}` when it expired or was cancelled.
    OpenPairing(PairingWindow),
    /// Close the open pairing window (harmless without one); its pairing answers `{joined: null}`.
    CancelPairing,
    /// Rename a node; the name is sent trimmed, as cable pairing sends it.
    Rename { addr: String, name: String },
    /// Remove a node from the gateway's registry.
    Remove { addr: String },
    /// Reboot the gateway through its reset line; it answers at once, before the reboot.
    Reboot,
}

/// How long a pairing window stays open, within the bridge's bounds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PairingWindow(u64);

impl PairingWindow {
    /// The bridge's shortest window, in seconds.
    pub const MIN_S: u64 = tower_mqtt::engine::PAIRING_WINDOW_MIN_S;
    /// The bridge's longest window, in seconds.
    pub const MAX_S: u64 = tower_mqtt::engine::PAIRING_WINDOW_MAX_S;

    /// A window of `secs` seconds, clamped into the bounds.
    pub fn from_secs(secs: u64) -> Self {
        Self(secs.clamp(Self::MIN_S, Self::MAX_S))
    }

    /// Its length in seconds.
    pub fn as_secs(self) -> u64 {
        self.0
    }
}

/// The answer time of every request to the gateway but a pairing window (cable pairing's too):
/// the bridge fails one the dongle leaves unanswered after about 8 s, and docs/cli/mqtt-api.md
/// asks callers to wait at least 10 s, so the bridge's answer comes first.
pub(crate) const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// How much longer than its window a pairing may take to answer: the bridge's own slack plus 5 s,
/// so its answer (a timeout included) comes first (docs/cli/mqtt-api.md: the window plus 20 s).
const PAIRING_MARGIN: Duration = Duration::from_secs(tower_mqtt::engine::PAIRING_SLACK_S + 5);

impl GatewayOp {
    /// The op on `gateway/cmd`.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::OpenPairing(_) => "node_add_ota",
            Self::CancelPairing => "pairing_cancel",
            Self::Rename { .. } => "node_rename",
            Self::Remove { .. } => "node_remove",
            Self::Reboot => "reboot",
        }
    }

    pub(crate) fn params(&self) -> serde_json::Value {
        match self {
            Self::OpenPairing(window) => serde_json::json!({ "window": window.as_secs() }),
            Self::Rename { addr, name } => serde_json::json!({ "addr": addr, "name": name.trim() }),
            Self::Remove { addr } => serde_json::json!({ "addr": addr }),
            Self::CancelPairing | Self::Reboot => serde_json::json!({}),
        }
    }

    /// How long its answer may take.
    pub(crate) fn timeout(&self) -> Duration {
        match self {
            Self::OpenPairing(window) => Duration::from_secs(window.as_secs()) + PAIRING_MARGIN,
            Self::CancelPairing | Self::Rename { .. } | Self::Remove { .. } | Self::Reboot => ANSWER_WITHIN,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn every_gateway_op_has_its_name_params_and_timeout() {
        let addr = || "0x51570101".to_string();
        let answer = Duration::from_secs(10);
        // The ops and the waits of docs/cli/mqtt-api.md, section 4 (the window plus 20 s).
        let table = [
            (
                GatewayOp::OpenPairing(PairingWindow::from_secs(30)),
                "node_add_ota",
                json!({ "window": 30 }),
                Duration::from_secs(30 + 20),
            ),
            (GatewayOp::CancelPairing, "pairing_cancel", json!({}), answer),
            (
                GatewayOp::Rename {
                    addr: addr(),
                    name: "kitchen".into(),
                },
                "node_rename",
                json!({ "addr": addr(), "name": "kitchen" }),
                answer,
            ),
            (
                GatewayOp::Remove { addr: addr() },
                "node_remove",
                json!({ "addr": addr() }),
                answer,
            ),
            (GatewayOp::Reboot, "reboot", json!({}), answer),
        ];
        for (op, name, params, timeout) in table {
            assert_eq!(op.name(), name, "{op:?}");
            assert_eq!(op.params(), params, "{op:?}");
            assert_eq!(op.timeout(), timeout, "{op:?}");
        }
    }

    #[test]
    fn a_pairing_window_is_clamped_into_the_bridges_bounds() {
        assert_eq!(PairingWindow::from_secs(0).as_secs(), 1);
        assert_eq!(PairingWindow::from_secs(1).as_secs(), 1);
        assert_eq!(PairingWindow::from_secs(600).as_secs(), 600);
        assert_eq!(PairingWindow::from_secs(601).as_secs(), 600);
        assert_eq!(PairingWindow::from_secs(u64::MAX).as_secs(), 600);
        assert_eq!(
            GatewayOp::OpenPairing(PairingWindow::from_secs(9999)).params(),
            json!({ "window": 600 })
        );
    }

    #[test]
    fn a_rename_sends_the_name_trimmed() {
        let op = GatewayOp::Rename {
            addr: "0x51570101".into(),
            name: "  kitchen \n".into(),
        };
        assert_eq!(op.params()["name"], "kitchen");
    }
}
