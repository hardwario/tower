//! The service and its handle. [`Service`] owns the run: [`Service::start`] takes the data
//! folder's lock, loads the settings and starts the hub thread, which takes the lock over and
//! starts the supervisor or the remote link. [`ServiceHandle`] is what every front end calls the
//! running service through, the device actions too.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{JoinHandle, ThreadId};
use std::time::{Duration, Instant};

use tower_host::console::Completions;
use tower_host::dfu;
use tower_host::port::Port;
use tower_mqtt::api::answer::Network;
use tower_mqtt::api::{self, ErrorCode, Request};
use tower_mqtt::pair::{self, PairError, Registrar};
use tower_mqtt::{payload, topics};
use tower_protocol::mgmt::Band;
use tower_protocol::props::Type;
use tower_rules::Rule;

use crate::Paths;
use crate::console::{self, Ask, Board, ConsoleLink};
use crate::dashboard::Card;
use crate::devices::{self, BoardKind, Described, Device, DeviceError, FlashStep, LoadedImage};
use crate::error::Error;
use crate::flows::{self, FlowsConfig, FlowsPage, FlowsState};
use crate::history::{Activity, EventRecord, EventsQuery, Export, HistoryInfo, Series, Values, ValuesQuery};
use crate::hub::Hub;
use crate::lock::{Holder, InstanceLock};
use crate::mqtt_log::MqttMessage;
use crate::msg::{HubMsg, Reply};
use crate::observer::Observer;
use crate::ports::{Action, Claim, WAIT_FOR_PORT, same_port};
use crate::property::{self, SetOutcome};
use crate::radio;
use crate::scenario::{Scenario, SimCmd};
use crate::settings::{Found, Settings};
use crate::shell::{self, ShellDialog, ShellLine, ShellRecord};
use crate::simulate::Simulated;
use crate::state::{GatewayState, ServiceState};
use crate::usb::{Computer, Found as Dongle, Usb, find_dongle};

/// The longest a call waits for a node's answer: a longer wait is this one (an unbounded
/// deadline would overflow).
pub const MAX_WAIT: Duration = Duration::from_secs(3600);
/// How often a call that waits for a node's answer reads the MQTT feed.
const WATCH_EVERY: Duration = Duration::from_millis(50);

/// How long a restart of the gateway's dongle takes at most, and how often it is asked meanwhile.
const RESTARTS_WITHIN: Duration = Duration::from_secs(20);
const ASK_AGAIN: Duration = Duration::from_millis(500);

/// How long the gateway may take to let go of its dongle for a flash: it takes its network off the broker
/// first.
const STEPS_ASIDE: Duration = Duration::from_secs(10);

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
    /// Radio Dongle on USB (local mode); use a data folder of its own (`Paths::resolve`'s
    /// `simulated`).
    pub simulated: Option<Scenario>,
    /// The program that runs it (named in the lock file to the next one), and its version.
    pub program: String,
    pub version: String,
    /// The folder of the matched firmware set the program offers for flashing
    /// (`devices::images`), kept in the state for every front end; `None` when it has none.
    pub firmware_dir: Option<PathBuf>,
    /// Where the program has Node-RED, for the Flows page; `None` when it has none.
    pub flows: Option<FlowsConfig>,
    pub observer: Arc<dyn Observer>,
}

