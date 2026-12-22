//! The service and its handle. [`Service`] owns the run: [`Service::start`] takes the data
//! folder's lock, loads the settings and starts the hub thread, which takes the lock over and
//! starts the supervisor or the remote link. [`ServiceHandle`] is what every front end calls the
//! running service through, the device actions too.

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use crate::Paths;
use crate::devices::{self, BoardKind, Described, Device, DeviceError, FlashStep, LoadedImage};
use crate::error::Error;
use crate::gateway_op::{GatewayOp, NodeKey};
use crate::hub::Hub;
use crate::lock::{Holder, InstanceLock};
use crate::msg::{HubMsg, Reply};
use crate::observer::Observer;
use crate::ports::Claim;
use crate::scenario::{Scenario, SimCmd};
use crate::settings::{Applied, Found, Settings};
use crate::state::{GatewayState, ServiceState};

/// How a service is started.
pub struct ServiceConfig {
    pub paths: Paths,
    /// Run a simulated gateway (`simulate::FakeDongle`) on this scenario instead of looking for a
    /// Radio Dongle (local mode); use a data folder of its own (`Paths::resolve`'s `simulated`).
    pub simulated: Option<Scenario>,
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
/// talks to the same hub thread.
///
/// A handle keeps nothing running and holds no lock: it holds the state and a sender to the hub
/// thread. So it may outlive its [`Service`]: its reads then give the state as the service left
/// it, and every request answers [`Error::Stopped`], at once.
#[derive(Clone)]
pub struct ServiceHandle {
    state: Arc<ServiceState>,
    tx: Sender<HubMsg>,
    /// The hub thread, which must not make a request of its own handle ([`ask`](Self::ask)).
    hub_thread: ThreadId,
}

/// The running service: the one owner of the run. It is not `Clone`; what a front end calls goes
/// through a [`ServiceHandle`] ([`handle`](Self::handle)).
///
/// [`shutdown`](Self::shutdown) stops the service and waits for its hub thread. Dropping the
/// `Service` stops it too, but **does not wait**: the hub thread ends on its own soon after, and
/// only then is the data folder free for the next service (the hub thread holds its lock). Call
/// `shutdown` first when what comes next needs the folder.
pub struct Service {
    handle: ServiceHandle,
    /// The hub thread, until [`shutdown`](Self::shutdown) saw it end.
    hub: Mutex<Option<JoinHandle<()>>>,
}

impl Service {
    /// Take the lock, load the settings (writing them on the first run, after a file that needed
    /// repair, and when validation changed them, such as a generated API token), start the hub
    /// thread, which holds the lock from then on. The gateway, the broker and the link come up
    /// in the background, started by the hub thread: the observer hears about each. A start that
    /// fails leaves no thread running and the folder free.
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
        let hub = Hub::spawn(
            state.clone(),
            config.observer,
            lock,
            tx.clone(),
            rx,
            config.simulated,
        )
        .map_err(StartError::Io)?;
        let handle = ServiceHandle {
            state,
            tx,
            hub_thread: hub.thread().id(),
        };
        Ok(Self {
            handle,
            hub: Mutex::new(Some(hub)),
        })
    }

    /// A handle to the running service: for a command, a front end's own thread or a server (an
    /// MCP server) to call it through and to keep.
    pub fn handle(&self) -> ServiceHandle {
        self.handle.clone()
    }

    /// Stop the service and wait up to `timeout` for its hub thread to end; `false` if it did
    /// not end in time (it still stops: call again to wait longer). Once this answered `true`,
    /// the data folder is free for the next service and every handle's request answers
    /// [`Error::Stopped`]. A request waiting for the gateway is answered `Stopped` by the stop.
    /// A local gateway's threads stay until the process ends (the module docs of `supervisor`).
    ///
    /// It takes `&self`, so a front end that only shares the service (the app's managed state)
    /// can stop it.
    pub fn shutdown(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let _ = self.handle.tx.send(HubMsg::Shutdown);
        let mut hub = self.hub.lock().unwrap_or_else(|e| e.into_inner());
        // The join handle stays until the thread is seen ended, so a later call still waits.
        while hub.as_ref().is_some_and(|thread| !thread.is_finished()) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        if let Some(thread) = hub.take() {
            // A hub thread that panicked has ended as well: the folder is free.
            let _ = thread.join();
        }
        true
    }
}

