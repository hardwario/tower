//! The console of one board, for a front end's own view of what `tower console` shows in a terminal
//! (docs/gui/design.md, *Console*): its log, its events and its shell.
//!
//! One thread per open console, which the hub thread starts and ends. It keeps to the board, not to the
//! way to it: it holds the board's port while nobody else needs it, listens in on the running gateway when
//! the board is the gateway's dongle ([`tower_mqtt::serial::Tap`]), and steps aside for any other action of
//! the app (a flash, a reset, a pairing, a start of the gateway), to come back right after it. So the
//! console stays open over a flash and shows the board's first words. What a board says is read by the
//! session `tower console` reads it with ([`tower_host::console`]).
//!
//! The output goes to the hub thread in batches: a board that logs without a pause sends hundreds of lines
//! a second.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use tower_host::console::{BOOT_LIMIT, NotSent, Session, TabSaid};
pub use tower_host::console::{Completions, Firmware, Said};
use tower_host::link::{Link, RETRY};
use tower_host::port::{OpenError, OpenErrorKind, Port};
pub use tower_host::session::Mismatch;
use tower_host::session::read_some;
use tower_host::term::sanitize_line;
use tower_mqtt::serial::{Heard, Tapped};
use tower_protocol::msg::{ShellCommand, ShellResult};
use tower_protocol::{MAX_WIRE, Msg, MsgType, decode_msg, encode_frame};

use crate::devices::{BoardKind, DeviceError};
use crate::error::Error;
use crate::msg::{HubMsg, Reply};
use crate::ports::{Action, Claim, Ports, same_port};
use crate::usb::Usb;

/// The lines kept of the log and of the shell, as `tower console` keeps them.
pub const CONSOLE_LINES: usize = 5000;
/// How often what a board says goes to the hub thread, and from there to the window.
const BATCH_EVERY: Duration = Duration::from_millis(50);
/// How long a read waits for the board before a request gets its turn.
pub(crate) const READ_TIMEOUT: Duration = Duration::from_millis(20);
/// The pause before the console comes back to a port it gave up: the action that asked for it takes it
/// meanwhile, and its end is noticed within this.
const ASIDE: Duration = Duration::from_millis(200);
/// How long the service's end waits for the console's: a port closed in order leaves its board running.
const END_WITHIN: Duration = Duration::from_secs(2);

/// A line of the console.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConsoleLine {
    /// Its number, one higher than the line before it: a front end sees by it what it missed.
    pub seq: u64,
    /// When it was read (Unix milliseconds).
    pub ts_ms: u64,
    #[serde(flatten)]
    pub said: Said,
}

/// The open console.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ConsoleState {
    pub port: String,
    pub board: BoardKind,
    pub link: ConsoleLink,
    /// From the board's last `Hello`: one that ran already when the console opened does not say it again.
    pub firmware: Option<Firmware>,
    /// The board was built from another checkout: nothing it sends is read.
    pub mismatch: Option<Mismatch>,
    /// The board was restarted from here and has not said anything since.
    pub starting: Option<Starting>,
    /// A command waits for its answer.
    pub busy: bool,
    /// Frames that did not arrive whole: damaged, unreadable or missing.
    pub lost: u64,
}

/// How the console reaches its board.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ConsoleLink {
    Opening,
    /// Over its own USB port.
    Cable,
    /// The running gateway's dongle, whose port the gateway shares.
    Gateway,
    /// Another action of the app has the board: its [code](Action::code), and the image of a flash.
    Aside {
        action: &'static str,
        image: Option<String>,
    },
    /// The board is not on USB (any more): it is taken up again when it is back, in any socket.
    Unplugged,
    /// Another program has the port open.
    Busy {
        error: String,
    },
    Failed {
        error: String,
    },
}