#[cfg(test)]
impl ServiceConfig {
    /// A service of the tests on `paths`, which hears nothing and offers nothing.
    pub(crate) fn test(paths: Paths) -> Self {
        Self {
            paths,
            simulated: None,
            program: "test".into(),
            version: "0".into(),
            firmware_dir: None,
            flows: None,
            observer: Arc::new(crate::observer::Silent),
        }
    }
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
        let usb: Arc<dyn Usb> = match &config.simulated {
            Some(scenario) => Arc::new(Simulated::new(scenario.clone())),
            None => Arc::new(Computer),
        };
        Self::start_with(config, usb)
    }

    /// [`start`](Self::start) with the USB ports as a parameter (a test's are fakes).
    pub(crate) fn start_with(config: ServiceConfig, usb: Arc<dyn Usb>) -> Result<Self, StartError> {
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
        let observer = config.observer.clone();
        let state = Arc::new(ServiceState::new(config, usb, loaded.settings, first_run));
        let (tx, rx) = mpsc::channel();
        let hub = Hub::spawn(state.clone(), observer, lock, tx.clone(), rx).map_err(StartError::Io)?;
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
    /// A local gateway ends a moment later, with its supervisor.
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
    /// takes: `Ok` is the answer's `result` (`null` where the operation has none;
    /// `tower_mqtt::api::answer` has the types of the others). Blocks until the answer, the timeout or
    /// the link's end; call it off the UI thread.
    pub fn ask_gateway(&self, request: Request) -> Result<serde_json::Value, Error> {
        self.ask(|reply| HubMsg::AskGateway { request, reply })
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

    /// Set `property` of node `addr` to `value` (`true`, `21.5`, `"22 °C"`, `"auto"`, `"#00ff00"`),
    /// checked against the node kind's property table first, as the bridge checks it, and wait
    /// for the node's report of the value. `wait` is how long; `None` is the node's class: 5 s
    /// for a listening node, which takes a set at once, nothing for a sleeping one, which takes it
    /// after its next uplink. When the wait runs out the set was still sent: the outcome says it
    /// is not confirmed. A set the table refuses, or one made while the bridge's serial link
    /// to the dongle is down, is an [`Error`] and was not sent; one that the bridge rejects while this
    /// waits is [`Error::Refused`]. Blocks; call it off the UI thread.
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
        let reports = topics::node_prop(&prefix, addr, set.prop);
        let rejections = topics::node_rejected(&prefix, addr, set.prop.name);
        let end = self.watch(seen, wait, |m| {
            let body = m.payload.as_deref().filter(|_| !m.retained)?;
            if m.topic == rejections {
                let rejected: payload::Rejected = serde_json::from_str(body).ok()?;
                // Another client's set of the property is not this one.
                return (rejected.value == set.value()).then_some(Err(rejected.error));
            }
            (m.topic == reports && set.confirmed_by(body)).then_some(Ok(()))
        })?;
        match end {
            Some(Err(error)) => Err(Error::Refused(error)),
            end => Ok(set.outcome(end.is_some())),
        }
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
    /// written; nothing was saved then.
    ///
    /// Another `gateway.dongle` is checked first, on the caller's thread for up to some seconds: it
    /// has to be plugged in and to answer as this build's gateway ([`Error::Device`]). A change that
    /// stops the running gateway (its dongle, the broker, the prefix, the mode) is refused with
    /// [`Error::Pairing`] while a node is being paired.
    pub fn save_settings(&self, settings: Settings) -> Result<(), Error> {
        self.check_choice(&settings)?;
        self.save(settings, None)
    }

    /// [`save_settings`](Self::save_settings) for settings made from `base` (read with
    /// [`ServiceState::settings`]): refused with [`Error::SettingsChanged`] when the settings
    /// changed since, so a change made meanwhile is not put back. Read them again and retry.
    pub fn save_settings_over(&self, base: &Arc<Settings>, settings: Settings) -> Result<(), Error> {
        self.check_choice(&settings)?;
        self.save(settings, Some(Arc::clone(base)))
    }

    fn save(&self, settings: Settings, base: Option<Arc<Settings>>) -> Result<(), Error> {
        self.ask(|reply| HubMsg::SaveSettings {
            settings: Box::new(settings),
            base,
            reply,
        })
    }

    /// Run the gateway on the Radio Dongle with this USB serial number from now on: its check and
    /// refusals are [`save_settings`](Self::save_settings)'s, and only this one setting changes. The
    /// gateway changes over within seconds after this returns. Choosing the chosen one again makes a
    /// gateway that does not run try at once.
    pub fn choose_dongle(&self, usb_serial: &str) -> Result<(), Error> {
        self.check_dongle(usb_serial)?;
        loop {
            let base = self.state.settings();
            if base.gateway.choice() == Some(usb_serial) {
                self.state.ports.nudge();
                return Ok(());
            }
            let mut settings = (*base).clone();
            settings.gateway.dongle = Some(usb_serial.to_string());
            match self.save(settings, Some(base)) {
                // Another setting was saved meanwhile: over that one.
                Err(Error::SettingsChanged) => {}
                saved => return saved,
            }
        }
    }

    /// The gateway's radio network: its address, band and channel.
    pub fn gateway_network(&self) -> Result<Network, Error> {
        let answer = self.ask_gateway(Request::Describe)?;
        let answer = api::Response::new(String::new(), Ok(answer));
        answer.into_result().map_err(Error::Refused)
    }

    /// Move the gateway to another radio band: its dongle keeps that, and is restarted. Returns once it is
    /// there. The nodes stay on theirs, so each has to be paired again, over its cable the first time: that
    /// gives it the band too. Refused while a node is being paired.
    pub fn set_gateway_band(&self, band: Band) -> Result<Network, Error> {
        self.hardware()?;
        if self.state.is_pairing() {
            return Err(Error::Pairing);
        }
        let mut dongle = match self.state.gateway() {
            GatewayState::Running { usb_serial, .. } => self.state.ports.shared(&usb_serial),
            _ => None,
        }
        .ok_or(Error::SerialDown)?;
        tracing::info!("the gateway moves to the band {}", band.name());
        console::run_line(&mut dongle, &format!("system settings set band={}", band.name()))?;
        self.ask_gateway(Request::Reboot).map_err(|e| {
            tracing::warn!("the gateway did not restart for its new band: {e}");
            Error::BandWaits
        })?;
        let restarted = Instant::now();
        loop {
            match self.gateway_network() {
                Ok(network) if network.band() == Some(band) => return Ok(network),
                Err(Error::Stopped) => return Err(Error::Stopped),
                _ if restarted.elapsed() >= RESTARTS_WITHIN => return Err(Error::Timeout),
                _ => std::thread::sleep(ASK_AGAIN),
            }
        }
    }

    /// Refuse a newly chosen dongle the gateway could not run on; anything else in `new` passes.
    fn check_choice(&self, new: &Settings) -> Result<(), Error> {
        match new.gateway.choice() {
            Some(chosen) if self.state.settings().gateway.choice() != Some(chosen) => {
                self.check_dongle(chosen)
            }
            Some(_) | None => Ok(()),
        }
    }

    fn check_dongle(&self, usb_serial: &str) -> Result<(), Error> {
        self.hardware()?;
        let dongle = match find_dongle(Some(usb_serial), &self.ports()?) {
            Dongle::Plugged(dongle) => dongle,
            Dongle::Absent(_) => {
                let why = format!("no Radio Dongle {usb_serial} is plugged in");
                return Err(DeviceError::Unplugged(why).into());
            }
            Dongle::Twins => return Err(DeviceError::SameNumber.into()),
        };
        if self.gateways_dongle().as_deref() == Some(usb_serial) {
            // It is the gateway's: its start checks it, or did.
            return Ok(());
        }
        let _claim = self.claim(&dongle.port, Action::CheckGateway, WAIT_FOR_PORT)?;
        let described = self.state.usb.describe(&dongle.port)?;
        Ok(devices::check_gateway(usb_serial, described)?)
    }
}

/// The device actions: the boards on USB (`devices`), each on a port the handle claims for the
/// time of the action. They run on the caller's thread and block it (a flash for a minute): call
/// them off the UI thread. They begin only while the service runs.
impl ServiceHandle {
    fn ports(&self) -> Result<Vec<Port>, Error> {
        Ok(self.state.usb.ports().map_err(DeviceError::Failed)?)
    }

    /// The USB serial number of the dongle that is the gateway's now: it runs on it or starts on it,
    /// or waits for it to be plugged in, and then takes it at once. After a start that failed the
    /// dongle is free, for the user to see what it runs and to flash it.
    fn gateways_dongle(&self) -> Option<String> {
        match self.state.gateway() {
            GatewayState::Starting { usb_serial, .. } | GatewayState::Running { usb_serial, .. } => {
                Some(usb_serial)
            }
            GatewayState::Asking { .. } => self.state.settings().gateway.choice().map(str::to_string),
            GatewayState::Off
            | GatewayState::Flashing { .. }
            | GatewayState::Refused { .. }
            | GatewayState::Busy { .. }
            | GatewayState::Lost { .. } => None,
        }
    }

    /// The boards on USB, those in their bootloaders last. One that is flashed there stays what it was.
    fn boards(&self, gateway: Option<&str>) -> Result<Vec<Device>, Error> {
        let mut boards = devices::boards(self.ports()?, gateway);
        boards.extend(self.state.usb.bootloaders().into_iter().map(|found| {
            let waiting = devices::in_bootloader(found);
            self.state.ports.board_in(&waiting.port).unwrap_or(waiting)
        }));
        Ok(boards)
    }

    /// The board on `port`; `None` for no TOWER board by its USB bridge.
    fn board_on(&self, port: &str) -> Result<Option<Device>, Error> {
        let mut boards = self.boards(None)?.into_iter();
        Ok(boards.find(|d| same_port(&d.port, port)))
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

    /// Claim a port for an action: refused as [`hardware`](Self::hardware) is, on the gateway's
    /// dongle, and while another action holds the port (under any of its names: macOS's
    /// `/dev/tty.X` is its `/dev/cu.X`), saying what that action is and since when. A brief one
    /// gets `wait` to end first.
    fn claim(&self, port: &str, action: Action, wait: Duration) -> Result<Claim<'_>, Error> {
        self.hardware()?;
        if self.is_gateways(port)? {
            return Err(DeviceError::HeldByGateway.into());
        }
        self.claim_from_app(port, action, wait)
    }

    /// Whether the gateway's dongle is on `port`.
    fn is_gateways(&self, port: &str) -> Result<bool, Error> {
        let on_port = self.ports()?.into_iter().find(|p| same_port(&p.name, port));
        let gateways = self.gateways_dongle();
        Ok(gateways.is_some() && gateways == on_port.and_then(|p| p.usb_serial))
    }

    fn claim_from_app(&self, port: &str, action: Action, wait: Duration) -> Result<Claim<'_>, Error> {
        self.state
            .ports
            .claim_within(port, action, wait)
            .map_err(|held| DeviceError::Busy(format!("the app is already {held} on this board")).into())
    }

    /// The TOWER boards on USB, the gateway's marked (nothing is opened to list them).
    pub fn list_devices(&self) -> Result<Vec<Device>, Error> {
        self.hardware()?;
        self.boards(self.gateways_dongle().as_deref())
    }

    /// What a free port runs (its answer to `Describe`; nothing is reset or written).
    pub fn describe_device(&self, port: &str) -> Result<Described, Error> {
        let _claim = self.claim(port, Action::Describe, Duration::ZERO)?;
        Ok(self.state.usb.describe(port)?)
    }

    /// Reset a board into its application (the NRST pulse).
    pub fn reset_device(&self, port: &str) -> Result<(), Error> {
        let _claim = self.claim(port, Action::Reset, WAIT_FOR_PORT)?;
        Ok(devices::reset(port)?)
    }

    /// Whether a board is being flashed, by whom ever it was asked.
    pub fn is_flashing(&self) -> bool {
        self.state.ports.flashing(None)
    }

    /// Flash `image` onto the board on `port` over its bootloader: erase the image's footprint, write,
    /// verify, start it. The gateway stops for a flash of its dongle and goes on after it. Blocks until done;
    /// `progress` sees every step, and the log gets the flash's begin and its end. Returns the port the board
    /// runs on, which is another one only for a Core Module r1 whose `port` was its bootloader.
    pub fn flash_device(
        &self,
        port: &str,
        image: &LoadedImage,
        progress: &mut dyn FnMut(FlashStep),
    ) -> Result<String, Error> {
        let name = image.name();
        tracing::info!("flashing {name} onto {port}");
        let result = self.flash(port, image, progress);
        match &result {
            Ok(runs_on) => tracing::info!("flashed {name} onto {port}, runs on {runs_on}"),
            Err(e) => tracing::warn!("flashing {name} onto {port} failed: {e}"),
        }
        result
    }

    fn flash(
        &self,
        port: &str,
        image: &LoadedImage,
        progress: &mut dyn FnMut(FlashStep),
    ) -> Result<String, Error> {
        self.hardware()?;
        let board = self.board_on(port)?;
        devices::check_board(image, port, board.as_ref().map(|b| &b.board))?;
        // The gateway steps aside for it, unless that cuts off a pairing.
        if self.is_gateways(port)? && self.state.is_pairing() {
            return Err(Error::Pairing);
        }
        let _claim = self.claim_from_app(port, Action::Flash(image.name().to_string()), WAIT_FOR_PORT)?;
        let claimed = Instant::now();
        while self.is_gateways(port)? {
            self.running()?;
            if claimed.elapsed() >= STEPS_ASIDE {
                return Err(DeviceError::HeldByGateway.into());
            }
            std::thread::sleep(WATCH_EVERY);
        }
        let result = match board {
            Some(board) if board.board == BoardKind::CoreModuleR1 => self.flash_r1(board, image, progress),
            _ => devices::flash(port, image.data(), progress).map(|()| port.to_string()),
        };
        // A refused dongle may now run the gateway: the supervisor looks again.
        self.state.ports.nudge();
        Ok(result?)
    }

    fn flash_r1(
        &self,
        board: Device,
        image: &LoadedImage,
        progress: &mut dyn FnMut(FlashStep),
    ) -> Result<String, DeviceError> {
        let port = board.port.clone();
        let running = dfu::Console::on(&port)?;
        let _followed = running.as_ref().map(|console| {
            let bootloader = devices::bootloader_port(console.location());
            self.state.ports.follow(board, bootloader)
        });
        devices::flash_r1(&port, running.as_ref(), image.data(), progress)
    }

    /// Pair the node on `port` to the gateway by its cable ([`pair::by_cable`], as `tower nodes add
    /// --cable` does it): the key is made here, the gateway gets it first, then the node. `name` is
    /// the node's name as typed (empty: it keeps the one it has here, and the gateway names a new
    /// one). Returns the node's address.
    pub fn pair_by_cable(&self, port: &str, name: &str) -> Result<String, Error> {
        let _claim = self.claim(port, Action::PairByCable, WAIT_FOR_PORT)?;
        // On a board that can be a node: a Radio Dongle never is, whatever it runs.
        devices::check_node_board(port, self.board_on(port)?.as_ref())?;
        let name = Some(name.trim()).filter(|name| !name.is_empty());
        let mut gateway = Registry {
            handle: self,
            stopped: false,
        };
        let paired = pair::by_cable(port, name, &mut gateway, |step| {
            tracing::debug!("cable pairing on {port}: {step}");
        });
        match paired {
            Ok(paired) => {
                let addr = topics::node_hex(paired.addr);
                tracing::info!("node {addr} paired by cable on {port}");
                Ok(addr)
            }
            // A stopped service stays [`Error::Stopped`], as from every call, unless there is more to
            // say: the node did not take its key.
            Err(PairError::Gateway { .. }) if gateway.stopped => Err(Error::Stopped),
            Err(e) => Err(DeviceError::from(e).into()),
        }
    }
}

