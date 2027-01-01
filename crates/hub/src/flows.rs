//! Node-RED behind the Flows page: unpacked at its first start, run as a program of its own, started again
//! when it ends by itself, stopped with the service.
//!
//! What runs is `gui/node-red`: Node-RED, its dashboard and the few files around them that decide who may ask
//! it anything. A front end that has it says where ([`FlowsConfig`]); the official Node.js program and the
//! archive lie there as `just gui flows` built them. One thread (`flows`) owns the child process. They talk in
//! lines of JSON over its standard input and output, so the token and the broker's password are neither
//! arguments nor in its environment as other programs see it, and the child ends when that input closes: it
//! does not outlive the app, however the app ended.
//!
//! - It runs while `settings.flows.enabled` is set. Its flows use the service's broker; another broker, login
//!   or prefix starts it again.
//! - **The user's files** (`flows/` in the data folder: the flows, their logins, the nodes they added) are not
//!   touched here. The program's own (`flows-runtime/<version>/`) are replaced by the next version's.
//! - A flow can end Node-RED, or keep it from ever answering. It starts again after a second; the second time
//!   within a minute it starts **without running the flows** ([`FlowsState::Running`]'s `safe`), so the user can
//!   repair them in the editor; the third time it stays down until the user starts it.
//!
//! Who may open it: `docs/security-model.md`.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tower_host::term::sanitize_line;
use tower_mqtt::login::Credentials;
use tower_mqtt::tls::Target;

use crate::Paths;
use crate::error::Error;
use crate::msg::{HubMsg, Reply};
use crate::settings::{Language, generate_token};

/// The port Node-RED is known by; when it is taken, the program looks for another.
const PORT: u16 = 1880;
/// The log lines kept for the page.
const LOG_LINES: usize = 500;
/// The longest log line kept, in bytes: a node may log a whole message.
const LINE_LENGTH: usize = 4096;
/// How often the thread looks at the child.
const LOOK_EVERY: Duration = Duration::from_millis(250);
/// New log lines go on in batches, this often: a flow can log without a pause.
const LOG_EVERY: Duration = Duration::from_millis(100);
/// From its end to what is done about it: what it wrote last, why it ended, may still be on its way.
const LAST_WORDS: Duration = Duration::from_millis(200);
/// How long the service's end waits for the child, which gets [`STOP_WITHIN`] to stop its flows.
const END_WITHIN: Duration = Duration::from_secs(4);
const STOP_WITHIN: Duration = Duration::from_secs(3);

/// Where a front end has Node-RED, and what shows it.
#[derive(Clone, Debug)]
pub struct FlowsConfig {
    /// The folder `just gui flows` fills: `node` (`node.exe`) and `node-red-<version>.tar.gz`.
    pub files: PathBuf,
    /// The origins of the pages that may show the editor in a frame (the app's window).
    pub frames: Vec<String>,
    /// The language of the first flow, for [`Language::System`].
    pub system_language: Language,
}

/// Node-RED, for the Flows page.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum FlowsState {
    /// Turned off (`settings.flows.enabled`).
    Off,
    /// Its files are being unpacked: the first start of this version.
    Unpacking,
    Starting,
    Running {
        port: u16,
        /// The flows do not run: they ended Node-RED twice. Deploying them starts them.
        safe: bool,
    },
    /// It does not run, and is not tried again until the user starts it.
    Failed {
        why: FlowsWhy,
        error: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowsWhy {
    /// This front end, or this build of it, has no Node-RED.
    Missing,
    /// Its files could not be unpacked (a full disk).
    Unpack,
    /// The program could not be started.
    Start,
    /// It ended by itself, again and again.
    Ended,
}

/// A line of the log: Node-RED's, its nodes', or ours about them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct FlowsLine {
    pub seq: u64,
    pub ts_ms: u64,
    pub level: FlowsLevel,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowsLevel {
    Error,
    Warn,
    Info,
}

/// What a front end opens in the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FlowsPage {
    Editor,
    Dashboard,
}

/// The last [`LOG_LINES`] lines, numbered.
#[derive(Default)]
pub(crate) struct FlowsLog {
    lines: VecDeque<FlowsLine>,
    last: u64,
}

