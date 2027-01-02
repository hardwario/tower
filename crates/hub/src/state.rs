//! What the service knows, for the window and for its own decisions: the gateway's, the link's and
//! the broker's state, the gateway's retained status, statistics and pairing window, and the
//! registry with each node's latest values. The hub thread is its only writer; anyone may read a
//! [`Snapshot`]. Every type here is plain data with serde, as the app's IPC carries it.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde::Serialize;
use tower_mqtt::payload;

use crate::Paths;
use crate::console::{ConsoleLine, ConsoleLog, ConsoleState};
use crate::dashboard::{self, Card};
use crate::flows::{FlowsConfig, FlowsLine, FlowsSaid, FlowsState};
use crate::history::History;
use crate::lines::Lines;
use crate::mqtt_log::{MqttLog, MqttMessage};
use crate::ports::Ports;
use crate::rules::{self, Rule, RuleLine, RuleSaid};
use crate::service::ServiceConfig;
use crate::settings::{Settings, generate_token};
use crate::usb::Usb;

/// The gateway log lines kept (the Nodes page's "Gateway log", MCP's `get_gateway_log`).
pub const GATEWAY_LOG_LINES: usize = 200;

/// The local gateway.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GatewayState {
    /// Not run here: remote mode.
    Off,
    /// The gateway waits for a Radio Dongle: none is chosen (`settings.gateway.dongle`), or the
    /// chosen one is not plugged in. It starts, or resumes with its nodes, once it is.
    Asking {
        /// The Radio Dongles plugged in now, for the user to choose from.
        dongles: Vec<SeenDongle>,
    },
    /// The gateway starts on the chosen dongle, or resumes on it once it was plugged back in.
    Starting { port: String, usb_serial: String },
    /// The bridge runs (its firmware and version are in `gateway/status`, [`Snapshot::status`]).
    Running {
        port: String,
        usb_serial: String,
        /// The gateway's radio address.
        addr: String,
    },
    /// The chosen dongle is not a gateway this build can drive (other firmware, another schema), or
    /// two dongles have its number: tried again when the USB ports change.
    Refused {
        port: Option<String>,
        /// For a front end to say it in its own words; `reason` has the details, for people.
        why: RefusedWhy,
        reason: String,
    },
    /// The app flashes the dongle. The gateway goes on right after.
    Flashing { port: String, usb_serial: String },
    /// The port is open by another program (`tower gateway`, `tower console`).
    Busy { port: Option<String>, error: String },
    /// It could not start, or stopped (the configuration, the broker, the engine).
    Lost { why: LostWhy, error: String },
}

/// What is wrong with the chosen dongle.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusedWhy {
    /// A Radio Dongle with other firmware than the gateway's: flashing it helps.
    OtherFirmware,
    /// A board of another kind: flashing it would overwrite a node.
    OtherBoard,
    /// Firmware of another schema.
    Mismatch,
    /// It says nothing.
    Silent,
    /// Several dongles have the chosen number.
    SameNumber,
    /// It was asked, and the answer was not one (refused, damaged, the link failed).
    NoAnswer,
}

/// What kept the gateway from running.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LostWhy {
    /// A setting is wrong: it waits for another one.
    Settings,
    /// The embedded broker ([`BrokerState::Error`] says so too).
    Broker,
    /// Anything else: tried again.
    Other,
}

/// A Radio Dongle on USB, one the user can choose as the gateway's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SeenDongle {
    pub port: String,
    /// The USB bridge's serial number (`bc-usb-dongle-...`).
    pub usb_serial: String,
}

/// The MQTT link the service reads the network through.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum LinkState {
    Disconnected,
    Connecting {
        target: String,
        error: Option<String>,
    },
    Connected {
        target: String,
    },
    /// The link cannot be set up as the settings are (a login half given, an unreadable TLS
    /// file, a host that does not parse): no retry until they change.
    Failed {
        target: String,
        error: String,
    },
    /// The gateway publishes another payload schema (`gateway/status`'s `schema`): one of the two
    /// was built from another checkout.
    SchemaMismatch {
        theirs: u32,
        ours: u32,
    },
}

/// The embedded broker (local mode).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum BrokerState {
    Off,
    Listening { addr: String, tls: bool, login: bool },
    Error { message: String },
}

/// The local HTTP server of the MCP endpoint (`settings.api`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ApiState {
    Off,
    Listening {
        addr: String,
    },
    /// It could not listen (the port is taken); tried again when its port or its switch change.
    Error {
        message: String,
    },
}

