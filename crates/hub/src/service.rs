//! The service: [`Service::start`] takes the data folder's lock, loads the settings and starts
//! the hub thread (and with it the supervisor or the remote link); its methods are what the
//! front end calls.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::Paths;
use crate::hub::{Hub, HubMsg};
use crate::lock::{Holder, InstanceLock};
use crate::observer::Observer;
use crate::settings::{Found, Settings};
use crate::simulate::Pace;
use crate::state::ServiceState;

/// How a service is started.
pub struct ServiceConfig {
    pub paths: Paths,
    /// Run a simulated gateway (`simulate::FakeDongle`) at this pace instead of looking for a
    /// Radio Dongle (local mode); use a data folder of its own (`Paths::resolve`'s `simulated`).
    pub simulated: Option<Pace>,
    /// The program that runs it (named in the lock file to the next one), and its version.
    pub program: String,
    pub version: String,
    pub observer: Arc<dyn Observer>,
}

/// Why [`Service::start`] failed.
#[derive(Debug)]
pub enum StartError {
    /// Another TOWER program uses the data folder.
    AlreadyRunning(Holder),
    /// The lock or a thread could not be set up.
    Io(std::io::Error),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::AlreadyRunning(holder) => write!(f, "{holder} already uses this data folder"),
            Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for StartError {}

/// Why an RPC ([`ServiceHandle::rpc`]) got no answer.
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

/// What the front ends ask of the gateway ([`ServiceHandle::gateway`]; docs/cli/mqtt-api.md,
/// section 4). An `addr` is a node's address or its current name.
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
    fn name(&self) -> &'static str {
        match self {
            Self::OpenPairing(_) => "node_add_ota",
            Self::CancelPairing => "pairing_cancel",
            Self::Rename { .. } => "node_rename",
            Self::Remove { .. } => "node_remove",
            Self::Reboot => "reboot",
        }
    }

    fn params(&self) -> serde_json::Value {
        match self {
            Self::OpenPairing(window) => serde_json::json!({ "window": window.as_secs() }),
            Self::Rename { addr, name } => serde_json::json!({ "addr": addr, "name": name.trim() }),
            Self::Remove { addr } => serde_json::json!({ "addr": addr }),
            Self::CancelPairing | Self::Reboot => serde_json::json!({}),
        }
    }

    /// How long its answer may take.
    fn timeout(&self) -> Duration {
        match self {
            Self::OpenPairing(window) => Duration::from_secs(window.as_secs()) + PAIRING_MARGIN,
            Self::CancelPairing | Self::Rename { .. } | Self::Remove { .. } | Self::Reboot => ANSWER_WITHIN,
        }
    }
}

/// Why [`ServiceHandle::publish`] sent nothing.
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

/// When saved settings take effect.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Applied {
    Now,
    /// They change what the gateway runs with: at the next start of the service.
    AtNextStart,
}

/// What a front end calls the running service through: its state and its requests
/// ([`Service::handle`] gives one). Cheap to clone and to share between threads; every clone
/// talks to the same hub thread, and its calls answer [`RpcError::Stopped`] once the service
/// stopped.
#[derive(Clone)]
pub struct ServiceHandle {
    state: Arc<ServiceState>,
    tx: Sender<HubMsg>,
}

/// The running service. Dropping it stops it without waiting; [`shutdown`](Self::shutdown)
/// waits. Its requests are the [`ServiceHandle`]'s: it dereferences to one, and
/// [`handle`](Self::handle) clones it.
pub struct Service {
    handle: ServiceHandle,
    hub: Mutex<Option<JoinHandle<()>>>,
    /// Held until the service is dropped.
    _lock: InstanceLock,
}

impl std::ops::Deref for Service {
    type Target = ServiceHandle;

    fn deref(&self) -> &ServiceHandle {
        &self.handle
    }
}

