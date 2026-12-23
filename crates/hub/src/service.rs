//! The service and its handle. [`Service`] owns the run: [`Service::start`] takes the data
//! folder's lock, loads the settings and starts the hub thread, which takes the lock over and
//! starts the supervisor or the remote link. [`ServiceHandle`] is what every front end calls the
//! running service through, the device actions too.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use tower_mqtt::{payload, topics};

use crate::Paths;
use crate::devices::{self, Described, Device, DeviceError, FlashStep, LoadedImage};
use crate::error::Error;
use crate::gateway_op::{GatewayOp, NodeKey};
use crate::hub::Hub;
use crate::lock::{Holder, InstanceLock};
use crate::mqtt_log::MqttMessage;
use crate::msg::{HubMsg, Reply};
use crate::observer::Observer;
use crate::ports::{Action, Claim, GatewayDongle, Held, Refused, same_port};
use crate::property::{self, SetOutcome};
use crate::scenario::{Scenario, SimCmd};
use crate::settings::{Applied, Found, GatewayMode, Settings};
use crate::shell::{self, ShellDialog, ShellLine, ShellRecord};
use crate::state::{GatewayState, ServiceState};

/// The longest a call waits for a node's answer: a longer wait is this one (an unbounded
/// deadline would overflow).
pub const MAX_WAIT: Duration = Duration::from_secs(3600);
/// How often a call that waits for a node's answer reads the MQTT feed.
const WATCH_EVERY: Duration = Duration::from_millis(50);
/// The longest an action on a board waits for a look at it to end: a `Describe` answers within
/// 2 s, after the port's open.
const PROBE_WAIT: Duration = Duration::from_secs(5);