/// The console of one board (`console`): one is open at a time, and it stays open until it is closed or
/// opened on another board.
impl ServiceHandle {
    /// Open the console on the board on `port`, the running gateway's dongle too. What becomes of it, and
    /// what the board says, the observer hears (`console`).
    pub fn open_console(&self, port: &str) -> Result<(), Error> {
        let mut boards = self.list_devices()?.into_iter();
        let Some(found) = boards.find(|d| same_port(&d.port, port)) else {
            let why = format!("there is no TOWER board on {port}");
            return Err(DeviceError::Unplugged(why).into());
        };
        if found.bootloader {
            return Err(DeviceError::NoAnswer.into());
        }
        let board = Board {
            port: found.port,
            usb_serial: found.usb_serial,
            kind: found.board,
        };
        self.ask(|reply| HubMsg::OpenConsole { board, reply })
    }

    /// Close the console, if one is open. Its lines stay.
    pub fn close_console(&self) -> Result<(), Error> {
        self.ask(|reply| HubMsg::CloseConsole { reply })
    }

    /// Send `line` to the board's shell. Returns when it was sent; the answer comes as the console's lines.
    pub fn console_run(&self, line: &str) -> Result<(), Error> {
        let line = line.to_string();
        self.ask(|reply| HubMsg::AskConsole(Ask::Run { line, reply }))
    }

