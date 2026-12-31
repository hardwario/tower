//! `tower console`: the ratatui TUI of one board, on its USB cable.
//!
//! One synchronous loop owns the serial port: it polls the keyboard (short timeout), drains all
//! incoming frames through one `FrameDecoder`, and redraws. Everything is async-via-drain: Tab
//! sends a `ShellComplete` and Enter sends a `ShellCommand`; the responses (`ShellCompletions` /
//! `ShellResponse`) are handled when they arrive in the drain, so nothing blocks.
//!
//! This file holds the state and the link; `keys.rs` the keyboard and the mouse, `draw.rs` the
//! screen, on the parts shared with `tower gateway` (`crate::ui`). Layout and keys:
//! `docs/cli/tui.md`.

mod draw;
mod keys;
#[cfg(test)]
mod tests;

use std::collections::VecDeque;
use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::layout::Rect;
use tower_host::session::{FramingWatch, MAX_RESPONSE_BYTES, Mismatch, completion_start, read_some};
use tower_host::term::sanitize_line;
use tower_protocol::msg::{
    CandidateKind, Dropped, Event as EvMsg, Hello, Level, Log, Print, ShellCommand, ShellComplete,
    ShellCompletions, ShellResponse,
};
use tower_protocol::{FrameDecoder, MsgType, decode_frame, encode_frame};

use crate::history::History;
use crate::render::device_text;
use crate::ui::{self, Buttons, Feed, Notice, Prompt, Seen, ShellLine, Tone};

/// Scrollback per pane, in lines.
const CAP: usize = 5000;

/// How long an in-flight command may wait with no response activity before it's closed with a
/// "no response … (timed out)" marker. The same idle budget as `exec`/`shell`'s default
/// `--timeout` (sized above the firmware's ~5.2 s EEPROM-compaction stall), so a slow but
/// healthy command is never written off early.
const PENDING_IDLE: Duration = Duration::from_millis(crate::DEFAULT_TIMEOUT_MS);

/// A boot `Hello` orphans the commands sent to the *previous* device session, but a command
/// typed in the same instant may already have reached the new one: the Hello is read up to a
/// drain tick (+ UART transit) after the device emitted it. Only commands older than this when
/// the Hello is processed are written off; younger ones wait for their answer (or the timeout).
const HELLO_RACE: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pane {
    Logs,
    Events,
    /// The device's shell, SSH-style: what was said, and the prompt under it.
    Shell,
}

impl Pane {
    /// In the order of their numbers, which is the order Tab walks them in.
    const ALL: [Pane; 3] = [Pane::Logs, Pane::Events, Pane::Shell];

    fn number(self) -> u8 {
        self as u8 + 1
    }

    fn name(self) -> &'static str {
        match self {
            Pane::Logs => "Logs",
            Pane::Events => "Events",
            Pane::Shell => "Shell",
        }
    }

    fn next(self) -> Pane {
        Pane::ALL[(self as usize + 1) % 3]
    }

    fn previous(self) -> Pane {
        Pane::ALL[(self as usize + 2) % 3]
    }
}

/// One line of the Logs pane.
#[derive(Debug, Clone, PartialEq)]
enum LogLine {
    Record {
        uptime_us: u64,
        level: Level,
        module: String,
        message: String,
    },
    /// What the app prints by itself.
    Print(String),
    /// Said by the console: what it is connected to, that the board started, that records were
    /// lost, that the firmware speaks another schema.
    Note(Tone, String),
}

/// One event: its name and its fields.
#[derive(Debug, Clone, PartialEq)]
struct EventLine {
    name: String,
    fields: Vec<(String, String)>,
}

/// What the Logs and the Events show of all they hold: a view, nothing is lost by it.
#[derive(Clone)]
struct Filter {
    /// The least severe level shown.
    least: Level,
    /// Only lines with this text, ignoring case.
    text: String,
}

impl Filter {
    /// What `L` walks through.
    const LEVELS: [Level; 4] = [Level::Trace, Level::Info, Level::Warn, Level::Error];

    fn new() -> Filter {
        Filter {
            least: Level::Trace,
            text: String::new(),
        }
    }

    fn next_level(&mut self) {
        let at = Filter::LEVELS.iter().position(|l| *l == self.least).unwrap_or(0);
        self.least = Filter::LEVELS[(at + 1) % Filter::LEVELS.len()];
    }

    fn has_text(&self, line: &str) -> bool {
        self.text.is_empty() || line.to_lowercase().contains(&self.text.to_lowercase())
    }