impl FlowsLog {
    /// Number and keep `new`; answers it as kept.
    pub(crate) fn push(&mut self, new: Vec<Entry>) -> Vec<FlowsLine> {
        let mut kept = Vec::with_capacity(new.len());
        for Entry { ts_ms, level, text } in new {
            self.last += 1;
            let line = FlowsLine {
                seq: self.last,
                ts_ms,
                level,
                text,
            };
            if self.lines.len() == LOG_LINES {
                self.lines.pop_front();
            }
            self.lines.push_back(line.clone());
            kept.push(line);
        }
        kept
    }

    /// The lines after number `after` (all with `None`), oldest first.
    pub(crate) fn since(&self, after: Option<u64>) -> Vec<FlowsLine> {
        let after = after.unwrap_or(0);
        self.lines.iter().filter(|l| l.seq > after).cloned().collect()
    }
}

/// A log line without its number.
#[derive(Debug, PartialEq)]
pub(crate) struct Entry {
    ts_ms: u64,
    level: FlowsLevel,
    text: String,
}

/// The broker the flows use, as their MQTT node gets it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Mqtt {
    /// `mqtt://` or `mqtts://`.
    pub(crate) url: String,
    pub(crate) login: Option<Credentials>,
    pub(crate) prefix: String,
    /// A CA to trust besides the system's.
    pub(crate) ca: Option<PathBuf>,
}

impl Mqtt {
    pub(crate) fn of(target: &Target, login: Option<Credentials>, prefix: &str) -> Self {
        // `url()` names the scheme only with TLS, as the command line does.
        let url = target.url();
        let url = if target.tls.is_some() {
            url
        } else {
            format!("mqtt://{url}")
        };
        Self {
            url,
            login,
            prefix: prefix.to_string(),
            ca: None,
        }
    }
}

/// What to run with.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Wanted {
    pub(crate) mqtt: Mqtt,
    pub(crate) language: Language,
}

/// What the thread is told.
enum Order {
    /// Run with this, or not at all.
    Want(Option<Wanted>),
    /// Start again, after a failure as well; the user's wish.
    Restart,
    /// The address that opens the editor in the browser, once.
    Open(Reply<String>),
    /// From the child of that number.
    Heard(u64, Heard),
}

enum Heard {
    Said(Said),
    /// A line of its standard error: why it ends, when it does.
    Error(String),
}

/// What the child says (`gui/node-red/src/protocol.ts`).
#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Said {
    Ready {
        port: u16,
    },
    Log {
        level: FlowsLevel,
        text: String,
    },
    /// The flows run, also after a start without them.
    Flows(Runs),
    Alive(bool),
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Runs {
    Started,
}

/// The thread, as the hub thread holds it.
pub(crate) struct Handle {
    orders: Sender<Order>,
    /// Hangs up when the thread ends.
    ended: Receiver<()>,
}

impl Handle {
    pub(crate) fn want(&self, wanted: Option<Wanted>) {
        let _ = self.orders.send(Order::Want(wanted));
    }

    pub(crate) fn restart(&self) {
        let _ = self.orders.send(Order::Restart);
    }

    /// The reply comes from the thread; dropped, when it ended.
    pub(crate) fn open(&self, reply: Reply<String>) {
        let _ = self.orders.send(Order::Open(reply));
    }

    /// Wait for the child to end, once the stop flag is set.
    pub(crate) fn wait(self) {
        drop(self.orders);
        let _ = self.ended.recv_timeout(END_WITHIN);
    }
}

/// Start the thread. `token` opens the editor; it is new for each run of the service and written nowhere.
pub(crate) fn spawn(
    config: FlowsConfig,
    token: String,
    paths: &Paths,
    stop: Arc<AtomicBool>,
    hub: Sender<HubMsg>,
) -> std::io::Result<Handle> {
    let (orders, rx) = mpsc::channel();
    let (ending, ended) = mpsc::channel();
    let program = NodeRed {
        version: archive(&config.files).map(|(_, version)| version),
        config,
        token,
        user: paths.flows(),
        runtime: paths.flows_runtime(),
        stop: stop.clone(),
        orders: orders.clone(),
    };
    let keeper = Keeper::new(Box::new(program), hub, stop, TIMES);
    std::thread::Builder::new().name("flows".into()).spawn(move || {
        keeper.run(rx);
        drop(ending);
    })?;
    Ok(Handle { orders, ended })
}

/// The address of the editor for the app's own window, which shows it in a frame.
pub(crate) fn editor_address(port: u16, token: &str) -> String {
    format!("http://127.0.0.1:{port}/?access_token={token}")
}