impl ConsoleLink {
    fn is_up(&self) -> bool {
        matches!(self, Self::Cable | Self::Gateway)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Starting {
    Now,
    /// Past the longest start there is ([`BOOT_LIMIT`]).
    Late,
}

/// The last [`CONSOLE_LINES`] lines of the log and as many of the shell, numbered as one: a board that logs
/// without a pause does not push out what the shell answered.
#[derive(Default)]
pub(crate) struct ConsoleLog {
    log: VecDeque<ConsoleLine>,
    shell: VecDeque<ConsoleLine>,
    last: u64,
}

impl ConsoleLog {
    /// Number and keep what was said; answers it as kept.
    pub(crate) fn push(&mut self, said: Vec<(u64, Said)>) -> Vec<ConsoleLine> {
        let numbered = said.into_iter().map(|(ts_ms, said)| {
            self.last += 1;
            ConsoleLine {
                seq: self.last,
                ts_ms,
                said,
            }
        });
        let new: Vec<ConsoleLine> = numbered.collect();
        for line in &new {
            let lines = match line.said {
                Said::Shell(_) => &mut self.shell,
                _ => &mut self.log,
            };
            if lines.len() == CONSOLE_LINES {
                lines.pop_front();
            }
            lines.push_back(line.clone());
        }
        new
    }

    /// Forget the lines; the numbers go on.
    pub(crate) fn clear(&mut self) {
        self.log.clear();
        self.shell.clear();
    }

    /// The lines after number `after` (all with `None`), oldest first.
    pub(crate) fn since(&self, after: Option<u64>) -> Vec<ConsoleLine> {
        let after = after.unwrap_or(0);
        let both = self.log.iter().chain(&self.shell);
        let mut lines: Vec<ConsoleLine> = both.filter(|l| l.seq > after).cloned().collect();
        lines.sort_unstable_by_key(|l| l.seq);
        lines
    }
}

/// The board a console is on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Board {
    pub(crate) port: String,
    pub(crate) usb_serial: Option<String>,
    pub(crate) kind: BoardKind,
}

impl Board {
    /// Whether `other` is the same board, in whatever socket.
    pub(crate) fn is(&self, other: &Board) -> bool {
        match (&self.usb_serial, &other.usb_serial) {
            (None, None) => same_port(&self.port, &other.port),
            (mine, other) => mine == other,
        }
    }

    /// The port it is on now, if it is on USB.
    fn among(&self, ports: Vec<Port>) -> Option<String> {
        let here = |p: &Port| match &self.usb_serial {
            Some(_) => p.usb_serial == self.usb_serial,
            None => same_port(&p.name, &self.port),
        };
        ports.into_iter().find(here).map(|p| p.name)
    }
}

/// What a front end asks the open console for.
pub(crate) enum Ask {
    /// Send a line to the board's shell. Its answer comes as the console's lines.
    Run { line: String, reply: Reply<()> },
    /// What may follow in `line` at byte `cursor`; `None` when the board does not say.
    Complete {
        line: String,
        cursor: usize,
        reply: Reply<Option<Completions>>,
    },
    /// Restart the board by its reset line; `done`: somebody did that already (the gateway).
    Restart { done: bool, reply: Reply<()> },
}

impl Ask {
    pub(crate) fn refuse(self, why: Error) {
        match self {
            Self::Run { reply, .. } | Self::Restart { reply, .. } => drop(reply.send(Err(why))),
            Self::Complete { reply, .. } => drop(reply.send(Err(why))),
        }
    }
}

/// The open console, as the hub thread holds it. Dropped, it ends.
pub(crate) struct Handle {
    pub(crate) board: Board,
    asks: Sender<Ask>,
    /// Hangs up when the thread ends.
    ended: Receiver<()>,
}

impl Handle {
    pub(crate) fn ask(&self, ask: Ask) {
        if let Err(mpsc::SendError(ask)) = self.asks.send(ask) {
            ask.refuse(Error::NoConsole);
        }
    }

