//! The service's Observer calls as webview events (docs/gui/design.md, *Events*). The payloads
//! are the hub's own serde types, so the front end's `lib/types.ts` mirrors `tower_hub::state`.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tauri::{AppHandle, Emitter};
use tower_hub::console::{ConsoleLine, ConsoleState};
use tower_hub::flows::{FlowsLine, FlowsState};
use tower_hub::payload::{self, Pairing};
use tower_hub::rules::{Rule, RuleLine};
use tower_hub::state::{
    ApiState, BrokerState, EventSample, GatewayState, LinkState, NodeState, ServiceState, StateSample,
};
use tower_hub::{MqttMessage, Observer, Settings};

use crate::commands::Console;
use crate::window_settings;

/// The MQTT explorer's messages go to the window in batches this often: one event per message
/// would cost a webview round trip each when a gateway reconnects and replays its retained tree.
const MQTT_BATCH_EVERY: Duration = Duration::from_millis(100);

pub struct AppObserver {
    app: AppHandle,
    /// MQTT messages waiting for the next batch.
    mqtt: Arc<Mutex<Vec<MqttMessage>>>,
}

impl AppObserver {
    pub fn new(app: AppHandle) -> Self {
        let mqtt: Arc<Mutex<Vec<MqttMessage>>> = Arc::default();
        {
            let (app, mqtt) = (app.clone(), mqtt.clone());
            // Lives as long as the app (the process ends it).
            let spawned = std::thread::Builder::new()
                .name("mqtt-batches".into())
                .spawn(move || {
                    loop {
                        std::thread::sleep(MQTT_BATCH_EVERY);
                        let batch = std::mem::take(&mut *mqtt.lock().unwrap_or_else(|e| e.into_inner()));
                        if !batch.is_empty()
                            && let Err(e) = app.emit("mqtt-messages", batch)
                        {
                            tracing::debug!("emitting mqtt-messages: {e}");
                        }
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!("the MQTT explorer gets no live messages: {e}");
            }
        }
        Self { app, mqtt }
    }

    fn emit<T: serde::Serialize + Clone>(&self, event: &str, payload: T) {
        if let Err(e) = self.app.emit(event, payload) {
            tracing::debug!("emitting {event}: {e}");
        }
    }
}

/// What is known of a property table, sent when it comes (`Snapshot::tables` has those known before).
#[derive(Clone, serde::Serialize)]
struct Table {
    fingerprint: String,
    table: payload::Table,
}

/// A set that will not reach its node.
#[derive(Clone, serde::Serialize)]
struct Rejected {
    addr: u32,
    prop: String,
    #[serde(flatten)]
    rejected: payload::Rejected,
}

/// A piece of the answer to a line of a node's shell; `get_node_shell` has the whole.
#[derive(Clone, serde::Serialize)]
struct NodeShell {
    addr: u32,
    id: String,
    done: bool,
}

/// The gateway's retained status and statistics, sent together on every refresh.
#[derive(Clone, serde::Serialize)]
struct Status {
    status: Option<payload::Status>,
    stats: Option<payload::Stats>,
}

impl Observer for AppObserver {
    fn refresh(&self, state: &ServiceState) {
        let s = state.snapshot();
        self.emit(
            "gateway-status",
            Status {
                status: s.status,
                stats: s.stats,
            },
        );
    }

    fn gateway(&self, _: &ServiceState, gateway: &GatewayState) {
        self.emit("gateway-state", gateway);
    }

    fn link(&self, _: &ServiceState, link: &LinkState) {
        self.emit("link-state", link);
    }

    fn broker(&self, _: &ServiceState, broker: &BrokerState) {
        self.emit("broker-state", broker);
    }

    fn api(&self, _: &ServiceState, api: &ApiState) {
        self.emit("api-state", api);
    }

    fn registry(&self, _: &ServiceState, nodes: &[NodeState]) {
        self.emit("nodes", nodes);
    }

    fn node_state(&self, _: &ServiceState, sample: &StateSample) {
        self.emit("node-state", sample);
    }

    fn node_event(&self, _: &ServiceState, event: &EventSample) {
        self.emit("node-event", event);
    }

    fn radio(&self, _: &ServiceState, sample: &StateSample) {
        self.emit("radio", sample);
    }

    fn table(&self, _: &ServiceState, fingerprint: u32, table: &payload::Table) {
        let fingerprint = tower_hub::tables::hex(fingerprint);
        let table = table.clone();
        self.emit("node-table", Table { fingerprint, table });
    }

    fn rejected(&self, _: &ServiceState, addr: u32, prop: &str, rejected: &payload::Rejected) {
        let (prop, rejected) = (prop.to_string(), rejected.clone());
        self.emit("set-rejected", Rejected { addr, prop, rejected });
    }

    fn shell(&self, _: &ServiceState, addr: u32, rsp: &payload::ShellRsp) {
        let (id, done) = (rsp.id.clone(), rsp.done);
        self.emit("node-shell", NodeShell { addr, id, done });
    }

    fn pairing(&self, _: &ServiceState, pairing: &Pairing) {
        self.emit("pairing", pairing);
    }

    fn gateway_log(&self, _: &ServiceState, line: &str) {
        self.emit("gateway-log", line);
    }

    fn settings_changed(&self, _: &ServiceState, _old: &Settings, new: &Settings) {
        self.emit("settings-changed", window_settings::shown(new));
    }

    fn mqtt_message(&self, _: &ServiceState, message: &MqttMessage) {
        self.mqtt
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(message.clone());
    }

    /// Batched by the service.
    fn console(&self, _: &ServiceState, console: Option<&ConsoleState>, new: &[ConsoleLine]) {
        let (console, lines) = (console.cloned(), new.to_vec());
        self.emit("console", Console { console, lines });
    }

    fn rules(&self, _: &ServiceState, rules: &[Rule]) {
        self.emit("rules", rules);
    }

    fn rule_log(&self, _: &ServiceState, new: &[RuleLine]) {
        self.emit("rule-log", new);
    }

    fn flows(&self, _: &ServiceState, flows: &FlowsState) {
        self.emit("flows-state", flows);
    }

    /// Batched by the service.
    fn flows_log(&self, _: &ServiceState, new: &[FlowsLine]) {
        self.emit("flows-log", new);
    }
}
