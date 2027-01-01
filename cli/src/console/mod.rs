//! `tower console`: the ratatui TUI of one board, on its USB cable.
//!
//! One synchronous loop owns the serial port: it polls the keyboard (short timeout), drains all
//! incoming bytes into the console's session ([`tower_host::console`], which TOWER Playground shares),
//! and redraws. Everything is async-via-drain: Tab and Enter send their frame, and what comes of it
//! is shown when the drain brings it, so nothing blocks.
//!
//! This file holds the state and the link; `keys.rs` the keyboard and the mouse, `draw.rs` the
//! screen, on the parts shared with `tower gateway` (`crate::ui`). Layout and keys:
//! `docs/cli/tui.md`.

mod draw;
mod keys;
#[cfg(test)]
mod tests;

use std::io::Write;
use std::time::{Duration, Instant};

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyEventKind};
use ratatui::layout::Rect;
use tower_host::console::{
    Candidate, Completions, LogSaid, NotSent, Said, Session, ShellSaid, TabSaid, Unanswered,
};
use tower_host::link::{Link, Reopen};
use tower_host::session::{FramingWatch, MAX_LINE, MAX_RESPONSE_BYTES, Mismatch, read_some};
use tower_host::term::sanitize_line;
use tower_protocol::msg::Level;

use crate::history::History;
use crate::ui::{self, Buttons, Feed, Notice, Prompt, Seen, ShellLine, Tone};

/// Scrollback per pane, in lines.
const CAP: usize = 5000;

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
struct Offer {
    /// Where the token they complete begins in the line.
    start: usize,
    items: Vec<Candidate>,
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
    link: Link,
    /// What the board says and what it was asked.
    session: Session,
    logs: Feed<(String, LogLine)>,
    events: Feed<(String, EventLine)>,
    filter: Filter,
    /// The filter's text is being typed.
    finding: bool,
    shell: Feed<ShellLine>,
    prompt: Prompt,
    completions: Option<Offer>,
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
    /// Last failed (re)connect error, shown next to the reconnect indicator. `None` while
    /// connected or before the first failed attempt.
    last_open_error: Option<String>,
    places: Places,
    quit: bool,
    /// Frames drawn, what the spinners turn by.
    tick: u64,
    /// The time of day for a feed's line (the tests hold it still).
    clock: fn() -> String,
}

impl App {
    fn new(link: Link, history: History) -> Self {
        App {
            link,
            session: Session::new(),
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
            last_open_error: None,
            places: Places::default(),
            quit: false,
            tick: 0,
            clock: || chrono::Local::now().format("%H:%M:%S%.3f").to_string(),
        }
    }