    /// End it, and wait until its port is closed ([`END_WITHIN`]).
    pub(crate) fn end(self) {
        drop(self.asks);
        let _ = self.ended.recv_timeout(END_WITHIN);
    }
}

/// Open a console on `board`. Its news go to the hub thread with this `generation`.
pub(crate) fn open(
    board: Board,
    generation: u64,
    usb: Arc<dyn Usb>,
    ports: Arc<Ports>,
    hub: Sender<HubMsg>,
) -> io::Result<Handle> {
    let (asks_tx, asks) = mpsc::channel();
    let (ending, ended) = mpsc::channel();
    let console = Console {
        board: board.clone(),
        generation,
        usb,
        ports,
        hub,
        asks,
        ended: false,
        session: Session::new(),
        link: ConsoleLink::Opening,
        tab: None,
        said: Vec::new(),
        told: None,
        batch: Instant::now(),
    };
    std::thread::Builder::new()
        .name("hub-console".into())
        .spawn(move || {
            console.run();
            drop(ending);
        })?;
    Ok(Handle {
        board,
        asks: asks_tx,
        ended,
    })
}

/// A board's open port, as the console uses it.
pub(crate) trait Cable: Read + Write + Send {
    /// Restart the board by its reset line.
    fn reset(&mut self) -> io::Result<()>;
}

impl Cable for Link {
    fn reset(&mut self) -> io::Result<()> {
        Link::reset(self)
    }
}

/// Where the console's frames go.
trait Wire {
    fn send(&mut self, frame: &[u8]) -> io::Result<()>;
    fn reset(&mut self) -> io::Result<()>;
}

impl Wire for Box<dyn Cable> {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        self.write_all(frame)?;
        self.flush()
    }

    fn reset(&mut self) -> io::Result<()> {
        (**self).reset()
    }
}

impl Wire for Tapped {
    fn send(&mut self, frame: &[u8]) -> io::Result<()> {
        let sent = self.frames.send(frame.to_vec());
        sent.map_err(|_| io::ErrorKind::NotConnected.into())
    }

    /// The gateway restarts its dongle, which it is asked for like for everything else.
    fn reset(&mut self) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

struct Console {
    board: Board,
    generation: u64,
    usb: Arc<dyn Usb>,
    ports: Arc<Ports>,
    hub: Sender<HubMsg>,
    asks: Receiver<Ask>,
    /// The hub thread let go of the console.
    ended: bool,
    session: Session,
    link: ConsoleLink,
    /// Who waits for what Tab finds.
    tab: Option<Reply<Option<Completions>>>,
    /// What the next batch holds, each with its time.
    said: Vec<(u64, Said)>,
    /// The state the hub thread has.
    told: Option<ConsoleState>,
    /// When the last batch went out.
    batch: Instant,
}

impl Console {
    fn run(mut self) {
        while !self.ended {
            let pause = self.attach();
            let until = Instant::now() + pause;
            while !self.ended && Instant::now() < until {
                self.take_asks(None);
                self.turn();
                std::thread::sleep(READ_TIMEOUT);
            }
        }
    }

    /// Find the board and be its console until something ends that; how long to wait before the next
    /// try.
    fn attach(&mut self) -> Duration {
        let port = match self.usb.ports() {
            Ok(ports) => self.board.among(ports),
            Err(error) => {
                self.link = ConsoleLink::Failed { error };
                return RETRY;
            }
        };
        let Some(port) = port else {
            self.link = ConsoleLink::Unplugged;
            return RETRY;
        };
        let shared = (self.board.usb_serial.as_deref()).and_then(|serial| self.ports.shared(serial));
        if let Some(tapped) = shared {
            self.on_gateway(tapped);
            return ASIDE;
        }
        let ports = self.ports.clone();
        let claim = match ports.claim(&port, Action::Console) {
            Ok(claim) => claim,
            Err(held) => {
                let image = match &held.action {
                    Action::Flash(image) => Some(image.clone()),
                    _ => None,
                };
                let action = held.action.code();
                self.link = ConsoleLink::Aside { action, image };
                return ASIDE;
            }
        };
        match self.usb.console(&port) {
            Ok(cable) => {
                self.on_cable(cable, &port, &claim);
                ASIDE
            }
            Err(e) => {
                self.link = not_open(&e);
                RETRY
            }
        }
    }