/// One node: its registry row, the commands waiting for it, its properties' latest values.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NodeState {
    #[serde(flatten)]
    pub node: payload::Node,
    pub addr_num: u32,
    /// The commands on their way to it (`nodes/{addr}/queue`).
    pub queue: Vec<payload::Queued>,
    /// Retained `state/{prop}` and `setting/{prop}` values by property name; after a start those that the
    /// history has, until the node says them again.
    pub states: BTreeMap<String, payload::State>,
    /// When the node was last heard (Unix seconds): the newest of its registry row's `last_seen`
    /// and of its states' and events' `ts`.
    pub heard_ts: Option<u64>,
}

/// A property's new value (`nodes/{addr}/state/{prop}` or `setting/{prop}`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct StateSample {
    pub addr: u32,
    pub prop: String,
    pub value: serde_json::Value,
    pub ts: u64,
}

/// One event (`nodes/{addr}/event/{prop}`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct EventSample {
    pub addr: u32,
    pub prop: String,
    pub value: serde_json::Value,
    pub count: u32,
    pub counter: u32,
    pub ts: u64,
}

/// Everything at one moment.
#[derive(Clone, Debug, Serialize)]
pub struct Snapshot {
    pub settings: Arc<Settings>,
    /// The settings file did not exist: the first run (the GUI's first-run card).
    pub first_run: bool,
    pub gateway: GatewayState,
    pub link: LinkState,
    pub broker: BrokerState,
    pub api: ApiState,
    /// The topic prefix the service reads and publishes under, normalized (`""` or ending in
    /// `/`): in local mode the one the gateway started with, which a new one in the settings starts
    /// again.
    pub prefix: String,
    /// The retained `gateway/status`, `gateway/stats`, `gateway/pairing`.
    pub status: Option<payload::Status>,
    pub stats: Option<payload::Stats>,
    pub pairing: Option<payload::Pairing>,
    pub nodes: BTreeMap<u32, NodeState>,
    pub rules: Vec<Rule>,
    /// How the user arranged the Dashboard.
    pub cards: Vec<Card>,
    /// The open console.
    pub console: Option<ConsoleState>,
    /// Node-RED, for the Flows page.
    pub flows: FlowsState,
}

/// The service's state, shared by the hub thread (its only writer), the service's handles and
/// the observer. It lives as long as anyone holds it: a handle reads it after the service
/// stopped too.
pub struct ServiceState {
    pub paths: Paths,
    pub simulated: bool,
    /// The program that runs the service (`tower-gui`), and its version.
    pub program: String,
    pub version: String,
    /// The matched firmware set ([`ServiceConfig::firmware_dir`](crate::ServiceConfig)).
    pub firmware_dir: Option<PathBuf>,
    /// Where the program has Node-RED, if it does ([`ServiceConfig::flows`](crate::ServiceConfig)).
    pub(crate) flows: Option<FlowsConfig>,
    /// Opens Node-RED's editor: new for each run of the service, and written nowhere.
    pub(crate) flows_token: String,
    pub(crate) inner: RwLock<Snapshot>,
    /// The MQTT explorer's feed, apart from the snapshot (it is large and read by sequence).
    pub(crate) mqtt: Mutex<MqttLog>,
    /// The console's lines, apart for the same reasons.
    console: Mutex<ConsoleLog>,
    flows_log: Mutex<Lines<FlowsSaid>>,
    /// What the rules did.
    rule_log: Mutex<Lines<RuleSaid>>,
    /// The last lines the dongle logged (local mode), oldest first.
    gateway_log: Mutex<VecDeque<String>>,
    /// What the nodes said, on disk.
    pub(crate) history: History,
    /// The USB ports and the gateway's dongle: the computer's, or the simulated ones.
    pub(crate) usb: Arc<dyn Usb>,
    /// The ports the app works on, which the supervisor waits for (`ports`).
    pub(crate) ports: Arc<Ports>,
    /// The one stop flag: set when the hub thread ends, however it ends (its guard). It ends the
    /// supervisor, which holds a clone, and makes the handle's device actions refuse.
    pub(crate) stopped: Arc<AtomicBool>,
}