/// Stops the service without waiting for the hub thread (see [`Service`]).
impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.handle.tx.send(HubMsg::Shutdown);
    }
}

impl ServiceHandle {
    /// What the service knows. It reads for as long as the handle lives, after the service
    /// stopped too (the last state then; [`ServiceState::stopped`] says so).
    pub fn state(&self) -> &ServiceState {
        &self.state
    }

    /// The one way to the hub thread, under every call that needs it: send a request with the
    /// channel its answer comes back on, and wait for the answer. The hub thread answers every
    /// request it takes; a channel it dropped unanswered is the stop (the thread ended with the
    /// request still queued or waiting for the gateway), as is a request it can no longer be
    /// sent.
    ///
    /// The hub thread itself must not ask: it would wait for the thread it runs on. That is an
    /// [`Observer`]'s callback calling a request of the handle, which a debug build refuses
    /// here.
    fn ask<T>(&self, request: impl FnOnce(Reply<T>) -> HubMsg) -> Result<T, Error> {
        debug_assert!(
            std::thread::current().id() != self.hub_thread,
            "a request of the ServiceHandle was made on the hub thread (in an Observer's callback?): \
             it would wait for the thread it runs on"
        );
        let (reply, answer) = mpsc::channel();
        self.tx.send(request(reply)).map_err(|_| Error::Stopped)?;
        answer.recv().unwrap_or(Err(Error::Stopped))
    }

    /// One request to the gateway (docs/cli/mqtt-api.md, section 4), within the time its kind
    /// takes: `Ok` is the answer's `data`. Blocks until the answer, the timeout or the link's
    /// end; call it off the UI thread.
    pub fn ask_gateway(&self, op: GatewayOp) -> Result<serde_json::Value, Error> {
        self.ask(|reply| HubMsg::AskGateway { op, reply })
    }

    /// Publish one message (the MQTT explorer's form); it enters the explorer's feed as ours.
    /// Returns once the message is queued on the link, not when the broker has it.
    pub fn publish(&self, topic: &str, payload: Vec<u8>, qos: u8, retain: bool) -> Result<(), Error> {
        self.ask(|reply| HubMsg::Publish {
            topic: topic.to_string(),
            payload,
            qos,
            retain,
            reply,
        })
    }

    /// A command to the simulated gateway (docs/gui/simulate.md): `Ok` is its answer (the new
    /// addresses of an `add_node`, else `null`). [`Error::Invalid`] when the service does not
    /// simulate or the command does not apply.
    pub fn simulate(&self, cmd: SimCmd) -> Result<serde_json::Value, Error> {
        self.ask(|reply| HubMsg::Simulate { cmd, reply })
    }

    /// Empty the MQTT explorer's feed (its sequence numbers keep counting). Returns when it is
    /// empty.
    pub fn clear_mqtt_log(&self) -> Result<(), Error> {
        self.ask(|reply| HubMsg::ClearMqttLog { reply })
    }

    /// Check and save new settings, and take them on (the observer hears `settings_changed`).
    /// [`Error::Invalid`] is what is wrong with them, [`Error::Io`] why they could not be
    /// written; nothing was saved then.
    pub fn save_settings(&self, settings: Settings) -> Result<Applied, Error> {
        self.ask(|reply| HubMsg::SaveSettings {
            settings: Box::new(settings),
            reply,
        })
    }
}

/// The device actions: the boards on USB (`devices`), each on a port the handle claims for the
/// time of the action. They run on the caller's thread and block it (a flash for a minute): call
/// them off the UI thread. They begin only while the service runs.
impl ServiceHandle {
    /// The port the local gateway holds (starting or running).
    fn gateway_port(&self) -> Option<String> {
        match self.state.gateway() {
            GatewayState::Starting { port } | GatewayState::Running { port, .. } => Some(port),
            _ => None,
        }
    }

    /// A device action begins only while the service runs: [`Error::Stopped`] once its hub
    /// thread ended. An action already running then finishes.
    fn running(&self) -> Result<(), Error> {
        if self.state.stopped() {
            return Err(Error::Stopped);
        }
        Ok(())
    }