    /// The board's own port, until it fails or somebody else needs it.
    fn on_cable(&mut self, mut cable: Box<dyn Cable>, port: &str, claim: &Claim<'_>) {
        self.up(ConsoleLink::Cable, port);
        let mut buf = [0u8; 1024];
        while !self.ended && !claim.is_wanted() {
            self.take_asks(Some(&mut cable));
            match read_some(&mut *cable, &mut buf) {
                Ok(n) => self.session.bytes(&buf[..n], Instant::now()),
                Err(_) => break,
            }
            self.turn();
        }
        self.down(ConsoleLink::Opening);
    }

    /// The gateway's dongle, until the gateway ends.
    fn on_gateway(&mut self, mut tapped: Tapped) {
        while !self.ended {
            if self.link.is_up() {
                self.take_asks(Some(&mut tapped));
            } else {
                self.take_asks(None);
            }
            match tapped.heard.recv_timeout(READ_TIMEOUT) {
                Ok(Heard::Up(port)) => self.up(ConsoleLink::Gateway, &port),
                Ok(Heard::Down) => self.down(ConsoleLink::Unplugged),
                Ok(Heard::Frame(frame)) => self.session.frame(&frame, Instant::now()),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
            self.turn();
        }
        self.down(ConsoleLink::Opening);
    }

    fn up(&mut self, link: ConsoleLink, port: &str) {
        let moved = !same_port(port, &self.board.port);
        self.board.port = port.to_string();
        self.session.link_up(moved.then_some(port));
        self.link = link;
    }

    fn down(&mut self, link: ConsoleLink) {
        self.session.link_lost();
        self.link = link;
        if !self.ended {
            self.answer_tab(Err(Error::ConsoleDown));
        }
    }

    /// Do what was asked, on `wire` while there is one.
    fn take_asks(&mut self, mut wire: Option<&mut dyn Wire>) {
        loop {
            let ask = match self.asks.try_recv() {
                Ok(ask) => ask,
                Err(TryRecvError::Empty) => return,
                Err(TryRecvError::Disconnected) => {
                    self.ended = true;
                    return;
                }
            };
            let Some(wire) = wire.as_mut() else {
                ask.refuse(Error::ConsoleDown);
                continue;
            };
            let now = Instant::now();
            match ask {
                Ask::Run { line, reply } => {
                    let sent = self.session.command(&line, now, |frame| wire.send(frame));
                    let _ = reply.send(sent.map_err(Error::from));
                }
                Ask::Complete { line, cursor, reply } => {
                    // The one asked before is about a line that is gone.
                    self.answer_tab(Ok(None));
                    match (self.session).complete(&line, cursor, now, |frame| wire.send(frame)) {
                        Ok(()) => self.tab = Some(reply),
                        Err(e) => drop(reply.send(Err(e.into()))),
                    }
                }
                Ask::Restart { done, reply } => {
                    let pulsed = if done { Ok(()) } else { wire.reset() };
                    if pulsed.is_ok() {
                        self.session.restarted(now);
                    }
                    let _ = reply.send(pulsed.map_err(|_| Error::ConsoleDown));
                }
            }
        }
    }

    fn answer_tab(&mut self, found: Result<Option<Completions>, Error>) {
        if let Some(reply) = self.tab.take() {
            let _ = reply.send(found);
        }
    }

    /// Take what the session has to say, and hand it on when a batch is due.
    fn turn(&mut self) {
        let now = Instant::now();
        self.session.expire(now);
        let ts_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
        for said in self.session.take() {
            match said {
                Said::Tab(TabSaid::Found(found)) => self.answer_tab(Ok(Some(found))),
                Said::Tab(TabSaid::NoAnswer) => self.answer_tab(Ok(None)),
                said => self.said.push((ts_ms, said)),
            }
        }
        if !self.session.is_completing() {
            self.answer_tab(Ok(None));
        }
        if now.duration_since(self.batch) < BATCH_EVERY {
            return;
        }
        let state = self.state(now);
        if self.said.is_empty() && self.told.as_ref() == Some(&state) {
            return;
        }
        self.batch = now;
        self.told = Some(state.clone());
        let _ = self.hub.send(HubMsg::ConsoleSaid {
            generation: self.generation,
            state,
            said: std::mem::take(&mut self.said),
        });
    }

    fn state(&self, now: Instant) -> ConsoleState {
        let health = &self.session.health;
        ConsoleState {
            port: self.board.port.clone(),
            board: self.board.kind.clone(),
            link: self.link.clone(),
            firmware: health.firmware.clone(),
            mismatch: health.mismatch.clone(),
            starting: health.starting.map(|since| {
                if now.duration_since(since) < BOOT_LIMIT {
                    Starting::Now
                } else {
                    Starting::Late
                }
            }),
            busy: self.session.running_for(now).is_some(),
            // Another checkout's frames are not damaged, and have a banner of their own.
            lost: match health.mismatch {
                Some(_) => 0,
                None => health.bad_frames + health.unreadable + health.gaps,
            },
        }
    }
}

impl Drop for Console {
    /// Whoever still waits hears that the console is gone, not that the service stopped.
    fn drop(&mut self) {
        self.answer_tab(Err(Error::NoConsole));
        for ask in self.asks.try_iter() {
            ask.refuse(Error::NoConsole);
        }
    }
}

/// The number of the command of [`run_line`]: far from a console's, which counts its own from 1.
const LINE_ID: u16 = 0x7E00;
/// How long a board may take for the line.
const LINE_WITHIN: Duration = Duration::from_secs(5);

/// Run one line in the shell of the dongle the gateway runs on, beside a console that may be open on it. One
/// that failed there is an error with what the board said.
pub(crate) fn run_line(dongle: &mut Tapped, line: &str) -> Result<(), Error> {
    let command = ShellCommand {
        cmd_id: LINE_ID,
        line,
    };
    let mut wire = [0u8; MAX_WIRE];
    let n = encode_frame(MsgType::ShellCommand, 0, &command, &mut wire).map_err(|_| Error::LineTooLong)?;
    let deadline = Instant::now() + LINE_WITHIN;
    let mut text = String::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match dongle.heard.recv_timeout(left) {
            Ok(Heard::Up(_)) => dongle.send(&wire[..n]).map_err(|_| Error::SerialDown)?,
            Ok(Heard::Down) | Err(RecvTimeoutError::Disconnected) => return Err(Error::SerialDown),
            Ok(Heard::Frame(frame)) => {
                let Ok((_, Msg::ShellResponse(answer))) = decode_msg(&frame) else {
                    continue;
                };
                if answer.cmd_id != LINE_ID {
                    continue;
                }
                text.push_str(answer.text);
                match answer.end {
                    None => {}
                    Some(ShellResult::Ok) => return Ok(()),
                    Some(_) => {
                        return Err(DeviceError::Failed(sanitize_line(text.trim()).into_owned()).into());
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => return Err(Error::Timeout),
        }
    }
}

impl From<NotSent> for Error {
    fn from(e: NotSent) -> Self {
        match e {
            NotSent::TooLong => Self::LineTooLong,
            NotSent::Link => Self::ConsoleDown,
        }
    }
}

/// Why the port did not open.
fn not_open(e: &OpenError) -> ConsoleLink {
    let error = e.to_string();
    match e.kind {
        OpenErrorKind::Busy => ConsoleLink::Busy { error },
        OpenErrorKind::NotFound => ConsoleLink::Unplugged,
        OpenErrorKind::Denied | OpenErrorKind::Other => ConsoleLink::Failed { error },
    }
}

#[cfg(test)]
mod tests;