    /// What may follow in `line` at byte `cursor` (Tab), `None` when the board does not say. Waits for the
    /// board's answer, for seconds if a command is running.
    pub fn console_complete(&self, line: &str, cursor: usize) -> Result<Option<Completions>, Error> {
        if !line.is_char_boundary(cursor) {
            return Err(Error::Invalid("the cursor is not in the line".into()));
        }
        let line = line.to_string();
        self.ask(|reply| HubMsg::AskConsole(Ask::Complete { line, cursor, reply }))
    }

    /// Restart the console's board. The gateway restarts its own dongle, asked like for everything else.
    pub fn console_restart(&self) -> Result<(), Error> {
        let console = self.state.read().console.clone();
        let done = console.is_some_and(|c| c.link == ConsoleLink::Gateway);
        if done {
            self.ask_gateway(Request::Reboot)?;
        }
        self.ask(|reply| HubMsg::AskConsole(Ask::Restart { done, reply }))
    }

    /// Empty the console's lines (their numbers go on).
    pub fn clear_console(&self) -> Result<(), Error> {
        self.ask(|reply| HubMsg::ClearConsole { reply })
    }
}

/// What the nodes said, kept on disk (`history`). Each call waits for the disk: make it off the UI thread.
impl ServiceHandle {
    /// The values of some properties over some time.
    pub fn history(&self, query: ValuesQuery) -> Result<Vec<Values>, Error> {
        self.state.history.values(query)
    }