    fn shows_log(&self, line: &LogLine) -> bool {
        match line {
            LogLine::Record {
                level,
                module,
                message,
                ..
            } => *level as u8 <= self.least as u8 && self.has_text(&format!("{module}: {message}")),
            // What the app prints has no severity: it goes with the ordinary records.
            LogLine::Print(text) => self.least as u8 >= Level::Info as u8 && self.has_text(text),
            // What the console says has no severity either. That the board started is found by its
            // text like any line; trouble explains what is missing, so it is always there.
            LogLine::Note(Tone::Info | Tone::Good, text) => self.has_text(text),
            LogLine::Note(..) => true,
        }
    }

    fn shows_event(&self, event: &EventLine) -> bool {
        self.has_text(&event.text())
    }
}

impl EventLine {
    fn text(&self) -> String {
        let mut text = self.name.clone();
        for (key, value) in &self.fields {
            text.push_str(&format!(" {key}={value}"));
        }
        text
    }
}

/// What Tab found: a list over the prompt. Tab again puts its entries into the line one by one.
struct Completions {
    /// Where the token they complete begins in the line.
    start: usize,
    items: Vec<(String, CandidateKind)>,
    /// The device had more than fit in one answer.
    more: bool,
    picked: Option<usize>,
}

/// A box over the panes that wants an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Modal {
    Help,
    /// Restarting stops what the board is doing, so it is asked about.
    Restart,
}

/// What the frame drew where, for the mouse.
#[derive(Default)]
struct Places {
    /// The panes, and before them the tabs of the ones sharing an area.
    panes: Vec<(Rect, Pane)>,
    completions: Vec<(Rect, usize)>,
    buttons: Buttons,
}

struct App {
    port_name: String,
    sp: Option<Box<dyn serialport::SerialPort>>,
    dec: FrameDecoder,
    /// The firmware and its session number, from its last `Hello`; `None` until one is heard (a
    /// board that was running already does not say it again).
    device: Option<(String, u32)>,
    logs: Feed<(String, LogLine)>,
    events: Feed<(String, EventLine)>,
    filter: Filter,
    /// The filter's text is being typed.
    finding: bool,
    shell: Feed<ShellLine>,
    prompt: Prompt,
    completions: Option<Completions>,
    focus: Pane,
    /// Of Logs and Events the one focused last: the one a small screen shows, and what the
    /// function keys work on from the shell.
    feed: Pane,
    /// The focused pane fills the whole body.
    zoom: bool,
    /// Mouse capture: click and scroll here; off, the terminal's own text selection works.
    mouse: bool,
    modal: Option<Modal>,
    seen: Seen<Modal>,
    /// How far down the help is, where it is higher than the screen.
    help_scroll: u16,
    notice: Option<Notice>,
    cmd_id: u16,
    req_id: u16,
    seq: u16,
    /// In-flight commands, oldest first. A queue, not a single slot, so a slow response never
    /// blocks typing/sending the next command: its lines simply keep landing in the scrollback,
    /// right above the prompt, whenever they arrive. Responses match by `cmd_id` ANYWHERE in the
    /// queue (see [`on_shell_response`]); an entry that will never be answered (superseded by
    /// a later answer, idle past [`PENDING_IDLE`], orphaned by a device restart or a lost link)
    /// is closed with a visible marker instead of silently wedging everything behind it.
    pending: VecDeque<PendingCmd>,
    /// The last scrollback line is an incomplete (no trailing newline yet) piece of the
    /// front in-flight response; the next chunk continues it in place. Cleared by an echo
    /// (a new command visually closes the line) and by completion/truncation.
    resp_partial: bool,
    pending_req: Option<PendingReq>,
    /// Whether we've already warned about a schema mismatch (warn once per mismatch; a Hello
    /// with our tag re-arms it).
    warned_mismatch: bool,
    /// Last frame `seq` seen (any type), for gap detection; re-baselined on every `Hello`.
    last_seq: Option<u16>,
    /// Frames the codec refused to decode (`SchemaMismatch`/`BadCrc`/`BadType`/...). A burst of
    /// these on a live link is the classic stale-peer symptom: shown in the header, not swallowed.
    decode_failures: u64,
    /// Count of `seq` discontinuities (a decoded frame whose `seq` wasn't `prev + 1`).
    seq_gaps: u64,
    /// Frames that decoded at the frame layer but whose postcard payload failed to parse.
    payload_errors: u64,
    /// The device's frames carry another schema tag (it was built from another checkout): the
    /// tag and, once its `Hello` was seen, its firmware, for the header hint. None of its frames
    /// is interpreted. Cleared by a `Hello` with our tag.
    mismatch: Option<Mismatch>,
    /// Every frame failing its CRC: a framing difference the tags cannot see (shown once).
    framing: FramingWatch,
    /// Last failed (re)connect error, shown next to the reconnect indicator. `None` while
    /// connected or before the first failed attempt.
    last_open_error: Option<String>,
    last_open_attempt: Instant,
    /// The moment the reset pulse released, after `--reset` or `R`. Cleared by the first `Hello`;
    /// while set, the header says "starting" with the seconds, so a slow boot (a fallback EEPROM
    /// compaction can hold the chip ~5 s; docs/firmware/storage.md) reads as progress, not a dead
    /// screen. Past [`BOOT_LIMIT`] it turns into a warning.
    boot_wait: Option<Instant>,
    places: Places,
    quit: bool,
    /// Frames drawn, what the spinners turn by.
    tick: u64,
    /// The time of day for a feed's line (the tests hold it still).
    clock: fn() -> String,
}