impl ServiceState {
    pub(crate) fn new(config: ServiceConfig, usb: Arc<dyn Usb>, settings: Settings, first_run: bool) -> Self {
        let mqtt = Mutex::new(MqttLog::new(settings.mqtt_log_size as usize));
        let rules = rules::load(&config.paths.rules());
        let cards = dashboard::load(&config.paths.dashboard());
        let history = History::start(config.paths.history(), settings.retention_days);
        if let Some(past) = usb.past() {
            history.replace(past);
        }
        Self {
            history,
            paths: config.paths,
            simulated: usb.simulated(),
            program: config.program,
            version: config.version,
            firmware_dir: config.firmware_dir,
            flows: config.flows,
            flows_token: generate_token(),
            mqtt,
            console: Mutex::default(),
            flows_log: Mutex::default(),
            rule_log: Mutex::default(),
            gateway_log: Mutex::new(VecDeque::with_capacity(GATEWAY_LOG_LINES)),
            usb,
            ports: Arc::default(),
            stopped: Arc::default(),
            inner: RwLock::new(Snapshot {
                prefix: tower_mqtt::topics::normalize_prefix(&settings.prefix),
                settings: Arc::new(settings),
                first_run,
                gateway: GatewayState::Off,
                link: LinkState::Disconnected,
                broker: BrokerState::Off,
                api: ApiState::Off,
                status: None,
                stats: None,
                pairing: None,
                nodes: BTreeMap::new(),
                rules,
                cards,
                console: None,
                flows: FlowsState::Off,
            }),
        }
    }

    /// Whether the service stopped: its hub thread ended, so the state no longer changes (it
    /// still reads, as the service left it) and every request answers `Error::Stopped`.
    pub fn stopped(&self) -> bool {
        self.stopped.load(Ordering::Relaxed)
    }

    /// Everything, now.
    pub fn snapshot(&self) -> Snapshot {
        self.read().clone()
    }

    /// The settings in force.
    pub fn settings(&self) -> Arc<Settings> {
        self.read().settings.clone()
    }

    /// The registry, in address order.
    pub fn nodes(&self) -> Vec<NodeState> {
        self.read().nodes.values().cloned().collect()
    }

    pub fn gateway(&self) -> GatewayState {
        self.read().gateway.clone()
    }

    /// Whether the app pairs a node with the gateway that runs here: a pairing window is open on it, or a
    /// node gets its key by cable. The end of the gateway would cut it off.
    pub(crate) fn is_pairing(&self) -> bool {
        let s = self.read();
        let running = matches!(s.gateway, GatewayState::Running { .. });
        let window = s.pairing.as_ref().is_some_and(payload::Pairing::is_open);
        running && (window || self.ports.pairing_by_cable())
    }

    pub fn link(&self) -> LinkState {
        self.read().link.clone()
    }

    /// The MQTT explorer's messages after sequence number `after` (all with `None`), oldest
    /// first.
    pub fn mqtt_log(&self, after: Option<u64>) -> Vec<MqttMessage> {
        self.mqtt_ring().since(after)
    }

    /// The last `limit` lines the dongle logged, oldest first.
    pub fn gateway_log(&self, limit: usize) -> Vec<String> {
        let log = self.gateway_log.lock().unwrap_or_else(|e| e.into_inner());
        log.iter()
            .skip(log.len().saturating_sub(limit))
            .cloned()
            .collect()
    }

    pub(crate) fn push_gateway_log(&self, line: &str) {
        let mut log = self.gateway_log.lock().unwrap_or_else(|e| e.into_inner());
        if log.len() == GATEWAY_LOG_LINES {
            log.pop_front();
        }
        log.push_back(line.to_string());
    }

    /// The console's lines after number `after` (all with `None`), oldest first. They stay when it is
    /// closed, until one is opened on another board.
    pub fn console_lines(&self, after: Option<u64>) -> Vec<ConsoleLine> {
        self.console_log().since(after)
    }

    pub(crate) fn console_log(&self) -> std::sync::MutexGuard<'_, ConsoleLog> {
        self.console.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The lines of Node-RED's log after number `after` (all with `None`), oldest first.
    pub fn flows_log(&self, after: Option<u64>) -> Vec<FlowsLine> {
        self.flows_lines().since(after)
    }

    pub(crate) fn flows_lines(&self) -> std::sync::MutexGuard<'_, Lines<FlowsSaid>> {
        self.flows_log.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The lines of the rules' log after number `after` (all with `None`), oldest first.
    pub fn rule_log(&self, after: Option<u64>) -> Vec<RuleLine> {
        self.rule_lines().since(after)
    }

    pub(crate) fn rule_lines(&self) -> std::sync::MutexGuard<'_, Lines<RuleSaid>> {
        self.rule_log.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn mqtt_ring(&self) -> std::sync::MutexGuard<'_, MqttLog> {
        self.mqtt.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn read(&self) -> std::sync::RwLockReadGuard<'_, Snapshot> {
        // A writer that panicked left the data as it was: still the best there is.
        self.inner.read().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn write(&self) -> std::sync::RwLockWriteGuard<'_, Snapshot> {
        self.inner.write().unwrap_or_else(|e| e.into_inner())
    }
}