    /// How often something happened, by stretches of time.
    pub fn history_activity(&self, query: ValuesQuery) -> Result<Vec<Activity>, Error> {
        self.state.history.activity(query)
    }

    /// The events, newest first.
    pub fn history_events(&self, query: EventsQuery) -> Result<Vec<EventRecord>, Error> {
        self.state.history.events(query)
    }

    /// Since when there is a history, of what, and how big it is.
    pub fn history_info(&self) -> Result<HistoryInfo, Error> {
        self.state.history.info()
    }

    /// Delete the history of a node, or all of it.
    pub fn forget_history(&self, addr: Option<u32>) -> Result<(), Error> {
        self.state.history.forget(addr)
    }

    /// Write the history from a time to another to a file of comma-separated values: of some properties,
    /// or of all. Returns how many lines it has.
    pub fn export_history(
        &self,
        path: PathBuf,
        (from_ts, to_ts): (u64, u64),
        series: Option<Vec<Series>>,
    ) -> Result<u64, Error> {
        let mut export = Export {
            path,
            from_ts,
            to_ts,
            series,
            names: BTreeMap::new(),
            units: BTreeMap::new(),
        };
        let known = self.state.snapshot();
        if let Some(status) = &known.status
            && let Some(addr) = topics::parse_node_hex(&status.addr)
        {
            export.names.insert(addr, "gateway".into());
            let noise = Series {
                addr,
                prop: radio::NOISE.into(),
            };
            export.units.insert(noise, radio::UNIT.into());
        }
        for (&addr, node) in &known.nodes {
            export.names.insert(addr, node.node.name.clone());
            let signal = Series {
                addr,
                prop: radio::SIGNAL.into(),
            };
            export.units.insert(signal, radio::UNIT.into());
            for prop in node.node.known_table().into_iter().flat_map(|t| t.props) {
                if let Type::Number { unit, .. } = prop.ty {
                    let prop = prop.name.to_string();
                    export.units.insert(Series { addr, prop }, unit.to_string());
                }
            }
        }
        self.state.history.export(export)
    }
}