/// The worst boot the CLI tolerates before it says that no `Hello` came.
const BOOT_LIMIT: Duration = Duration::from_secs(8);

/// One in-flight shell command awaiting its (possibly multi-chunk) response.
struct PendingCmd {
    cmd_id: u16,
    /// The command line as sent, named in the marker if the command is abandoned.
    line: String,
    /// Expected `chunk` index of the next `ShellResponse` frame; a gap means a middle chunk
    /// was CRC-dropped, so the streamed output is truncated.
    next_chunk: u16,
    /// Response bytes streamed so far, capped at [`MAX_RESPONSE_BYTES`] (a device that never
    /// sends `last` mustn't grow the scrollback, or one open partial line, without bound).
    received: usize,
    /// When the command went out (decides which session a `Hello` orphans it from).
    sent: Instant,
    /// Start of the current idle stretch: the send, restarted whenever the device streams a
    /// chunk for any in-flight command (it serializes, so the ones queued behind a busy
    /// command are progressing too). [`PENDING_IDLE`] past this, the command is written off.
    idle_since: Instant,
}

impl PendingCmd {
    fn new(cmd_id: u16, line: String, now: Instant) -> Self {
        PendingCmd {
            cmd_id,
            line,
            next_chunk: 0,
            received: 0,
            sent: now,
            idle_since: now,
        }
    }
}

/// The completion asked for. An answer that comes after more was typed is about another line, so
/// the line and the cursor it was asked for are kept.
struct PendingReq {
    req_id: u16,
    line: String,
    cursor: usize,
    sent: Instant,
    /// As [`PendingCmd::idle_since`]: a board that runs a command answers after it.
    idle_since: Instant,
    /// Tab was pressed again before the answer came.
    again: bool,
}

impl App {
    fn new(port_name: String, history: History) -> Self {
        App {
            port_name,
            sp: None,
            dec: FrameDecoder::new(),
            device: None,
            logs: Feed::new(CAP),
            events: Feed::new(CAP),
            filter: Filter::new(),
            finding: false,
            shell: Feed::new(CAP),
            prompt: Prompt::new(history),
            completions: None,
            focus: Pane::Shell,
            feed: Pane::Logs,
            zoom: false,
            mouse: true,
            modal: None,
            seen: Seen::new(),
            help_scroll: 0,
            notice: None,
            cmd_id: 1,
            req_id: 1,
            seq: 0,
            pending: VecDeque::new(),
            resp_partial: false,
            pending_req: None,
            warned_mismatch: false,
            last_seq: None,
            decode_failures: 0,
            seq_gaps: 0,
            payload_errors: 0,
            mismatch: None,
            framing: FramingWatch::default(),
            last_open_error: None,
            last_open_attempt: Instant::now() - Duration::from_secs(10),
            boot_wait: None,
            places: Places::default(),
            quit: false,
            tick: 0,
            clock: || chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
        }
    }

    fn connected(&self) -> bool {
        self.sp.is_some()
    }

    fn set_focus(&mut self, pane: Pane) {
        self.finding = false;
        self.focus = pane;
        if pane != Pane::Shell {
            self.feed = pane;
        }
    }

    fn say(&mut self, tone: Tone, text: impl Into<String>) {
        self.notice = Some(Notice::new(tone, text));
    }

    fn push_log(&mut self, line: LogLine) {
        let shown = self.filter.shows_log(&line);
        self.logs.push(((self.clock)(), line), shown);
    }