pub(crate) fn dashboard_address(port: u16) -> String {
    format!("http://127.0.0.1:{port}/dashboard")
}

/// What the keeper keeps running: Node-RED, a fake in the tests.
trait Program: Send {
    /// Whether its files are there; [`prepare`](Self::prepare) unpacks them.
    fn is_prepared(&self) -> bool;
    fn prepare(&mut self) -> Result<(), Failure>;
    /// Start run number `run`, which reports as [`Order::Heard`]; `safe`: without running the flows.
    fn start(&mut self, run: u64, wanted: &Wanted, safe: bool) -> Result<Box<dyn Running>, Failure>;
}

/// One run of it. Dropped, it ends.
trait Running: Send {
    /// Hand it a line.
    fn tell(&mut self, line: &str) -> std::io::Result<()>;
    /// Whether it ended, and how.
    fn ended(&mut self) -> Option<String>;
}

struct Failure {
    why: FlowsWhy,
    error: String,
}

impl Failure {
    fn new(why: FlowsWhy, error: impl std::fmt::Display) -> Self {
        Self {
            why,
            error: error.to_string(),
        }
    }
}

/// How long things take; the tests have their own.
#[derive(Clone, Copy)]
struct Times {
    /// From an end to the next start.
    again: Duration,
    /// An end sooner than this after a start counts as the same trouble.
    short_life: Duration,
    /// The longest a start takes (a slow computer with a virus scanner, many nodes added).
    ready_within: Duration,
    /// It says every two seconds that it is alive: silent for this long, it hangs.
    silent_for: Duration,
}

const TIMES: Times = Times {
    again: Duration::from_secs(1),
    short_life: Duration::from_secs(60),
    ready_within: Duration::from_secs(120),
    silent_for: Duration::from_secs(20),
};

/// Keeps the program running as it is wanted.
struct Keeper {
    program: Box<dyn Program>,
    hub: Sender<HubMsg>,
    stop: Arc<AtomicBool>,
    times: Times,
    state: FlowsState,
    wanted: Option<Wanted>,
    /// The number of the newest run: an older one's last words are not taken for it.
    run: u64,
    child: Option<One>,
    /// When to start it again.
    next: Option<Instant>,
    /// Ends in a row, each soon after its start.
    short: u32,
    /// Log lines not handed on yet, and when the last ones were.
    log: Vec<Entry>,
    logged: Instant,
}

/// The run under way.
struct One {
    running: Box<dyn Running>,
    started: Instant,
    /// Once it is ready.
    port: Option<u16>,
    safe: bool,
    /// How long it has said nothing, counted by this thread's own looks: a computer that slept is not a
    /// program that hangs.
    silent: Duration,
    looked: Instant,
    /// What it wrote to its standard error, the first line that names an error.
    error: Option<String>,
    /// How it ended, and when that was seen.
    ended: Option<(String, Instant)>,
}

impl Keeper {
    fn new(program: Box<dyn Program>, hub: Sender<HubMsg>, stop: Arc<AtomicBool>, times: Times) -> Self {
        Self {
            program,
            hub,
            stop,
            times,
            state: FlowsState::Off,
            wanted: None,
            run: 0,
            child: None,
            next: None,
            short: 0,
            log: Vec::new(),
            logged: Instant::now(),
        }
    }