/// The rules (`rules`). What they did is in [`ServiceState::rule_log`].
impl ServiceHandle {
    /// Keep a rule: a new one (its id is empty) at the end of the list, another in its place. It is checked
    /// against the nodes, unless it is turned off. Answers it as kept.
    pub fn save_rule(&self, rule: Rule) -> Result<Rule, Error> {
        let rule = Box::new(rule);
        self.ask(|reply| HubMsg::SaveRule { rule, reply })
    }

    pub fn delete_rule(&self, id: &str) -> Result<(), Error> {
        let id = id.to_string();
        self.ask(|reply| HubMsg::DeleteRule { id, reply })
    }

    /// Do what a rule does now, without waiting for what starts it.
    pub fn run_rule(&self, id: &str) -> Result<(), Error> {
        let id = id.to_string();
        self.ask(|reply| HubMsg::RunRule { id, reply })
    }
}

/// The Dashboard (`dashboard`), which only its window arranges: nobody else is told.
impl ServiceHandle {
    pub fn save_cards(&self, cards: Vec<Card>) -> Result<(), Error> {
        self.ask(|reply| HubMsg::SaveCards { cards, reply })
    }
}

/// Node-RED, for the Flows page (`flows`). It is turned on and off with the settings (`flows.enabled`).
impl ServiceHandle {
    /// The address of the editor for the program's own window, which shows it in a frame: it holds the token
    /// that opens it, so it goes nowhere else.
    pub fn flows_address(&self) -> Result<String, Error> {
        Ok(flows::editor_address(self.flows_port()?, &self.state.flows_token))
    }