    /// Claim a port for an action: refused once the service stopped, and while the gateway or
    /// another action holds the port.
    fn claim(&self, port: &str) -> Result<Claim<'_>, Error> {
        self.running()?;
        if self.gateway_port().as_deref() == Some(port) {
            return Err(DeviceError::HeldByGateway.into());
        }
        self.state
            .ports
            .claim(port)
            .ok_or_else(|| DeviceError::Busy("the app is already working on this board".into()).into())
    }

    /// The TOWER boards on USB, the gateway's marked (nothing is opened to list them).
    pub fn list_devices(&self) -> Result<Vec<Device>, Error> {
        self.running()?;
        Ok(devices::list(self.gateway_port().as_deref())?)
    }

    /// What a free port runs (its answer to `Describe`; nothing is reset or written).
    pub fn describe_device(&self, port: &str) -> Result<Described, Error> {
        let _claim = self.claim(port)?;
        Ok(devices::describe(port)?)
    }

    /// Reset a board into its application (the NRST pulse).
    pub fn reset_device(&self, port: &str) -> Result<(), Error> {
        let _claim = self.claim(port)?;
        Ok(devices::reset(port)?)
    }

    /// Flash `image` onto the board on `port` over its UART bootloader: erase the image's
    /// footprint, write, verify, start it. Blocks until done; `progress` sees every step, and the
    /// log gets the flash's begin and its end.
    pub fn flash_device(
        &self,
        port: &str,
        image: &LoadedImage,
        progress: &mut dyn FnMut(FlashStep),
    ) -> Result<(), Error> {
        let name = image.name();
        tracing::info!("flashing {name} onto {port}");
        let result = self.flash(port, image, progress);
        match &result {
            Ok(()) => tracing::info!("flashed {name} onto {port}"),
            Err(e) => tracing::warn!("flashing {name} onto {port} failed: {e}"),
        }
        result
    }

    fn flash(
        &self,
        port: &str,
        image: &LoadedImage,
        progress: &mut dyn FnMut(FlashStep),
    ) -> Result<(), Error> {
        self.running()?;
        if devices::list(None)?
            .iter()
            .any(|d| d.port == port && d.board == BoardKind::CoreModuleR1)
        {
            return Err(DeviceError::Unsupported.into());
        }
        let _claim = self.claim(port)?;
        let target = devices::open_for_flash(port)?;
        let result = target.flash(image.data(), progress);
        // A refused dongle may now run the gateway: the supervisor looks again.
        self.state.ports.nudge();
        Ok(result?)
    }

    /// Pair the node on `port` to the gateway by its cable (the CLI's `tower nodes add --port`):
    /// probe it, learn the gateway's band and channel, mint the key here, register the node on
    /// the gateway (`node_add`), then install the credentials on the node (`Provision`, a typed
    /// frame, so the key never shows in a log); a node that does not take them is removed from
    /// the gateway again. `name` is the node's name as typed (empty: the gateway names the node).
    /// Returns the node's address.
    pub fn pair_by_cable(&self, port: &str, name: &str) -> Result<String, Error> {
        let _claim = self.claim(port)?;
        // 1. The node.
        let node = devices::probe_node(port)?;
        let addr = node.addr.clone();
        // 2. The gateway's network.
        let gw = self.ask_gateway(GatewayOp::Describe).map_err(gateway_side)?;
        let (gw_addr, band, channel) = devices::gateway_params(&gw)?;
        // 3. The key, minted on this computer.
        let key = tower_mqtt::client::mint_key().map_err(|e| DeviceError::Failed(format!("{e:#}")))?;
        // 4. The gateway first: a node provisioned toward a gateway that does not know it would
        // send into rejection. It waits as long as any request: a shorter wait could give up on a
        // `node_add` that still succeeds, leaving a node the gateway knows and the board does not.
        let add = GatewayOp::AddNode {
            addr: addr.clone(),
            key: NodeKey::new(key),
            name: name.to_string(),
        };
        self.ask_gateway(add).map_err(gateway_side)?;
        // 5. The node; it reboots into its new identity on success.
        match node.install(gw_addr, band, channel, key) {
            Ok(()) => {
                tracing::info!("node {addr} paired by cable on {port}");
                Ok(addr)
            }
            Err(failure) => {
                // No phantom node on the gateway.
                let _ = self.ask_gateway(GatewayOp::Remove { addr });
                Err(failure.into())
            }
        }
    }
}

/// A failure of the gateway's half of a cable pairing: the board's `gateway` error, the code the
/// window explains for it; a stopped service stays [`Error::Stopped`], as from every call.
fn gateway_side(e: Error) -> Error {
    match e {
        Error::Stopped => Error::Stopped,
        other => DeviceError::Gateway(other.to_string()).into(),
    }
}