    fn push_shell(&mut self, line: ShellLine) {
        self.resp_partial = false;
        self.shell.push(line, true);
    }
}

/// Close the oldest in-flight command without (the rest of) its response, leaving a visible
/// marker in the scrollback; `why` is an optional ` (reason)` suffix. A command dropped
/// silently is exactly how the shell used to look dead.
fn abandon_front(app: &mut App, why: &str) {
    let Some(p) = app.pending.pop_front() else {
        return;
    };
    let what = if p.next_chunk == 0 {
        "no response to"
    } else {
        "incomplete response to"
    };
    app.push_shell(ShellLine::Trouble(format!("{what} `{}`{why}", p.line)));
}

/// Close every in-flight command (see [`abandon_front`]).
fn abandon_all(app: &mut App, why: &str) {
    while !app.pending.is_empty() {
        abandon_front(app, why);
    }
}

/// Write off in-flight commands that have gone [`PENDING_IDLE`] with no response activity.
/// Commands are queued in send order and activity restarts every clock at once, so the queue
/// stays ordered by `idle_since` and expiry only ever peels from the front.
fn expire_pending(app: &mut App, now: Instant) {
    while app
        .pending
        .front()
        .is_some_and(|p| now.saturating_duration_since(p.idle_since) >= PENDING_IDLE)
    {
        abandon_front(app, " (timed out)");
    }
    if app
        .pending_req
        .as_ref()
        .is_some_and(|r| now.saturating_duration_since(r.idle_since) >= PENDING_IDLE)
    {
        app.pending_req = None;
        app.say(Tone::Warn, "The board does not answer");
    }
}

/// The port failed: drop the handle (the next tick reconnects) and close every in-flight
/// command and completion: their remaining frames can never arrive on a new connection.
fn drop_link(app: &mut App) {
    app.sp = None;
    abandon_all(app, " (link lost)");
    app.pending_req = None;
}

/// Stream a response chunk's text into the shell scrollback line by line, continuing the
/// in-flight partial line in place when the previous chunk ended mid-line. A trailing piece
/// without a newline stays open (`resp_partial`) for the next chunk to extend.
fn append_response_text(app: &mut App, text: &str) {
    let mut pieces = text.split('\n').peekable();
    while let Some(piece) = pieces.next() {
        let ended = pieces.peek().is_some();
        let piece = piece.trim_end_matches('\r');
        if app.resp_partial {
            if let Some(ShellLine::Text(open)) = app.shell.last_mut() {
                open.push_str(piece);
            }
            app.resp_partial = !ended;
        } else if ended || !piece.is_empty() {
            app.push_shell(ShellLine::Text(piece.to_string()));
            app.resp_partial = !ended;
        }
    }
}

pub fn run(port: String, reset: bool) -> Result<()> {
    // The FIRST open is fatal (same contract as the streaming commands): a bad `--device`
    // (typo, EBUSY, EACCES) must exit 1 with the real OS error, not silently spin in the
    // reconnect loop behind an empty screen. Open BEFORE ratatui grabs the terminal so
    // the error prints normally. `--reset` is consumed here, on the initial attach; the
    // reconnect path never re-resets (a flaky link mustn't become a reboot loop).
    let sp = open_port(&port, reset)?;
    let mut app = App::new(port, History::load());
    app.sp = Some(sp);
    if reset {
        app.boot_wait = Some(Instant::now());
    }
    let mut terminal = ui::enter()?;
    let res = run_loop(&mut terminal, app);
    ui::leave();
    res
}

/// How long the loop waits for a key between port reads: short while an answer is due (a
/// completion or a command reply shows as soon as it arrives), longer when idle (device logs
/// can wait a frame, and the loop sleeps instead of spinning).
const POLL_WAITING: Duration = Duration::from_millis(5);
const POLL_IDLE: Duration = Duration::from_millis(33);

/// The console port's read timeout: reads return at once when nothing is there, so draining
/// the port never stalls the keyboard (the loop's sleep is the key poll above).
const READ_TIMEOUT: Duration = Duration::from_millis(1);

/// Open the console port for the TUI (see [`READ_TIMEOUT`]).
fn open_port(port: &str, reset: bool) -> Result<Box<dyn serialport::SerialPort>> {
    let mut sp = tower_host::port::open_console_responsive(port, reset)?;
    let _ = sp.set_timeout(READ_TIMEOUT);
    Ok(sp)
}