    /// The address to open `page` at in the browser. The editor's opens it once, within a minute.
    pub fn open_flows(&self, page: FlowsPage) -> Result<String, Error> {
        match page {
            FlowsPage::Editor => self.ask(|reply| HubMsg::OpenFlows { reply }),
            FlowsPage::Dashboard => Ok(flows::dashboard_address(self.flows_port()?)),
        }
    }

    /// Start Node-RED again, after a failure too.
    pub fn restart_flows(&self) -> Result<(), Error> {
        self.ask(|reply| HubMsg::RestartFlows { reply })
    }

    fn flows_port(&self) -> Result<u16, Error> {
        self.running()?;
        match self.state.read().flows {
            FlowsState::Running { port, .. } => Ok(port),
            _ => Err(Error::FlowsNotRunning),
        }
    }
}

/// The gateway of a cable pairing, asked as every front end asks it.
struct Registry<'a> {
    handle: &'a ServiceHandle,
    stopped: bool,
}

impl Registrar for Registry<'_> {
    fn ask(&mut self, request: Request) -> Result<serde_json::Value, api::Error> {
        self.handle.ask_gateway(request).map_err(|e| {
            self.stopped = e == Error::Stopped;
            match e {
                Error::Refused(e) => e,
                // Nothing was sent.
                Error::LinkDown | Error::NoGateway => {
                    api::Error::new(ErrorCode::GatewayOffline, e.to_string())
                }
                // The gateway may have done it all the same.
                other => api::Error::new(ErrorCode::NoAnswer, other.to_string()),
            }
        })
    }
}
