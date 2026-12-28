//! What the service knows, for the window and for its own decisions: the gateway's, the link's and
//! the broker's state, the gateway's retained status, statistics and pairing window, and the
//! registry with each node's latest values. The hub thread is its only writer; anyone may read a
//! [`Snapshot`]. Every type here is plain data with serde, as the app's IPC carries it.

use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde::Serialize;
pub use tower_host::port::Chosen;
use tower_mqtt::payload;

use crate::Paths;
use crate::mqtt_log::{MqttLog, MqttMessage};
use crate::ports::{GatewayDongle, Ports};
use crate::settings::Settings;

/// The gateway log lines kept (the Nodes page's "Gateway log", MCP's `get_gateway_log`).
pub const GATEWAY_LOG_LINES: usize = 200;

/// The local gateway.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GatewayState {
    /// Not run here: remote mode.
    Off,
    /// No Radio Dongle among the USB serial ports (or several, none of them the one used last,
    /// which the settings must choose between): looking again every few seconds.
    Searching {
        reason: String,
        /// The Radio Dongles the settings can choose between (empty when there is no choice).
        dongles: Vec<SeenDongle>,
    },
    Starting {
        port: String,
        /// The port's USB serial number (none in the simulation, or for a port without one).
        usb_serial: Option<String>,
        /// How the dongle was chosen (none in the simulation).
        chosen: Option<Chosen>,
    },
    /// The bridge runs (its firmware and version are in `gateway/status`, [`Snapshot::status`]).
    Running {
        /// Where the dongle is now: the bridge follows it by its USB serial number into another
        /// socket.
        port: String,
        addr: String,
        /// The serial link: down while the dongle is unplugged (the bridge reopens it).
        serial_up: bool,
        usb_serial: Option<String>,
        chosen: Option<Chosen>,
    },
    /// The device on the port is not a gateway this build can drive (other firmware, another
    /// schema): tried again when the USB ports change.
    Refused { port: Option<String>, reason: String },
    /// The port is open by another program (`tower gateway`, `tower console`).
    Busy { port: Option<String>, error: String },
    /// It could not start, or stopped (the configuration, the broker, the engine).
    Lost { error: String },
}

impl GatewayState {
    /// The dongle the local gateway holds, starting or running: its port and its USB serial
    /// number.
    pub(crate) fn dongle(&self) -> Option<GatewayDongle> {
        match self {
            Self::Starting { port, usb_serial, .. } | Self::Running { port, usb_serial, .. } => {
                Some(GatewayDongle {
                    port: port.clone(),
                    usb_serial: usb_serial.clone(),
                })
            }
            Self::Off
            | Self::Searching { .. }
            | Self::Refused { .. }
            | Self::Busy { .. }
            | Self::Lost { .. } => None,
        }
    }
}

/// A Radio Dongle on USB, one the settings could name as the gateway's.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SeenDongle {
    pub port: String,
    /// The USB bridge's serial number (`bc-usb-dongle-...`).
    pub usb_serial: Option<String>,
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

/// One node: its registry row, its pending remote-shell queue, its properties' latest values.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct NodeState {
    #[serde(flatten)]
    pub node: payload::Node,
    pub addr_num: u32,
    pub pending: Vec<payload::PendingEntry>,
    /// Retained `state/{prop}` values by property name.
    pub states: BTreeMap<String, payload::State>,
    /// When the node was last heard (Unix seconds): the newest of its states' and events' `ts`
    /// and of what a live registry row's `last_seen` (aged by the bridge) dates; a node heard
    /// before the app started has it from its first row.
    pub heard_ts: Option<u64>,
}

/// A property's new value (`nodes/{addr}/state/{prop}`).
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
    /// `/`). A new one in the settings applies at once in remote mode, at the next start in
    /// local mode (the gateway publishes under it).
    pub prefix: String,
    /// The retained `gateway/status`, `gateway/stats`, `gateway/pairing`.
    pub status: Option<payload::Status>,
    pub stats: Option<payload::Stats>,
    pub pairing: Option<payload::Pairing>,
    pub nodes: BTreeMap<u32, NodeState>,
    /// Saved settings apply only at the app's next start: the local gateway started with others
    /// and runs on (it cannot be stopped), and they would not keep it as it runs (another dongle
    /// chosen, another broker or prefix).
    pub restart_pending: bool,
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
    pub(crate) inner: RwLock<Snapshot>,
    /// The MQTT explorer's feed, apart from the snapshot (it is large and read by sequence).
    pub(crate) mqtt: Mutex<MqttLog>,
    /// The last lines the dongle logged (local mode), oldest first.
    gateway_log: Mutex<VecDeque<String>>,
    /// The ports the app is flashing or pairing on, kept from the supervisor (`ports`).
    pub(crate) ports: Arc<Ports>,
    /// The one stop flag: set when the hub thread ends, however it ends (its guard). It ends the
    /// supervisor, which holds a clone, and makes the handle's device actions refuse.
    pub(crate) stopped: Arc<AtomicBool>,
}

impl ServiceState {
    pub(crate) fn new(
        paths: Paths,
        simulated: bool,
        program: String,
        version: String,
        firmware_dir: Option<PathBuf>,
        settings: Settings,
        first_run: bool,
    ) -> Self {
        let mqtt = Mutex::new(MqttLog::new(settings.mqtt_log_size as usize));
        Self {
            paths,
            simulated,
            program,
            version,
            firmware_dir,
            mqtt,
            gateway_log: Mutex::new(VecDeque::with_capacity(GATEWAY_LOG_LINES)),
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
                restart_pending: false,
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
