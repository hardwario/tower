//! What the service tells its front end (the app turns each call into a window event; later the
//! CLI, log lines). Every method has an empty default body. They run on the hub thread after the
//! state was updated: return quickly, never call back into the service and wait for it
//! (tower-bridge's contract). The phases add the rest (radio samples, rules, notifications, the
//! API) with what reads them.

use tower_mqtt::payload;

use crate::mqtt_log::MqttMessage;
use crate::settings::Settings;
use crate::state::{BrokerState, EventSample, GatewayState, LinkState, NodeState, ServiceState, StateSample};

pub trait Observer: Send + Sync + 'static {
    /// Anything may have changed; also every 5 s.
    fn refresh(&self, _state: &ServiceState) {}
    fn gateway(&self, _state: &ServiceState, _gateway: &GatewayState) {}
    fn link(&self, _state: &ServiceState, _link: &LinkState) {}
    fn broker(&self, _state: &ServiceState, _broker: &BrokerState) {}
    /// The registry changed (a node added, removed, renamed, seen; its pending queue).
    fn registry(&self, _state: &ServiceState, _nodes: &[NodeState]) {}
    fn node_state(&self, _state: &ServiceState, _sample: &StateSample) {}
    fn node_event(&self, _state: &ServiceState, _event: &EventSample) {}
    fn pairing(&self, _state: &ServiceState, _pairing: &payload::Pairing) {}
    /// A remote-shell response chunk (or its terminal error) of node `node`.
    fn shell(&self, _state: &ServiceState, _node: u32, _rsp: &payload::ShellRsp) {}
    /// A line the dongle logged (local mode only); the last ones are also in
    /// [`ServiceState::gateway_log`].
    fn gateway_log(&self, _state: &ServiceState, _line: &str) {}
    fn settings_changed(&self, _state: &ServiceState, _old: &Settings, _new: &Settings) {}
    /// A message for the MQTT explorer, as stored in the feed (secret values blanked).
    fn mqtt_message(&self, _state: &ServiceState, _message: &MqttMessage) {}
}

/// An observer that hears nothing (tests, a headless run).
pub struct Silent;

impl Observer for Silent {}