fn run_loop(terminal: &mut DefaultTerminal, mut app: App) -> Result<()> {
    while !app.quit {
        ensure_connected(&mut app);
        if app.notice.as_ref().is_some_and(Notice::over) {
            app.notice = None;
        }
        terminal.draw(|f| draw::ui(f, &mut app))?;
        app.tick += 1;

        let wait = if app.pending_req.is_some() || !app.pending.is_empty() {
            POLL_WAITING
        } else {
            POLL_IDLE
        };
        // Every key already typed, then the redraw: a burst of typing (or a paste) lands at once.
        if event::poll(wait)? {
            loop {
                match event::read()? {
                    Event::Key(key) if key.kind != KeyEventKind::Release => {
                        keys::on_key(&mut app, key.code, key.modifiers);
                    }
                    Event::Mouse(m) => keys::on_mouse(&mut app, m),
                    Event::Paste(text) => keys::on_paste(&mut app, &text),
                    _ => {}
                }
                if app.quit || !event::poll(Duration::ZERO)? {
                    break;
                }
            }
        }
        drain_serial(&mut app);
        expire_pending(&mut app, Instant::now());
    }
    Ok(())
}

fn ensure_connected(app: &mut App) {
    if app.sp.is_some() {
        return;
    }
    if app.last_open_attempt.elapsed() < Duration::from_millis(800) {
        return;
    }
    app.last_open_attempt = Instant::now();
    // Reconnect without re-resetting (never re-reset on a flaky link). Unlike the fatal first
    // open in `run`, a later failure isn't fatal (we keep retrying), but we no longer drop it
    // on the floor: stash it so the header can show *why* (EBUSY, EACCES, ENOENT, …) next to
    // the reconnect indicator instead of a bare "reconnecting…" with a green-looking UI.
    match open_port(&app.port_name, false) {
        Ok(sp) => {
            app.sp = Some(sp);
            app.last_open_error = None;
            app.dec.reset();
            // Nothing from the previous connection can still be answered (`drop_link` already
            // closed it all when the port failed; this is belt-and-braces). `cmd_id`
            // deliberately keeps counting across reconnects rather than restarting at 1, so a
            // late answer to an old command can never be mistaken for a new one's.
            abandon_all(app, " (link lost)");
            app.resp_partial = false;
            app.pending_req = None;
        }
        Err(e) => app.last_open_error = Some(tower_host::term::error_line(&e)),
    }
}

/// Reads per loop turn at most (a device streaming nonstop must not starve the keyboard).
const DRAIN_READS: usize = 16;

/// Take everything the port holds (up to [`DRAIN_READS`] reads), so a multi-frame answer shows
/// in one turn instead of one read per turn.
fn drain_serial(app: &mut App) {
    let mut buf = [0u8; 512];
    for _ in 0..DRAIN_READS {
        let Some(mut sp) = app.sp.take() else {
            return;
        };
        // `read_some` folds the idle read timeout and a signal-interrupted poll (a terminal
        // resize delivers SIGWINCH) into "nothing yet"; only a real port failure drops the link.
        match read_some(&mut *sp, &mut buf) {
            Ok(n) => {
                app.sp = Some(sp);
                for &b in &buf[..n] {
                    // Copy the deframed bytes out so the `app.dec` borrow ends before we
                    // borrow `app` mutably in `handle_frame`.
                    if let Some(frame) = app.dec.push(b).map(|inner| inner.to_vec()) {
                        handle_frame(app, &frame);
                    }
                }
                if n == 0 {
                    return;
                }
            }
            Err(_) => return drop_link(app), // `sp` is dropped here → reconnect on the next tick
        }
    }
}