/// A request id of the handle's own (`shell-<session>-<n>`): unique for the program's life, and
/// apart from the hub thread's (`hub-<session>-<n>`), as the bridge drops a repeated id.
fn request_id() -> String {
    static SESSION: OnceLock<String> = OnceLock::new();
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let session = SESSION.get_or_init(|| {
        let mut bytes = [0u8; 3];
        let _ = getrandom::fill(&mut bytes);
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    });
    format!("shell-{session}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

/// How a service is started.
pub struct ServiceConfig {
    pub paths: Paths,
    /// Run a simulated gateway (`simulate::FakeDongle`) on this scenario instead of looking for a
    /// Radio Dongle (local mode); use a data folder of its own (`Paths::resolve`'s `simulated`).
    pub simulated: Option<Scenario>,
    /// The program that runs it (named in the lock file to the next one), and its version.
    pub program: String,
    pub version: String,
    /// The folder of the matched firmware set the program offers for flashing
    /// (`devices::images`), kept in the state for every front end; `None` when it has none.
    pub firmware_dir: Option<PathBuf>,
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
            config.firmware_dir,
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
        let handle = ServiceHandle::new(state, tx, hub.thread().id());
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
    /// The one way a handle is made: by [`Service::start`], and by the hub thread for the API
    /// server it owns (`hub_thread` is then its own id).
    pub(crate) fn new(state: Arc<ServiceState>, tx: Sender<HubMsg>, hub_thread: ThreadId) -> Self {
        Self {
            state,
            tx,
            hub_thread,
        }
    }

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

    /// Run one line in node `addr`'s remote shell (docs/cli/mqtt-api.md, section 5) and wait up
    /// to `timeout` for its output. A listening node runs it at once, a sleeping one at its next
    /// uplink: a `timeout` shorter than that ends [`ShellLine::Pending`] with the line's request
    /// id, while the line stays queued on the gateway (its answer then reaches only the MQTT
    /// feed, [`recent_shell`](Self::recent_shell)). A failure the bridge
    /// reports instead of the node's answer (an unknown node, a line over 56 bytes, a full
    /// queue, a line that expired) is [`Error::Refused`]. Blocks; call it off the UI thread.
    ///
    /// The line is published through the handle and its answer read from the MQTT feed on the
    /// caller's thread, as any client of the MQTT API would: the hub thread owes nothing for it.
    pub fn node_shell(&self, addr: u32, line: &str, timeout: Duration) -> Result<ShellLine, Error> {
        self.running()?;
        let prefix = self.state.read().prefix.clone();
        let id = request_id();
        let request = payload::ShellReq {
            id: id.clone(),
            line: line.to_string(),
            ttl: 0,
        };
        let body = serde_json::to_vec(&request).map_err(|e| Error::Invalid(e.to_string()))?;
        let seen = self.state.mqtt_ring().last_seq();
        self.publish(&topics::node_shell_req(&prefix, addr), body, 1, false)?;
        let answers = topics::node_shell_rsp(&prefix, addr);
        let mut dialog = ShellDialog::new(id.clone());
        let answer = self.watch(seen, timeout, |m| {
            let rsp = (m.topic == answers).then(|| serde_json::from_str(m.payload.as_deref()?).ok())??;
            dialog.take(&rsp)
        })?;
        match answer {
            Some(answer) => answer.map(ShellLine::Answered),
            None => Ok(ShellLine::Pending { id }),
        }
    }

    /// The last `limit` lines of node `addr`'s remote shell that ended, oldest first, their
    /// answers joined, as far back as the MQTT feed reaches (a line left pending by
    /// [`node_shell`](Self::node_shell) shows up here once the node answered). Reads the feed
    /// on the caller's thread.
    pub fn recent_shell(&self, addr: u32, limit: usize) -> Vec<ShellRecord> {
        let prefix = self.state.read().prefix.clone();
        shell::recent(
            &self.state.mqtt_log(None),
            &topics::node_shell_req(&prefix, addr),
            &topics::node_shell_rsp(&prefix, addr),
            limit,
        )
    }

    /// Set `property` of node `addr` to `value` (`true`, `21.5`, `"22 °C"`, `"auto"`, `"0x00ff00"`),
    /// checked against the node kind's property table first, as the bridge checks it, and wait
    /// for the node's report of the value. `wait` is how long; `None` is the node's class: 5 s
    /// for a listening node, which takes a set at once, nothing for a sleeping one, which takes it
    /// after its next uplink. When the wait runs out the set was still sent: the outcome says it
    /// is not confirmed. A set the table refuses, or one the bridge would refuse (its serial link
    /// to the dongle down), is an [`Error`] and was not sent. Blocks; call it off the UI thread.
    ///
    /// Like [`node_shell`](Self::node_shell) it publishes through the handle and reads the
    /// node's report from the MQTT feed on the caller's thread. The first live report of the
    /// value after the set confirms it; the protocol has no id that ties a report to its set, so
    /// a periodic report of the same value confirms it too.
    pub fn set_property(
        &self,
        addr: u32,
        property: &str,
        value: serde_json::Value,
        wait: Option<Duration>,
    ) -> Result<SetOutcome, Error> {
        self.running()?;
        let (set, prefix) = {
            let s = self.state.read();
            let node = s.nodes.get(&addr).map(|n| &n.node);
            (
                property::check(node, s.status.as_ref(), addr, property, &value)?,
                s.prefix.clone(),
            )
        };
        let wait = wait.unwrap_or(set.wait);
        let body = set.value().to_string().into_bytes();
        let seen = self.state.mqtt_ring().last_seq();
        self.publish(&topics::node_set(&prefix, addr, set.prop.name), body, 1, false)?;
        if wait.is_zero() {
            return Ok(set.outcome(false));
        }
        let reports = topics::node_state(&prefix, addr, set.prop.name);
        let confirmed = self.watch(seen, wait, |m| {
            (m.topic == reports && !m.retained && set.confirmed_by(m.payload.as_deref()?)).then_some(())
        })?;
        Ok(set.outcome(confirmed.is_some()))
    }

    /// Read the MQTT feed after sequence number `seen` on the caller's thread until `step` finds
    /// the answer in a message, `wait` runs out (`Ok(None)`) or the service stops
    /// ([`Error::Stopped`]). A wait beyond [`MAX_WAIT`] is that one. A clear of the feed while
    /// it waits loses what was cleared.
    fn watch<T>(
        &self,
        seen: u64,
        wait: Duration,
        mut step: impl FnMut(&MqttMessage) -> Option<T>,
    ) -> Result<Option<T>, Error> {
        let deadline = Instant::now() + wait.min(MAX_WAIT);
        let mut seen = seen;
        loop {
            for message in self.state.mqtt_log(Some(seen)) {
                seen = message.seq;
                if let Some(answer) = step(&message) {
                    return Ok(Some(answer));
                }
            }
            if self.state.stopped() {
                return Err(Error::Stopped);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(None);
            }
            std::thread::sleep(left.min(WATCH_EVERY));
        }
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
    /// written, [`DeviceError::NotAGateway`] that they would choose a dongle that cannot be the
    /// gateway as it is ([`check_dongle_choice`](Self::check_dongle_choice)); nothing was saved
    /// then.
    pub fn save_settings(&self, settings: Settings) -> Result<Applied, Error> {
        // The cheap refusals before the look at a dongle, which can take seconds.
        settings.check().map_err(Error::Invalid)?;
        self.check_dongle_choice(&settings)?;
        self.ask(|reply| HubMsg::SaveSettings {
            settings: Box::new(settings),
            base: None,
            reply,
        })
    }

    /// [`save_settings`](Self::save_settings) for settings made from `base` (read with
    /// [`ServiceState::settings`]): refused with [`Error::SettingsChanged`] when the settings
    /// changed since, so a change made meanwhile is not put back. Read them again and retry.
    pub fn save_settings_over(&self, base: &Arc<Settings>, settings: Settings) -> Result<Applied, Error> {
        // The cheap refusals before the look at a dongle, which can take seconds; the hub thread
        // compares the base again when it saves.
        settings.check().map_err(Error::Invalid)?;
        if !Arc::ptr_eq(base, &self.state.settings()) {
            return Err(Error::SettingsChanged);
        }
        self.check_dongle_choice(&settings)?;
        self.ask(|reply| HubMsg::SaveSettings {
            settings: Box::new(settings),
            base: Some(Arc::clone(base)),
            reply,
        })
    }
}

/// The device actions: the boards on USB (`devices`), each on a port the handle claims for the
/// time of the action. They run on the caller's thread and block it (a flash for a minute): call
/// them off the UI thread. They begin only while the service runs.
impl ServiceHandle {
    /// Before a stop the front end decides on (a restart): refused with what it would cut short,
    /// in the app's words (work on a board, a flash or a cable pairing: `flashing radio_climate
    /// since 09:12:01`, a look at one is not; or the open pairing window). Otherwise no action on a
    /// board begins any more (each answers [`Error::Stopped`]), so none can begin between this look
    /// and the stop; the stop must follow. Once the service stopped, wait for what began before
    /// ([`wait_for_boards`](Self::wait_for_boards)).
    pub fn close_boards(&self) -> Result<(), String> {
        self.state.ports.close()?;
        let pairing = self
            .state
            .read()
            .pairing
            .as_ref()
            .is_some_and(|p| p.state == "open");
        if pairing {
            self.state.ports.reopen();
            return Err("pairing a node (the pairing window is open)".into());
        }
        Ok(())
    }

    /// Before a save that changes the gateway's dongle (local mode, real hardware): the dongle the
    /// new settings choose, when it is plugged in and not the gateway's own, is asked what it runs
    /// (a `Describe`, up to 2 s on the caller's thread) and must answer as this build's gateway
    /// ([`devices::dongle_to_check`], [`devices::as_gateway`]). A dongle not plugged in, twins
    /// and a port the OS cannot list are not checked: the settings may name a dongle to come. Only
    /// a completed `Describe` refuses: a dongle that cannot be asked now (another program or an
    /// action holds it, it went, the gateway took it) may be the gateway's at its next try.
    fn check_dongle_choice(&self, new: &Settings) -> Result<(), Error> {
        if self.state.simulated || new.gateway.mode != GatewayMode::Local {
            return Ok(());
        }
        let Ok(ports) = tower_host::port::enumerate("listing serial ports") else {
            return Ok(());
        };
        let gateway = self.gateway_dongle();
        let now = self.state.settings();
        let Some(port) = devices::dongle_to_check(&now.gateway, &new.gateway, &ports, gateway.as_ref())
        else {
            return Ok(());
        };
        match self.describe_device(&port.name) {
            Ok(described) => Ok(devices::as_gateway(&port.name, described)?),
            Err(Error::Device(
                DeviceError::Busy(_) | DeviceError::Unplugged(_) | DeviceError::HeldByGateway,
            )) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// After the service stopped, wait up to `timeout` for the actions on the boards to end (none
    /// can begin any more); `false` if one still runs then. Before the stop, a new one could begin
    /// as soon as this returned.
    pub fn wait_for_boards(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while self.state.ports.any() {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        true
    }

    /// The dongle the local gateway holds (starting or running).
    fn gateway_dongle(&self) -> Option<GatewayDongle> {
        match self.state.gateway() {
            GatewayState::Starting { port, usb_serial, .. }
            | GatewayState::Running { port, usb_serial, .. } => Some(GatewayDongle { port, usb_serial }),
            _ => None,
        }
    }

    /// A device action, or a call that waits for a node, begins only while the service runs:
    /// [`Error::Stopped`] once its hub thread ended. An action already running then finishes.
    fn running(&self) -> Result<(), Error> {
        if self.state.stopped() {
            return Err(Error::Stopped);
        }
        Ok(())
    }

    /// Refused once the service stopped, and in the simulated mode, which leaves the boards on
    /// USB alone (its gateway and nodes are simulated; a real board paired to the simulated
    /// gateway would lose its real pairing).
    fn hardware(&self) -> Result<(), Error> {
        self.running()?;
        if self.state.simulated {
            return Err(DeviceError::Simulated.into());
        }
        Ok(())
    }

    /// Claim a port for an action, `what` it is: refused as [`hardware`](Self::hardware) is,
    /// and while the gateway or another action holds the port (under any of its names: macOS's
    /// `/dev/tty.X` is its `/dev/cu.X`), saying what that action is and since when. The
    /// gateway's dongle is told by its USB serial number, read as the action begins
    /// ([`GatewayDongle::port_among`]): another dongle in its old socket is free, and it is not, in a
    /// new one.
    ///
    /// An action waits up to [`PROBE_WAIT`] for a look at the board ([`Action::Probe`]) to end:
    /// the Devices page asks a board what it runs every few seconds until it answers as TOWER
    /// firmware of this build, so a flash or a reset of such a board would often meet one.
    ///
    /// The stop and the gateway are looked at again once the claim is made: an action that
    /// began as the service stopped either shows to [`wait_for_boards`](Self::wait_for_boards)
    /// or gives up here, and a gateway that started on the port during the wait keeps it.
    fn claim(&self, port: &str, what: &str, action: Action) -> Result<Claim<'_>, Error> {
        self.hardware()?;
        self.not_the_gateways(port)?;
        let deadline = Instant::now() + PROBE_WAIT;
        let claim = loop {
            match self.state.ports.claim(port, what, action) {
                Ok(claim) => break claim,
                Err(Refused::Closed) => return Err(Error::Stopped),
                Err(Refused::Held(Held {
                    action: Action::Probe,
                    ..
                })) if Instant::now() < deadline => {
                    std::thread::sleep(WATCH_EVERY);
                }
                Err(Refused::Held(held)) => {
                    let what = held.what;
                    return Err(DeviceError::Busy(format!("the app is already {what} on this board")).into());
                }
            }
        };
        self.running()?;
        self.not_the_gateways(port)?;
        Ok(claim)
    }

    /// Refused while `port` is the gateway's dongle ([`devices::is_gateways`]).
    fn not_the_gateways(&self, port: &str) -> Result<(), Error> {
        match self.gateway_dongle() {
            Some(gateway) if devices::is_gateways(&gateway, port) => Err(DeviceError::HeldByGateway.into()),
            _ => Ok(()),
        }
    }

    /// The TOWER boards on USB, the gateway's marked (nothing is opened to list them).
    pub fn list_devices(&self) -> Result<Vec<Device>, Error> {
        self.hardware()?;
        Ok(devices::list(self.gateway_dongle().as_ref())?)
    }

    /// What a free port runs (its answer to `Describe`; nothing is reset or written).
    pub fn describe_device(&self, port: &str) -> Result<Described, Error> {
        let _claim = self.claim(port, "describing it", Action::Probe)?;
        Ok(devices::describe(port)?)
    }

    /// Reset a board into its application (the NRST pulse).
    pub fn reset_device(&self, port: &str) -> Result<(), Error> {
        let _claim = self.claim(port, "resetting it", Action::Probe)?;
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
        self.hardware()?;
        let boards = devices::list(None)?;
        let on_port = boards.iter().find(|d| same_port(&d.port, port)).map(|d| &d.board);
        devices::check_board(image, port, on_port)?;
        let _claim = self.claim(port, &format!("flashing {}", image.name()), Action::Work)?;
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
        let _claim = self.claim(port, "pairing it by cable", Action::Work)?;
        // 1. The node, on a board that can be one.
        let boards = devices::list(None)?;
        let on_port = boards.iter().find(|d| same_port(&d.port, port)).map(|d| &d.board);
        devices::check_node_board(port, on_port)?;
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