    fn connected(&self) -> bool {
        self.link.is_up()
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

    /// Show what the session has to say.
    fn hear(&mut self) {
        for said in self.session.take() {
            match said {
                Said::Log(said) => self.push_log(log_line(said)),
                Said::Event(said) => {
                    let line = EventLine {
                        name: said.name,
                        fields: said.fields,
                    };
                    let shown = self.filter.shows_event(&line);
                    self.events.push(((self.clock)(), line), shown);
                }
                Said::Shell(ShellSaid::Text { text, joined }) => {
                    match self.shell.last_mut() {
                        Some(ShellLine::Text(open)) if joined => open.push_str(&text),
                        // The line it goes on with was cleared meanwhile.
                        _ => self.shell.push(ShellLine::Text(text), true),
                    }
                }
                Said::Shell(said) => self.shell.push(shell_line(said), true),
                Said::Tab(TabSaid::Found(found)) => apply_completion(self, found),
                Said::Tab(TabSaid::NoAnswer) => self.say(Tone::Warn, "The board does not answer"),
            }
        }
    }
}

/// A line of the log as this screen has it, in its words.
fn log_line(said: LogSaid) -> LogLine {
    match said {
        LogSaid::Record {
            uptime_us,
            level,
            module,
            message,
        } => LogLine::Record {
            uptime_us,
            level,
            module,
            message,
        },
        LogSaid::Print { text } => LogLine::Print(text),
        LogSaid::Connected { firmware, session } => {
            LogLine::Note(Tone::Info, format!("Connected to {firmware}, session {session}"))
        }
        LogSaid::Started { firmware, session } => {
            LogLine::Note(Tone::Info, format!("{firmware} started, session {session}"))
        }
        LogSaid::Moved { port } => LogLine::Note(Tone::Info, format!("The board is on {port} now")),
        LogSaid::Lost { records } => {
            let lost = ui::count(records as usize, "record");
            let text = format!("{lost} lost: the board logs faster than the cable carries");
            LogLine::Note(Tone::Warn, text)
        }
        LogSaid::Mismatch { device, tag } => {
            let m = Mismatch { tag, device };
            let text = format!(
                "SCHEMA MISMATCH: {} speaks console schema {tag:#06x}, this `tower` {:#06x}: built \
                 from different checkouts, so none of its frames is interpreted. {}.",
                m.device_label(),
                tower_protocol::CONSOLE_TAG,
                m.remedy()
            );
            LogLine::Note(Tone::Bad, text)
        }
        LogSaid::Framing => LogLine::Note(Tone::Bad, FramingWatch::MESSAGE.to_string()),
    }
}

/// A line of the shell as this screen has it, in its words.
fn shell_line(said: ShellSaid) -> ShellLine {
    ShellLine::Trouble(match said {
        ShellSaid::Sent { line } => return ShellLine::Sent(line),
        ShellSaid::Text { text, .. } => return ShellLine::Text(text),
        ShellSaid::Done { result } => return ShellLine::Done(result),
        ShellSaid::Unanswered { line, begun, why } => {
            let what = if begun {
                "incomplete response to"
            } else {
                "no response to"
            };
            let why = match why {
                None => "",
                Some(Unanswered::TimedOut) => " (timed out)",
                Some(Unanswered::Restarted) => " (device restarted)",
                Some(Unanswered::LinkLost) => " (link lost)",
                Some(Unanswered::TooMany) => " (too many in flight)",
            };
            format!("{what} `{line}`{why}")
        }
        ShellSaid::Hole { expected, got } => {
            format!("response chunk dropped (expected #{expected}, got #{got}); output truncated")
        }
        ShellSaid::Endless { line } => {
            let most = MAX_RESPONSE_BYTES / 1024;
            format!("response to `{line}` exceeded {most} KiB; truncated")
        }
    })
}

/// The port failed (the link let go of it, and is opened again when that is due).
fn drop_link(app: &mut App) {
    app.link.close();
    app.session.link_lost();
}

pub(crate) fn run(port: &str, reset: bool) -> Result<()> {
    // The FIRST open is fatal (same contract as the streaming commands): a bad `--device`
    // (typo, EBUSY, EACCES) must exit 1 with the real OS error, not silently spin in the
    // reconnect loop behind an empty screen. Open BEFORE ratatui grabs the terminal so
    // the error prints normally. `--reset` is consumed here, on the initial attach; the
    // reconnect path never re-resets (a flaky link mustn't become a reboot loop).
    let link = Link::open(port, reset, READ_TIMEOUT)?;
    let mut app = App::new(link, History::load());
    if reset {
        app.session.restarted(Instant::now());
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

fn run_loop(terminal: &mut DefaultTerminal, mut app: App) -> Result<()> {
    while !app.quit {
        ensure_connected(&mut app);
        if app.notice.as_ref().is_some_and(Notice::over) {
            app.notice = None;
        }
        terminal.draw(|f| draw::ui(f, &mut app))?;
        app.tick += 1;

        let wait = if app.session.is_waiting() {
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
        app.session.expire(Instant::now());
        app.hear();
    }
    Ok(())
}

fn ensure_connected(app: &mut App) {
    if app.link.is_up() || !app.link.retry_in().is_zero() {
        return;
    }
    // Unlike the fatal first open in `run`, a later failure isn't fatal (we keep retrying), but the
    // header shows *why* (EBUSY, EACCES, …) next to the reconnect indicator instead of a bare
    // "reconnecting…".
    match app.link.reopen() {
        Reopen::Up { moved } => {
            app.last_open_error = None;
            app.session.link_up(moved.then(|| app.link.port()));
        }
        Reopen::Absent => app.last_open_error = Some("the board is not plugged in".into()),
        Reopen::Failed(e) => app.last_open_error = Some(sanitize_line(&e.to_string()).into_owned()),
    }
}

/// Reads per loop turn at most (a device streaming nonstop must not starve the keyboard).
const DRAIN_READS: usize = 16;

/// Take everything the port holds (up to [`DRAIN_READS`] reads), so a multi-frame answer shows
/// in one turn instead of one read per turn.
fn drain_serial(app: &mut App) {
    let mut buf = [0u8; 512];
    for _ in 0..DRAIN_READS {
        if !app.link.is_up() {
            return;
        }
        // `read_some` folds the idle read timeout and a signal-interrupted poll (a terminal
        // resize delivers SIGWINCH) into "nothing yet"; only a real port failure drops the link.
        match read_some(&mut app.link, &mut buf) {
            Ok(0) => return,
            Ok(n) => app.session.bytes(&buf[..n], Instant::now()),
            Err(_) => return drop_link(app),
        }
    }
}

/// The answer to Tab. One that comes after more was typed is about a line that is gone.
fn apply_completion(app: &mut App, found: Completions) {
    if !found.is_for(&app.prompt.line, app.prompt.cursor) {
        return;
    }
    let start = found.kept.len();
    match &found.items[..] {
        [] => app.say(Tone::Info, "Nothing completes this"),
        [one] => {
            app.prompt.replace(start, &format!("{}{}", one.text, one.then));
            if found.again {
                send_complete(app);
            }
        }
        _ => {
            if !found.common.is_empty() {
                app.prompt.replace(start, &found.common);
            }
            app.completions = Some(Offer {
                start,
                items: found.items,
                more: found.more,
                picked: None,
            });
        }
    }
}

/// Put entry `i` of the open list into the line.
fn pick_completion(app: &mut App, i: usize) {
    if let Some(list) = &mut app.completions {
        list.picked = Some(i);
        app.prompt.replace(list.start, &list.items[i].text);
    }
}

fn send_complete(app: &mut App) {
    let (line, cursor) = (&app.prompt.line, app.prompt.cursor);
    let asked = (app.session).complete(line, cursor, Instant::now(), |frame| write(&mut app.link, frame));
    if asked.is_err() {
        if !app.link.is_up() {
            drop_link(app);
        }
        app.say(Tone::Warn, "The board is not connected");
    }
}

fn write(link: &mut Link, frame: &[u8]) -> std::io::Result<()> {
    link.write_all(frame)?;
    link.flush()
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
    // Only what went out changes the screen (the echo, the history, the cleared line): a line that is
    // too long or meets a dropped link stays for the user to edit or retry, and the notice says why.
    let sent = (app.session).command(&line, Instant::now(), |frame| write(&mut app.link, frame));
    match sent {
        Ok(()) => {
            app.hear();
            app.shell.go_live();
            app.prompt.sent(&line);
        }
        Err(NotSent::TooLong) => {
            let why = format!("The line is too long: {MAX_LINE} bytes at most");
            app.say(Tone::Bad, why);
        }
        Err(NotSent::Link) => {
            drop_link(app);
            app.say(Tone::Bad, "Not sent: the board is not connected");
        }
    }
}

/// Pulse the board's reset line, as `tower reset` does. A Core Module r1's USB goes away with it
/// and the loop reconnects.
fn restart(app: &mut App) {
    if !app.link.is_up() {
        return app.say(Tone::Warn, "The board is not connected");
    }
    if app.link.reset().is_err() {
        return drop_link(app);
    }
    app.session.restarted(Instant::now());
}