fn handle_frame(app: &mut App, inner: &[u8]) {
    // Capture the decode error instead of dropping the frame silently: a wall of these behind a
    // green "connected" dot is exactly the stale-peer symptom that used to show empty panes. Count them (shown in the header) and, on the first frame carrying another schema
    // tag, shout a red line into the log pane naming the device and the remedy.
    let decoded = decode_frame(inner);
    if app.framing.observe(&decoded) {
        app.push_log(LogLine::Note(Tone::Bad, FramingWatch::MESSAGE.to_string()));
    }
    let (mt, seq, payload) = match decoded {
        Ok(t) => t,
        Err(e) => {
            app.decode_failures += 1;
            if let tower_protocol::Error::SchemaMismatch { got } = e {
                let seen = Mismatch::from_frame(got, inner);
                // Name the device as soon as its Hello does (the first frame may not be one).
                let named_now =
                    seen.device.is_some() && app.mismatch.as_ref().is_some_and(|m| m.device.is_none());
                Mismatch::note(&mut app.mismatch, seen);
                if (!app.warned_mismatch || named_now)
                    && let Some(m) = &app.mismatch
                {
                    let text = format!(
                        "SCHEMA MISMATCH: {} speaks console schema {:#06x}, this `tower` {:#06x}: built \
                         from different checkouts, so none of its frames is interpreted. {}.",
                        m.device_label(),
                        m.tag,
                        tower_protocol::CONSOLE_TAG,
                        m.remedy()
                    );
                    app.push_log(LogLine::Note(Tone::Bad, text));
                    app.warned_mismatch = true;
                }
            }
            return;
        }
    };

    // Sequence-gap accounting (mirrors the plain-CLI renderer): a `Hello` marks a new device
    // session and re-baselines `seq` (the console re-emits `Hello` on every USB plug-in), so a
    // fresh 0 isn't a spurious gap.
    let mut awaited = false;
    if matches!(mt, MsgType::Hello) {
        awaited = app.boot_wait.take().is_some();
        app.last_seq = None;
        // A new device session: commands sent to the old one died with it (the shell
        // restarted), so close them now instead of letting them sit out the idle timeout.
        // Commands younger than the Hello race window may already belong to the new session.
        let now = Instant::now();
        while app
            .pending
            .front()
            .is_some_and(|p| now.saturating_duration_since(p.sent) > HELLO_RACE)
        {
            abandon_front(app, " (device restarted)");
        }
        app.pending_req
            .take_if(|r| now.saturating_duration_since(r.sent) > HELLO_RACE);
    }
    if let Some(prev) = app.last_seq {
        // Wrapping u16 distance minus one: nonzero means at least one frame went missing.
        if seq.wrapping_sub(prev).wrapping_sub(1) != 0 {
            app.seq_gaps += 1;
        }
    }
    app.last_seq = Some(seq);

    match mt {
        // A Hello with our tag: the device runs a firmware from this checkout (again), so any
        // earlier mismatch is over (a later one gets its own warning).
        MsgType::Hello => match postcard::from_bytes::<Hello>(payload) {
            Ok(h) => {
                app.mismatch = None;
                app.warned_mismatch = false;
                on_hello(app, &h, awaited);
            }
            Err(_) => app.payload_errors += 1,
        },
        MsgType::Log => match postcard::from_bytes::<Log>(payload) {
            Ok(l) => app.push_log(LogLine::Record {
                uptime_us: l.uptime_us,
                level: l.level,
                module: sanitize_line(l.module).into_owned(),
                message: sanitize_line(l.message).into_owned(),
            }),
            Err(_) => app.payload_errors += 1,
        },
        MsgType::Print => match postcard::from_bytes::<Print>(payload) {
            Ok(p) => {
                for line in device_text(p.text.trim_end()).lines() {
                    app.push_log(LogLine::Print(line.to_string()));
                }
            }
            Err(_) => app.payload_errors += 1,
        },
        MsgType::Event => match postcard::from_bytes::<EvMsg>(payload) {
            Ok(e) => {
                let field =
                    |(k, v): &(&str, &str)| (sanitize_line(k).into_owned(), sanitize_line(v).into_owned());
                let line = EventLine {
                    name: sanitize_line(e.name).into_owned(),
                    fields: e.fields.iter().map(field).collect(),
                };
                let shown = app.filter.shows_event(&line);
                app.events.push(((app.clock)(), line), shown);
            }
            Err(_) => app.payload_errors += 1,
        },
        MsgType::Dropped => match postcard::from_bytes::<Dropped>(payload) {
            Ok(d) => {
                let text = format!(
                    "{} lost: the board logs faster than the cable carries",
                    crate::ui::count(d.count as usize, "record")
                );
                app.push_log(LogLine::Note(Tone::Warn, text));
            }
            Err(_) => app.payload_errors += 1,
        },
        // Chunks (`chunk`/`last`) stream into the scrollback line by line as they arrive; a
        // chunk boundary mid-line continues the open line in place (see `append_response_text`).
        MsgType::ShellResponse => match postcard::from_bytes::<ShellResponse>(payload) {
            Ok(r) => on_shell_response(app, &r),
            Err(_) => app.payload_errors += 1,
        },
        MsgType::ShellCompletions => {
            match postcard::from_bytes::<ShellCompletions>(payload) {
                Ok(c) if app.pending_req.as_ref().is_some_and(|r| r.req_id == c.req_id) => {
                    // Typed on meanwhile: the answer is about a line that is no longer there.
                    if let Some(r) = app.pending_req.take()
                        && (r.line == app.prompt.line && r.cursor == app.prompt.cursor)
                    {
                        apply_completion(app, &c, r.again);
                    }
                }
                Ok(_) => {} // a completion for a stale req_id: ignore
                Err(_) => app.payload_errors += 1,
            }
        }
        _ => {}
    }
}