    /// Until the service stops. The child ends with it ([`Running`]'s drop).
    fn run(mut self, orders: Receiver<Order>) {
        while !self.stop.load(Ordering::Relaxed) {
            let wait = if self.log.is_empty() {
                LOOK_EVERY
            } else {
                LOG_EVERY
            };
            match orders.recv_timeout(wait) {
                Ok(order) => self.take(order),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.look();
            self.pass_log_on();
        }
    }

    fn take(&mut self, order: Order) {
        match order {
            Order::Want(wanted) => {
                let same = match (&self.wanted, &wanted) {
                    // The language is only the first flow's.
                    (Some(now), Some(new)) => now.mqtt == new.mqtt,
                    (None, None) => true,
                    _ => false,
                };
                self.wanted = wanted;
                if !same {
                    self.start_anew();
                }
            }
            Order::Restart => self.start_anew(),
            Order::Open(reply) => {
                let _ = reply.send(self.open());
            }
            Order::Heard(run, heard) if run == self.run => self.hear(heard),
            Order::Heard(..) => {}
        }
    }

    /// Stop what runs, and start as it is wanted now.
    fn start_anew(&mut self) {
        self.child = None;
        self.short = 0;
        self.next = self.wanted.is_some().then(Instant::now);
        if self.next.is_none() {
            self.set(FlowsState::Off);
        }
    }

    fn hear(&mut self, heard: Heard) {
        let Some(one) = &mut self.child else { return };
        one.silent = Duration::ZERO;
        match heard {
            Heard::Said(Said::Ready { port }) => {
                one.port = Some(port);
                let safe = one.safe;
                self.set(FlowsState::Running { port, safe });
            }
            Heard::Said(Said::Flows(Runs::Started)) => {
                one.safe = false;
                if let Some(port) = one.port {
                    self.set(FlowsState::Running { port, safe: false });
                }
            }
            Heard::Said(Said::Log { level, text }) => self.log(level, &text),
            Heard::Said(Said::Alive(_)) => {}
            Heard::Error(line) => {
                if one.error.is_none() && names_an_error(&line) {
                    one.error = Some(line.trim().to_string());
                }
                self.log(FlowsLevel::Error, &line);
            }
        }
    }

    /// The child's end, its silence, and the start that is due.
    fn look(&mut self) {
        if let Some(one) = &mut self.child {
            // At most two looks' time at once: the rest the computer slept.
            one.silent += one.looked.elapsed().min(LOOK_EVERY * 2);
            one.looked = Instant::now();
            if one.ended.is_none() {
                one.ended = one.running.ended().map(|how| (how, Instant::now()));
            }
            let hangs = match one.port {
                Some(_) => one.silent >= self.times.silent_for,
                None => one.started.elapsed() >= self.times.ready_within,
            };
            match &one.ended {
                Some((how, seen)) if seen.elapsed() >= LAST_WORDS => {
                    let why = one.error.take().unwrap_or_else(|| how.clone());
                    self.ended(why);
                }
                None if hangs => self.ended("it does not answer any more".into()),
                _ => {}
            }
        }
        if self.next.is_some_and(|at| at <= Instant::now()) {
            self.next = None;
            self.start();
        }
    }

    fn start(&mut self) {
        let Some(wanted) = self.wanted.clone() else { return };
        let safe = self.short >= 2;
        self.run += 1;
        if !self.program.is_prepared() {
            self.set(FlowsState::Unpacking);
            if let Err(Failure { why, error }) = self.program.prepare() {
                return self.fail(why, error);
            }
        }
        self.set(FlowsState::Starting);
        match self.program.start(self.run, &wanted, safe) {
            Ok(running) => {
                let now = Instant::now();
                self.child = Some(One {
                    running,
                    started: now,
                    port: None,
                    safe,
                    silent: Duration::ZERO,
                    looked: now,
                    error: None,
                    ended: None,
                });
            }
            // Nothing here changes by itself (no files, a full disk, a program this system does not run).
            Err(Failure { why, error }) => self.fail(why, error),
        }
    }

    /// It ended, or hangs: again in a moment, then without the flows, then not any more.
    fn ended(&mut self, why: String) {
        let Some(one) = self.child.take() else { return };
        if one.started.elapsed() >= self.times.short_life {
            self.short = 0;
        }
        drop(one);
        self.short += 1;
        self.log(FlowsLevel::Error, &format!("Node-RED ended: {why}"));
        if self.short > 2 {
            self.fail(FlowsWhy::Ended, why);
            return;
        }
        self.set(FlowsState::Starting);
        self.next = Some(Instant::now() + self.times.again);
    }

    fn fail(&mut self, why: FlowsWhy, error: String) {
        tracing::warn!("Node-RED does not run: {error}");
        self.set(FlowsState::Failed { why, error });
    }

    /// The address that opens the editor in the browser: a code for one use, as an address is seen by other
    /// programs and stays in the browser's history.
    fn open(&mut self) -> Result<String, Error> {
        let Some(One {
            running,
            port: Some(port),
            ..
        }) = &mut self.child
        else {
            return Err(Error::FlowsNotRunning);
        };
        let code = generate_token();
        let line = serde_json::json!({ "code": code }).to_string();
        running.tell(&line).map_err(|_| Error::FlowsNotRunning)?;
        Ok(format!("http://127.0.0.1:{port}/open/{code}"))
    }

    fn set(&mut self, state: FlowsState) {
        if self.state != state {
            self.state = state.clone();
            let _ = self.hub.send(HubMsg::Flows(state));
        }
    }

    fn log(&mut self, level: FlowsLevel, text: &str) {
        self.log.push(entry(level, text));
    }

    fn pass_log_on(&mut self) {
        if !self.log.is_empty() && self.logged.elapsed() >= LOG_EVERY {
            self.logged = Instant::now();
            let _ = self.hub.send(HubMsg::FlowsLog(std::mem::take(&mut self.log)));
        }
    }
}

/// Whether a line of the standard error begins with an error's name, as Node.js writes one that ended it
/// (`TypeError: ...`, `Error [ERR_X]: ...`), below the line of code it came from.
fn names_an_error(line: &str) -> bool {
    line.split([':', ' '])
        .next()
        .is_some_and(|name| name.ends_with("Error"))
}

/// A log line as it is kept: several lines of text stay so (an error with its place in the code), with nothing
/// that would act on a terminal, cut at [`LINE_LENGTH`].
fn entry(level: FlowsLevel, text: &str) -> Entry {
    let mut clean = (text.trim().lines())
        .map(sanitize_line)
        .collect::<Vec<_>>()
        .join("\n");
    if clean.len() > LINE_LENGTH {
        let end = (0..=LINE_LENGTH).rev().find(|&i| clean.is_char_boundary(i));
        clean.truncate(end.unwrap_or(0));
        clean.push_str(" ...");
    }
    Entry {
        ts_ms: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64),
        level,
        text: clean,
    }
}