impl Service {
    /// Take the lock, load the settings (writing them on the first run, after a file that needed
    /// repair, and when validation changed them, such as a generated API token), start the hub
    /// thread. The gateway, the broker and the link come up in the background: the observer hears
    /// about each.
    pub fn start(config: ServiceConfig) -> Result<Self, StartError> {
        let lock =
            match InstanceLock::acquire(&config.paths.lock(), &config.program).map_err(StartError::Io)? {
                Ok(lock) => lock,
                Err(holder) => return Err(StartError::AlreadyRunning(holder)),
            };
        let path = config.paths.settings();
        let loaded = Settings::load(&path);
        if let Found::Problem(why) = &loaded.found {
            tracing::warn!("{}: {why}", path.display());
        }
        if loaded.needs_save()
            && let Err(e) = loaded.settings.save(&path)
        {
            tracing::warn!("saving {}: {e}", path.display());
        }
        let first_run = loaded.found == Found::FirstRun;
        let state = Arc::new(ServiceState::new(
            config.paths,
            config.simulated.is_some(),
            config.program,
            config.version,
            loaded.settings,
            first_run,
        ));
        let (tx, rx) = mpsc::channel();
        let hub = Hub::spawn(state.clone(), config.observer, tx.clone(), rx, config.simulated)
            .map_err(StartError::Io)?;
        Ok(Self {
            handle: ServiceHandle { state, tx },
            hub: Mutex::new(Some(hub)),
            _lock: lock,
        })
    }

    /// A handle for a front end's own thread or server to keep (an MCP server); its calls answer
    /// [`RpcError::Stopped`] once the service stopped.
    pub fn handle(&self) -> ServiceHandle {
        self.handle.clone()
    }

    /// Stop the service and wait up to `timeout` for the hub thread; `false` if it did not end
    /// in time. Takes `&self`, so a front end that shares the service (the app's commands) can
    /// stop it; later calls answer [`RpcError::Stopped`]. A local gateway's threads stay until
    /// the process ends (the module docs of `supervisor`); the lock is released when the
    /// service is dropped.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        let _ = self.tx.send(HubMsg::Shutdown);
        let Some(hub) = self.hub.lock().unwrap_or_else(|e| e.into_inner()).take() else {
            return true;
        };
        let deadline = Instant::now() + timeout;
        while !hub.is_finished() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = hub.join();
        true
    }
}

impl ServiceHandle {
    /// What the service knows.
    pub fn state(&self) -> &Arc<ServiceState> {
        &self.state
    }

    /// One RPC on `gateway/cmd` (docs/cli/mqtt-api.md, section 4), the raw path: any op by its
    /// name, within the caller's timeout. Front ends call [`gateway`](Self::gateway), which knows
    /// each request's params and answer time. `Ok` is the answer's `data`. Blocks until the
    /// answer, the timeout or the link's end; call it off the UI thread.
    pub fn rpc(
        &self,
        op: &str,
        params: serde_json::Value,
        timeout: Duration,
    ) -> Result<serde_json::Value, RpcError> {
        let (reply, answer) = mpsc::channel();
        let msg = HubMsg::Rpc {
            op: op.to_string(),
            params,
            timeout,
            reply,
        };
        if self.tx.send(msg).is_err() {
            return Err(RpcError::Stopped);
        }
        answer.recv().unwrap_or(Err(RpcError::Stopped))
    }

    /// One request to the gateway, within the time its kind takes: `Ok` is the answer's `data`.
    /// Blocks; call it off the UI thread.
    pub fn gateway(&self, op: GatewayOp) -> Result<serde_json::Value, RpcError> {
        self.rpc(op.name(), op.params(), op.timeout())
    }

    /// Publish one message (the MQTT explorer's form); it enters the explorer's feed as ours.
    /// Returns once the message is queued on the link, not when the broker has it.
    pub fn publish(&self, topic: &str, payload: Vec<u8>, qos: u8, retain: bool) -> Result<(), PublishError> {
        let (reply, answer) = mpsc::channel();
        let msg = HubMsg::Publish {
            topic: topic.to_string(),
            payload,
            qos,
            retain,
            reply,
        };
        if self.tx.send(msg).is_err() {
            return Err(PublishError::Stopped);
        }
        answer.recv().unwrap_or(Err(PublishError::Stopped))
    }

    /// Empty the MQTT explorer's feed (its sequence numbers keep counting).
    pub fn clear_mqtt_log(&self) {
        let _ = self.tx.send(HubMsg::ClearMqttLog);
    }

    /// Check and save new settings, and take them on (the observer hears `settings_changed`).
    /// `Err` is what is wrong with them; nothing was saved then.
    pub fn save_settings(&self, settings: Settings) -> Result<Applied, String> {
        let (reply, answer) = mpsc::channel();
        let msg = HubMsg::Settings {
            settings: Box::new(settings),
            reply,
        };
        if self.tx.send(msg).is_err() {
            return Err("the service stopped".into());
        }
        answer
            .recv()
            .unwrap_or_else(|_| Err("the service stopped".into()))
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.tx.send(HubMsg::Shutdown);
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