/// The device said what it runs: after a start, and again whenever a host connects. A new session
/// is a new start, which the logs show as a line between the two. The first one heard tells only
/// what the console is connected to, unless this console had the board restart (`awaited`): with
/// "started" it looked as if connecting did that.
fn on_hello(app: &mut App, h: &Hello, awaited: bool) {
    let firmware = sanitize_line(&format!("{} {}", h.firmware_name, h.firmware_version)).into_owned();
    let device = Some((firmware.clone(), h.session_id));
    if app.device == device {
        return;
    }
    let started = awaited || app.device.is_some();
    let session = h.session_id;
    let text = if started {
        format!("{firmware} started, session {session}")
    } else {
        format!("Connected to {firmware}, session {session}")
    };
    app.device = device;
    app.push_log(LogLine::Note(Tone::Info, text));
}

/// Route one `ShellResponse` chunk to its in-flight command, streaming its text into the
/// scrollback as it arrives (no wait for `last`).
///
/// Matched by `cmd_id` ANYWHERE in the queue, not just at the front. The device's shell
/// serializes, so an answer for entry `i` proves every older entry is finished: its command was
/// lost on the way in, its `last` chunk was CRC-dropped, or the device reset mid-command.
/// Matching only the front let one such stale entry swallow every later response: the shell
/// went permanently mute. Now the stale ones are closed with a marker and the stream carries
/// on. An unknown `cmd_id` (a late chunk of an abandoned command) is ignored.
fn on_shell_response(app: &mut App, r: &ShellResponse) {
    let Some(idx) = app.pending.iter().position(|p| p.cmd_id == r.cmd_id) else {
        return;
    };
    for _ in 0..idx {
        abandon_front(app, "");
    }
    // The device is demonstrably working through the queue: restart every waiter's idle clock
    // (the commands behind this one can't be answered before it finishes).
    let now = Instant::now();
    for p in &mut app.pending {
        p.idle_since = now;
    }
    if let Some(r) = &mut app.pending_req {
        r.idle_since = now;
    }
    let Some(front) = app.pending.front_mut() else {
        return;
    };
    let expected = front.next_chunk;
    front.next_chunk = r.chunk.wrapping_add(1);
    front.received += r.text.len();
    let over_cap = front.received > MAX_RESPONSE_BYTES;
    let silent = front.received == 0;
    // A `chunk` gap means a middle chunk was CRC-dropped (the decoder silently discards
    // corrupt frames): flag the truncation in place.
    if r.chunk != expected {
        app.push_shell(ShellLine::Trouble(format!(
            "response chunk dropped (expected #{expected}, got #{}); output truncated",
            r.chunk
        )));
    }
    if over_cap {
        // A device streaming one response without end: stop showing it (bounded memory: the
        // open partial line can't grow forever either) and let the queue move on. Its
        // remaining chunks match nothing any more and are ignored.
        if let Some(p) = app.pending.pop_front() {
            app.push_shell(ShellLine::Trouble(format!(
                "response to `{}` exceeded {} KiB; truncated",
                p.line,
                MAX_RESPONSE_BYTES / 1024
            )));
        }
        return;
    }
    append_response_text(app, r.text);
    if r.last {
        app.resp_partial = false;
        // What it printed tells that it worked; a command that prints nothing says so.
        if r.result != 0 || silent {
            app.push_shell(ShellLine::Done(r.result));
        }
        app.pending.pop_front();
    }
}

/// The answer to Tab. `again`: Tab was pressed twice, and the first press only finished a word, so
/// the second one asks what may follow it.
fn apply_completion(app: &mut App, c: &ShellCompletions, again: bool) {
    // `token_start` is device-supplied: the shared validation (`tower shell` uses it too) keeps
    // it on a char boundary and not past the cursor before it reaches `replace_range`, which
    // would panic. The prompt's cursor is always on a boundary.
    let Some(start) = completion_start(&app.prompt.line, app.prompt.cursor, c.token_start) else {
        return;
    };
    match &c.candidates[..] {
        [] => app.say(Tone::Info, "Nothing completes this"),
        [one] => {
            app.prompt
                .replace(start, &format!("{}{}", one.text, after(one.kind)));
            if again {
                send_complete(app);
            }
        }
        many => {
            if !c.common_prefix.is_empty() {
                app.prompt.replace(start, c.common_prefix);
            }
            app.completions = Some(Completions {
                start,
                items: many.iter().map(|m| (m.text.to_string(), m.kind)).collect(),
                more: c.more,
                picked: None,
            });
        }
    }
}