/// Node-RED itself.
struct NodeRed {
    config: FlowsConfig,
    token: String,
    /// The user's folder, and the one of its own files, with the version this build has of them.
    user: PathBuf,
    runtime: PathBuf,
    version: Option<String>,
    stop: Arc<AtomicBool>,
    orders: Sender<Order>,
}

impl Program for NodeRed {
    fn is_prepared(&self) -> bool {
        self.version
            .as_ref()
            .is_some_and(|version| self.runtime.join(version).is_dir())
    }

    fn prepare(&mut self) -> Result<(), Failure> {
        let Some((archive, version)) = archive(&self.config.files) else {
            let dir = self.config.files.display();
            return Err(Failure::new(
                FlowsWhy::Missing,
                format!("there is no Node-RED in {dir}"),
            ));
        };
        unpack(&archive, &self.runtime, &version, &self.stop)
            .map_err(|e| Failure::new(FlowsWhy::Unpack, e))?;
        self.version = Some(version);
        Ok(())
    }

    fn start(&mut self, run: u64, wanted: &Wanted, safe: bool) -> Result<Box<dyn Running>, Failure> {
        let node = (self.config.files).join(if cfg!(windows) { "node.exe" } else { "node" });
        let home = self.runtime.join(self.version.as_deref().unwrap_or_default());
        let start = |e: std::io::Error| Failure::new(FlowsWhy::Start, e);
        create_private(&self.user).map_err(start)?;
        let mut child = self.command(&node, &home, wanted).spawn().map_err(start)?;
        let stdin = child.stdin.take();
        if let Some(stdout) = child.stdout.take() {
            listen(run, stdout, self.orders.clone(), |line| {
                // What a node printed itself is a line of the log too.
                Heard::Said(serde_json::from_str(&line).unwrap_or(Said::Log {
                    level: FlowsLevel::Info,
                    text: line,
                }))
            });
        }
        if let Some(stderr) = child.stderr.take() {
            listen(run, stderr, self.orders.clone(), Heard::Error);
        }
        let mut process = Process { child, stdin };
        process.tell(&self.first_line(wanted, safe)).map_err(start)?;
        Ok(Box::new(process))
    }
}

impl NodeRed {
    fn command(&self, node: &Path, home: &Path, wanted: &Wanted) -> Command {
        let mut command = Command::new(node);
        command
            // Servers are trusted as the system trusts them, a company's own CA too.
            .arg("--use-system-ca")
            .arg(home.join("src").join("main.ts"))
            .current_dir(&self.user)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // What the user set for their own Node.js is not for this one.
        for name in ["NODE_OPTIONS", "NODE_PATH", "NODE_EXTRA_CA_CERTS", "NODE_ENV"] {
            command.env_remove(name);
        }
        if let Some(ca) = &wanted.mqtt.ca {
            command.env("NODE_EXTRA_CA_CERTS", ca);
        }
        // Nodes the user adds may run `node` while they are installed: the same one.
        if let Some(dir) = node.parent() {
            let path = std::env::var_os("PATH").unwrap_or_default();
            let dirs = std::iter::once(dir.to_path_buf()).chain(std::env::split_paths(&path));
            if let Ok(path) = std::env::join_paths(dirs) {
                command.env("PATH", path);
            }
        }
        #[cfg(windows)]
        {
            // No console window of its own.
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::os::windows::process::CommandExt::creation_flags(&mut command, CREATE_NO_WINDOW);
        }
        command
    }

