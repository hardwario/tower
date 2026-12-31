//! What the front ends ask of the gateway: the requests of docs/cli/mqtt-api.md, section 4, each
//! with its params and its answer time. A request takes its wire form here and nowhere else.

use std::time::Duration;

/// One request to the gateway, the only way to ask it
/// ([`ServiceHandle::ask_gateway`](crate::ServiceHandle::ask_gateway); docs/cli/mqtt-api.md,
/// section 4). An `addr` is a node's address or its current name, except where it says otherwise.
/// A name is given as the user typed it: it is sent trimmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GatewayOp {
    /// The gateway's network: `{gateway, band, channel}`.
    Describe,
    /// Register a node with a key minted here and installed on the node itself: the gateway's
    /// step of a cable pairing. `addr` is the node's address (not a name); a node the gateway
    /// already knows by it is overwritten. The node is registered as sleeping.
    AddNode {
        addr: String,
        key: NodeKey,
        name: String,
    },
    /// Over-the-air pairing; it answers when the window resolves: `{joined}`, the node's
    /// address, or `null` when it expired or was cancelled.
    OpenPairing(PairingWindow),
    /// Close the open pairing window (harmless without one); its pairing answers `{joined: null}`.
    CancelPairing,
    /// Rename a node.
    Rename { addr: String, name: String },
    /// Remove a node from the gateway's registry.
    Remove { addr: String },
    /// Replace a node's key over the air. It answers when the gateway has it on its list; the
    /// node's `renewing` says when the key is new.
    RenewKey { addr: String },
    /// Reboot the gateway through its reset line; it answers at once, before the reboot.
    Reboot,
}

/// A node's AES-128 key on its way to the gateway. `Debug` never shows it, so a request that is
/// logged or printed (a test's failure, a `tracing` event) cannot leak a key.
#[derive(Clone, PartialEq, Eq)]
pub struct NodeKey([u8; 16]);

impl NodeKey {
    pub fn new(key: [u8; 16]) -> Self {
        Self(key)
    }
}

impl std::fmt::Debug for NodeKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("NodeKey(..)")
    }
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
const ANSWER_WITHIN: Duration = Duration::from_secs(10);
/// How much longer than its window a pairing may take to answer: the bridge's own slack plus 5 s,
/// so its answer (a timeout included) comes first (docs/cli/mqtt-api.md: the window plus 20 s).
const PAIRING_MARGIN: Duration = Duration::from_secs(tower_mqtt::engine::PAIRING_SLACK_S + 5);

impl GatewayOp {
    /// The op on `gateway/cmd`.
    pub(crate) fn name(&self) -> &'static str {
        match self {
            Self::Describe => "describe",
            Self::AddNode { .. } => "node_add",
            Self::OpenPairing(_) => "node_add_ota",
            Self::CancelPairing => "pairing_cancel",
            Self::Rename { .. } => "node_rename",
            Self::Remove { .. } => "node_remove",
            Self::RenewKey { .. } => "renew_key",
            Self::Reboot => "reboot",
        }
    }

    /// Its params on `gateway/cmd`: the one place a request takes its wire form, so a name is
    /// trimmed here and a caller trims nothing.
    pub(crate) fn params(&self) -> serde_json::Value {
        match self {
            Self::AddNode { addr, key, name } => serde_json::json!({
                "addr": addr,
                "key": tower_mqtt::client::key_hex(&key.0),
                "name": name.trim(),
                "sleeping": true,
            }),
            Self::OpenPairing(window) => serde_json::json!({ "window": window.as_secs() }),
            Self::Rename { addr, name } => serde_json::json!({ "addr": addr, "name": name.trim() }),
            Self::Remove { addr } | Self::RenewKey { addr } => serde_json::json!({ "addr": addr }),
            Self::Describe | Self::CancelPairing | Self::Reboot => serde_json::json!({}),
        }
    }

    /// How long its answer may take.
    pub(crate) fn timeout(&self) -> Duration {
        match self {
            Self::OpenPairing(window) => Duration::from_secs(window.as_secs()) + PAIRING_MARGIN,
            Self::Describe
            | Self::AddNode { .. }
            | Self::CancelPairing
            | Self::Rename { .. }
            | Self::Remove { .. }
            | Self::RenewKey { .. }
            | Self::Reboot => ANSWER_WITHIN,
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
            (GatewayOp::Describe, "describe", json!({}), answer),
            (
                GatewayOp::AddNode {
                    addr: addr(),
                    key: NodeKey::new([0xa5; 16]),
                    name: "kitchen".into(),
                },
                "node_add",
                json!({
                    "addr": addr(),
                    "key": "a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5a5",
                    "name": "kitchen",
                    "sleeping": true,
                }),
                answer,
            ),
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
            (
                GatewayOp::RenewKey { addr: addr() },
                "renew_key",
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
    fn a_name_is_sent_trimmed() {
        let rename = GatewayOp::Rename {
            addr: "0x51570101".into(),
            name: "  kitchen \n".into(),
        };
        assert_eq!(rename.params()["name"], "kitchen");
        let add = GatewayOp::AddNode {
            addr: "0x51570101".into(),
            key: NodeKey::new([0; 16]),
            name: " hall ".into(),
        };
        assert_eq!(add.params()["name"], "hall");
    }

    #[test]
    fn a_key_never_shows_in_debug() {
        let op = GatewayOp::AddNode {
            addr: "0x51570101".into(),
            key: NodeKey::new([0xa5; 16]),
            name: "kitchen".into(),
        };
        let shown = format!("{op:?} {op:#?}");
        assert!(shown.contains("NodeKey(..)"), "{shown}");
        assert!(!shown.to_lowercase().contains("a5"), "{shown}");
        assert!(!shown.contains("165"), "{shown}");
    }
}