/// What follows a completed word.
fn after(kind: CandidateKind) -> &'static str {
    match kind {
        CandidateKind::Menu | CandidateKind::Command => " ",
        CandidateKind::Arg => "=",
        CandidateKind::Value => "",
    }
}

/// Put entry `i` of the open list into the line.
fn pick_completion(app: &mut App, i: usize) {
    if let Some(list) = &mut app.completions {
        list.picked = Some(i);
        app.prompt.replace(list.start, &list.items[i].0);
    }
}

fn send_complete(app: &mut App) {
    // Asked already for the line as it stands, and the answer is still to come.
    if let Some(r) = &mut app.pending_req
        && (r.line.as_str(), r.cursor) == (app.prompt.line.as_str(), app.prompt.cursor)
    {
        r.again = true;
        return;
    }
    let req_id = app.req_id;
    app.req_id = app.req_id.wrapping_add(1);
    let (line, cursor) = (app.prompt.line.clone(), app.prompt.cursor);
    let request = ShellComplete {
        req_id,
        line: &line,
        cursor: cursor as u16,
    };
    if send_frame(app, MsgType::ShellComplete, &request) {
        let now = Instant::now();
        app.pending_req = Some(PendingReq {
            req_id,
            line,
            cursor,
            sent: now,
            idle_since: now,
            again: false,
        });
    } else {
        app.say(Tone::Warn, "The board is not connected");
    }
}

fn send_command(app: &mut App) {
    let line = app.prompt.line.trim().to_string();
    if line.is_empty() {
        return;
    }
    if ui::is_goodbye(&line) {
        app.prompt.interrupt();
        return app.say(Tone::Info, "Ctrl-C or F10 quits; Esc goes to the other panes");
    }
    let cmd_id = app.cmd_id;
    // Try to send FIRST; only commit UI state (echo, arm reassembly, history, clear the input)
    // if the frame actually went out. A too-long line fails to encode and a dropped link fails
    // to write; in either case keep the typed line so the user can edit/retry, don't arm a
    // reassembly for a command that never left, and say why.
    if !send_frame(app, MsgType::ShellCommand, &ShellCommand { cmd_id, line: &line }) {
        let why = if app.connected() {
            format!(
                "The line is too long: {} bytes at most",
                tower_protocol::MAX_FRAME - 12
            )
        } else {
            "Not sent: the board is not connected".to_string()
        };
        return app.say(Tone::Bad, why);
    }
    app.cmd_id = app.cmd_id.wrapping_add(1);
    // Queue (don't replace): a slow response must not block the next command. Bounded so a
    // dead device can't grow it without limit; the evicted oldest gets its marker, which
    // lands just above this command's echo.
    if app.pending.len() >= 8 {
        abandon_front(app, " (too many in flight)");
    }
    // The echo closes any in-flight partial line; a late response continues on a fresh line
    // under this echo, right above the prompt, in arrival order.
    app.push_shell(ShellLine::Sent(line.clone()));
    app.shell.go_live();
    app.prompt.sent(&line);
    app.pending
        .push_back(PendingCmd::new(cmd_id, line, Instant::now()));
}

fn send_frame<T: serde::Serialize>(app: &mut App, mt: MsgType, payload: &T) -> bool {
    let Some(sp) = app.sp.as_mut() else {
        return false;
    };
    let mut buf = [0u8; tower_protocol::MAX_WIRE];
    let Ok(n) = encode_frame(mt, app.seq, payload, &mut buf) else {
        return false;
    };
    app.seq = app.seq.wrapping_add(1);
    if sp.write_all(&buf[..n]).and_then(|_| sp.flush()).is_err() {
        drop_link(app); // trigger reconnect
        return false;
    }
    true
}

/// Pulse the board's reset line, as `tower reset` does. A Core Module r1's USB goes away with it
/// and the loop reconnects.
fn restart(app: &mut App) {
    let Some(sp) = app.sp.as_mut() else {
        return app.say(Tone::Warn, "The board is not connected");
    };
    if tower_host::port::pulse_reset_into_app(&mut **sp).is_err() {
        return drop_link(app);
    }
    app.boot_wait = Some(Instant::now());
}