    /// The child's first line (`Config` in `gui/node-red/src/protocol.ts`).
    fn first_line(&self, wanted: &Wanted, safe: bool) -> String {
        let Mqtt {
            url, login, prefix, ..
        } = &wanted.mqtt;
        let language = match wanted.language {
            Language::System => self.config.system_language,
            language => language,
        };
        serde_json::json!({
            "dir": self.user,
            "token": self.token,
            "port": PORT,
            "frames": self.config.frames,
            "mqtt": {
                "url": url,
                "username": login.as_ref().map_or("", |l| l.user.as_str()),
                "password": login.as_ref().map_or("", |l| l.password.as_str()),
                "prefix": prefix,
            },
            "language": if language == Language::Cs { "cs" } else { "en" },
            "safe": safe,
        })
        .to_string()
    }
}

/// Read a child's output line by line until it closes.
fn listen(
    run: u64,
    output: impl std::io::Read + Send + 'static,
    orders: Sender<Order>,
    heard: impl Fn(String) -> Heard + Send + 'static,
) {
    let read = move || {
        let mut lines = BufReader::new(output);
        let mut line = Vec::new();
        while matches!(lines.read_until(b'\n', &mut line), Ok(n) if n > 0) {
            let text = String::from_utf8_lossy(&line).trim_end().to_string();
            line.clear();
            if !text.is_empty() && orders.send(Order::Heard(run, heard(text))).is_err() {
                return;
            }
        }
    };
    // Without the thread the child says nothing, and counts as one that did not start.
    let _ = std::thread::Builder::new()
        .name("flows-output".into())
        .spawn(read);
}

struct Process {
    child: Child,
    /// Closed, it ends the child.
    stdin: Option<ChildStdin>,
}

impl Running for Process {
    fn tell(&mut self, line: &str) -> std::io::Result<()> {
        let stdin = self.stdin.as_mut().ok_or(std::io::ErrorKind::BrokenPipe)?;
        stdin.write_all(format!("{line}\n").as_bytes())?;
        stdin.flush()
    }

    fn ended(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) => Some(status.to_string()),
            Err(e) => Some(e.to_string()),
        }
    }
}

/// Let it stop its flows, and end it when it does not.
impl Drop for Process {
    fn drop(&mut self) {
        drop(self.stdin.take());
        let until = Instant::now() + STOP_WITHIN;
        while Instant::now() < until {
            if !matches!(self.child.try_wait(), Ok(None)) {
                return;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The archive in `files` and its version: the part of its name that is not the same in the next one.
fn archive(files: &Path) -> Option<(PathBuf, String)> {
    std::fs::read_dir(files).ok()?.flatten().find_map(|entry| {
        let name = entry.file_name().into_string().ok()?;
        let version = name.strip_prefix("node-red-")?.strip_suffix(".tar.gz")?;
        Some((entry.path(), version.to_string()))
    })
}

/// Unpack `archive` as `dir/version`, and remove the versions before it. It is there whole or not at all: a
/// start that was cut off leaves only a `.part`, which the next one begins again.
fn unpack(archive: &Path, dir: &Path, version: &str, stop: &AtomicBool) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let part = dir.join(format!("{version}.part"));
    let old: Vec<PathBuf> = std::fs::read_dir(dir)?.flatten().map(|e| e.path()).collect();
    if part.exists() {
        std::fs::remove_dir_all(&part)?;
    }
    let file = std::fs::File::open(archive)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(BufReader::new(file)));
    archive.set_preserve_mtime(false);
    std::fs::create_dir_all(&part)?;
    for entry in archive.entries()? {
        if stop.load(Ordering::Relaxed) {
            return Err(std::io::Error::other("the service stops"));
        }
        entry?.unpack_in(&part)?;
    }
    std::fs::rename(&part, dir.join(version))?;
    for path in old {
        // One that is still in use on Windows goes the next time.
        let _ = std::fs::remove_dir_all(path);
    }
    Ok(())
}

/// A folder only the user can read: the flows hold logins.
fn create_private(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir)
}

#[cfg(test)]
mod tests;
