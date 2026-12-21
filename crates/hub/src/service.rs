//! The service: [`Service::start`] takes the data folder's lock, loads the settings and starts
//! the hub thread (and with it the supervisor or the remote link); its methods are what the
//! front end calls.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::Paths;
use crate::devices::{self, Described, Device, DeviceError, FlashStep};
use crate::error::{PublishError, RpcError};
use crate::gateway_op::{ANSWER_WITHIN, GatewayOp};
use crate::hub::Hub;
use crate::lock::{Holder, InstanceLock};
use crate::msg::HubMsg;
use crate::observer::Observer;
use crate::ports::Claim;
use crate::settings::{Applied, Found, Settings};
use crate::simulate::Pace;
use crate::state::{GatewayState, ServiceState};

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

impl ServiceHandle {
    /// The port the local gateway holds (starting or running).
    fn gateway_port(&self) -> Option<String> {
        match &self.state().snapshot().gateway {
            GatewayState::Starting { port } | GatewayState::Running { port, .. } => Some(port.clone()),
            _ => None,
        }
    }

    /// Claim a port for an action: refused while the gateway or another action holds it.
    fn claim(&self, port: &str) -> Result<Claim<'_>, DeviceError> {
        if self.gateway_port().as_deref() == Some(port) {
            return Err(DeviceError::HeldByGateway);
        }
        self.state()
            .ports
            .claim(port)
            .ok_or_else(|| DeviceError::Busy("the app is already working on this board".into()))
    }

    /// The TOWER boards on USB.
    pub fn devices(&self) -> Result<Vec<Device>, DeviceError> {
        devices::list(self.gateway_port().as_deref())
    }

    /// What a free port runs (its answer to `Describe`; nothing is reset or written).
    pub fn describe_device(&self, port: &str) -> Result<Described, DeviceError> {
        let _claim = self.claim(port)?;
        devices::describe(port)
    }

    /// Reset a board into its application (the NRST pulse).
    pub fn reset_device(&self, port: &str) -> Result<(), DeviceError> {
        let _claim = self.claim(port)?;
        devices::reset(port)
    }

    /// Flash `image` onto the board on `port` over its UART bootloader: erase the image's
    /// footprint, write, verify, start it. Blocks until done; `progress` sees every step.
    pub fn flash_device(
        &self,
        port: &str,
        image: &[u8],
        progress: &mut dyn FnMut(FlashStep),
    ) -> Result<(), DeviceError> {
        if devices::list(None)?
            .iter()
            .any(|d| d.port == port && d.board == devices::BoardKind::CoreModuleR1)
        {
            return Err(DeviceError::Unsupported);
        }
        let _claim = self.claim(port)?;
        let target = devices::open_for_flash(port)?;
        let result = target.flash(image, progress);
        // A refused dongle may now run the gateway: the supervisor looks again.
        self.state().ports.nudge();
        result
    }

    /// Pair the node on `port` to the gateway by its cable (the CLI's `tower nodes add --port`):
    /// probe it, learn the gateway's band and channel, mint the key here, register the node on
    /// the gateway (`node_add`), then install the credentials on the node (`Provision`, a typed
    /// frame, so the key never shows in a log); a node that does not take them is removed from
    /// the gateway again. Returns the node's address.
    pub fn pair_by_cable(&self, port: &str, name: &str) -> Result<String, DeviceError> {
        let _claim = self.claim(port)?;
        // 1. The node.
        let node = devices::probe_node(port)?;
        let addr = node.addr.clone();
        // 2. The gateway's network. `describe` and `node_add` are raw RPCs, not `GatewayOp`s:
        // steps of this pairing rather than a front end's request, and `node_add` carries the
        // key, which an op's `Debug` would print.
        let gw = self
            .rpc("describe", serde_json::Value::Null, ANSWER_WITHIN)
            .map_err(gateway_error)?;
        let (gw_addr, band, channel) = devices::gateway_params(&gw)?;
        // 3. The key, minted on this computer.
        let key = tower_mqtt::client::mint_key().map_err(|e| DeviceError::Failed(format!("{e:#}")))?;
        // 4. The gateway first: a node provisioned toward a gateway that does not know it would
        // send into rejection. It waits as long as any request: a shorter wait could give up on a
        // `node_add` that still succeeds, leaving a node the gateway knows and the board does not.
        self.rpc(
            "node_add",
            serde_json::json!({
                "addr": addr,
                "key": tower_mqtt::client::key_hex(&key),
                "name": name.trim(),
                "sleeping": true,
            }),
            ANSWER_WITHIN,
        )
        .map_err(gateway_error)?;
        // 5. The node; it reboots into its new identity on success.
        match node.install(gw_addr, band, channel, key) {
            Ok(()) => {
                tracing::info!("node {addr} paired by cable on {port}");
                Ok(addr)
            }
            Err(failure) => {
                // No phantom node on the gateway.
                let _ = self.gateway(GatewayOp::Remove { addr });
                Err(failure)
            }
        }
    }
}

fn gateway_error(e: RpcError) -> DeviceError {
    DeviceError::Gateway(e.to_string())
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.tx.send(HubMsg::Shutdown);
    }
}
