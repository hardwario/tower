//! A board's console as a session: what each of its frames says, which commands still wait for their
//! answer, what Tab found. There is no port in here, no clock and no screen: a front end brings the
//! bytes and the time, writes what it is handed, and shows what [`Session::take`] gives it. `tower
//! console` and the Console page of TOWER Playground are the two, so both read a board alike; what
//! is said is typed ([`Said`]), and each front end has its own words for it.
//!
//! Everything a board sends is untrusted: its texts come out of here safe for a terminal
//! ([`crate::term`]).

use std::collections::VecDeque;
use std::io;
use std::time::{Duration, Instant};

use serde::Serialize;
use tower_protocol::msg::{
    CandidateKind, Hello, Level, ShellCommand, ShellComplete, ShellCompletions, ShellResponse, ShellResult,
};
use tower_protocol::{FrameDecoder, MAX_WIRE, Msg, MsgType, decode_frame, decode_msg, encode_frame};

use crate::session::{FramingWatch, MAX_RESPONSE_BYTES, Mismatch, REPLY_WAIT, completion_start};
use crate::term::{device_text, sanitize_line};

/// A boot `Hello` orphans the commands sent to the *previous* device session, but a command
/// typed in the same instant may already have reached the new one: the Hello is read up to a
/// drain tick (+ UART transit) after the device emitted it. Only commands older than this when
/// the Hello is processed are written off; younger ones wait for their answer (or the timeout).
const HELLO_RACE: Duration = Duration::from_millis(250);

/// How many commands may wait for their answer at once.
const IN_FLIGHT: usize = 8;

/// One thing the console has to show, in the order it happened.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Said {
    Log(LogSaid),
    Event(EventSaid),
    Shell(ShellSaid),
    Tab(TabSaid),
}

/// A line for the log.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LogSaid {
    Record {
        uptime_us: u64,
        level: Level,
        module: String,
        message: String,
    },
    /// A line the app prints by itself.
    Print { text: String },
    /// The first `Hello` heard: what the console is connected to.
    Connected { firmware: String, session: u32 },
    /// The board started (again): a line between two sessions.
    Started { firmware: String, session: u32 },
    /// The board came back on another port.
    Moved { port: String },
    /// The board logs faster than the cable carries: so many records are missing here.
    Lost { records: u32 },
    /// The board's firmware was built from another checkout; none of its frames is interpreted. Said
    /// once, and once more when its `Hello` names it.
    Mismatch { device: Option<String>, tag: u16 },
    /// Every frame fails its CRC ([`FramingWatch`]). Said once.
    Framing,
}

/// An event: its name and its fields.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename = "event")]
pub struct EventSaid {
    pub name: String,
    pub fields: Vec<(String, String)>,
}

/// A line of the shell.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ShellSaid {
    /// The command, as it was sent.
    Sent { line: String },
    /// What the board answers. `joined`: a piece of the line before it, which the board sent in two
    /// chunks.
    Text { text: String, joined: bool },
    /// The command ended. What it printed tells that it worked, so a success is said only of a
    /// command that printed nothing.
    Done { result: ShellResult },
    /// A command that will not be answered (any more), and why. A command dropped silently is exactly
    /// how the shell used to look dead.
    Unanswered {
        line: String,
        /// Some of its answer came.
        begun: bool,
        why: Option<Unanswered>,
    },
    /// A part of the answer was lost on the cable.
    Hole { expected: u16, got: u16 },
    /// The answer went over [`MAX_RESPONSE_BYTES`] and is cut off.
    Endless { line: String },
}

/// Why a command stays without an answer; no reason is a later command's answer that came first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unanswered {
    TimedOut,
    Restarted,
    LinkLost,
    TooMany,
}

/// The end of a [`Session::complete`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TabSaid {
    Found(Completions),
    /// The board does not answer.
    NoAnswer,
}

/// What may follow in a line. The answer is about the line it was asked for: a front end whose line
/// changed since leaves it ([`Completions::is_for`]).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Completions {
    /// The line up to the cursor, as it was asked.
    pub asked: String,
    /// The part of it that stays: what is offered goes behind it.
    pub kept: String,
    /// What all of them begin with.
    pub common: String,
    pub items: Vec<Candidate>,
    /// The board had more than fit in one answer.
    pub more: bool,
    /// Tab was pressed twice, and the first press only finished a word: the second one asks what may
    /// follow it.
    pub again: bool,
    #[serde(skip)]
    line: String,
}

impl Completions {
    /// Whether this is the answer for `line` with the cursor at byte `cursor`.
    pub fn is_for(&self, line: &str, cursor: usize) -> bool {
        self.line == line && self.asked.len() == cursor
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Candidate {
    pub text: String,
    /// What follows it in the line once it is complete.
    pub then: &'static str,
    pub kind: CandidateKind,
}

/// What follows a completed word.
fn then(kind: CandidateKind) -> &'static str {
    match kind {
        CandidateKind::Menu | CandidateKind::Command => " ",
        CandidateKind::Arg => "=",
        CandidateKind::Value => "",
    }
}

/// The firmware a board runs, and the number of its start.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Firmware {
    /// Its name and version: `radio_climate v1.2.0`.
    pub name: String,
    pub session: u32,
}

/// How the board and its link are, for a header.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Health {
    /// From its last `Hello`; `None` until one is heard (a board that was running already does not say
    /// it again).
    pub firmware: Option<Firmware>,
    /// The board's frames carry another schema tag (it was built from another checkout): the tag and,
    /// once its `Hello` was seen, its firmware. Cleared by a `Hello` with our tag.
    pub mismatch: Option<Mismatch>,
    /// Frames the codec refused to decode (`SchemaMismatch`/`BadCrc`/`BadType`/...). A burst of
    /// these on a live link is the classic stale-peer symptom: shown, not swallowed.
    pub bad_frames: u64,
    /// `seq` discontinuities: frames that went missing.
    pub gaps: u64,
    /// Frames that decoded at the frame layer but whose postcard payload failed to parse.
    pub unreadable: u64,
    /// Every frame fails its CRC: a framing difference the tags cannot see.
    pub framing: bool,
    /// When the board was restarted from here, until its first `Hello`. A slow boot (a fallback EEPROM
    /// compaction can hold the chip ~5 s; docs/firmware/storage.md) reads as progress with it, not as a
    /// dead screen; past [`BOOT_LIMIT`] it is a warning.
    pub starting: Option<Instant>,
}

/// The worst boot that is waited for before saying that no `Hello` came.
pub const BOOT_LIMIT: Duration = Duration::from_secs(8);

/// Why a line was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotSent {
    /// It does not fit in one frame ([`crate::session::MAX_LINE`]).
    TooLong,
    /// The write failed: the link is down.
    Link,
}

/// One in-flight shell command awaiting its (possibly multi-chunk) response.
struct Command {
    cmd_id: u16,
    /// As sent, named in the marker if the command is abandoned.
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
    /// command are progressing too). [`REPLY_WAIT`] past this, the command is written off.
    idle_since: Instant,
}

/// The completion asked for.
struct Tab {
    req_id: u16,
    line: String,
    cursor: usize,
    sent: Instant,
    /// As [`Command::idle_since`]: a board that runs a command answers after it.
    idle_since: Instant,
    again: bool,
}

/// The session: see the module.
#[derive(Default)]
pub struct Session {
    pub health: Health,
    dec: FrameDecoder,
    said: Vec<Said>,
    /// In-flight commands, oldest first. A queue, not a single slot, so a slow response never
    /// blocks typing/sending the next command: its lines simply keep landing in the scrollback
    /// whenever they arrive. Responses match by `cmd_id` ANYWHERE in the queue (see
    /// [`on_response`](Self::on_response)); an entry that will never be answered (superseded by
    /// a later answer, idle past [`REPLY_WAIT`], orphaned by a device restart or a lost link)
    /// is closed with a visible marker instead of silently wedging everything behind it.
    commands: VecDeque<Command>,
    /// The last shell line is an incomplete (no trailing newline yet) piece of the front in-flight
    /// response; the next chunk continues it in place. Any other shell line closes it.
    line_open: bool,
    tab: Option<Tab>,
    framing: FramingWatch,
    /// Whether a schema mismatch was told already (once per mismatch; a Hello with our tag re-arms it).
    told_mismatch: bool,
    /// Last frame `seq` seen (any type), for gap detection; re-baselined on every `Hello`.
    last_seq: Option<u16>,
    last_cmd: u16,
    last_req: u16,
    seq: u16,
}

impl Session {
    pub fn new() -> Session {
        Session::default()
    }

    /// What there is to show since the last call, in order.
    pub fn take(&mut self) -> Vec<Said> {
        std::mem::take(&mut self.said)
    }

    /// Whether an answer is due: a front end that polls the port looks more often then.
    pub fn is_waiting(&self) -> bool {
        self.tab.is_some() || !self.commands.is_empty()
    }

    /// Whether what Tab asked for is still to come.
    pub fn is_completing(&self) -> bool {
        self.tab.is_some()
    }

    /// How long the oldest command has been running.
    pub fn running_for(&self, now: Instant) -> Option<Duration> {
        let oldest = self.commands.front()?;
        Some(now.saturating_duration_since(oldest.sent))
    }

    // ---- what the board sends ----

    /// Bytes from the port.
    pub fn bytes(&mut self, bytes: &[u8], now: Instant) {
        for &b in bytes {
            // Copied out so the decoder's borrow ends before the frame is handled.
            if let Some(frame) = self.dec.push(b).map(<[u8]>::to_vec) {
                self.frame(&frame, now);
            }
        }
    }

    /// One frame, its COBS framing taken off.
    pub fn frame(&mut self, inner: &[u8], now: Instant) {
        // Capture the decode error instead of dropping the frame silently: a wall of these behind a
        // healthy-looking link is exactly the stale-peer symptom that used to show empty panes. Count
        // them and, on the first frame carrying another schema tag, name the device and the tag.
        let decoded = decode_msg(inner);
        if self.framing.observe(&decoded) {
            self.health.framing = true;
            self.log(LogSaid::Framing);
        }
        let (seq, msg) = match decoded {
            Ok(t) => t,
            // The frame is whole and of our schema, its payload does not read: counted apart. It was
            // the next one all the same.
            Err(tower_protocol::Error::Malformed) => {
                self.health.unreadable += 1;
                self.last_seq = decode_frame(inner).ok().map(|(_, seq, _)| seq).or(self.last_seq);
                return;
            }
            Err(e) => {
                self.health.bad_frames += 1;
                if let tower_protocol::Error::SchemaMismatch { got } = e {
                    self.on_mismatch(Mismatch::from_frame(got, inner));
                }
                return;
            }
        };

        // A `Hello` marks a new device session and re-baselines `seq` (the console re-emits `Hello` on
        // every USB plug-in), so a fresh 0 isn't a spurious gap.
        let mut awaited = false;
        if matches!(msg, Msg::Hello(_)) {
            awaited = self.health.starting.take().is_some();
            self.last_seq = None;
            // A new device session: commands sent to the old one died with it (the shell
            // restarted), so close them now instead of letting them sit out the idle timeout.
            // Commands younger than the Hello race window may already belong to the new session.
            while self
                .commands
                .front()
                .is_some_and(|c| now.saturating_duration_since(c.sent) > HELLO_RACE)
            {
                self.abandon(Some(Unanswered::Restarted));
            }
            self.tab
                .take_if(|t| now.saturating_duration_since(t.sent) > HELLO_RACE);
        }
        if let Some(prev) = self.last_seq {
            // Wrapping u16 distance minus one: nonzero means at least one frame went missing.
            if seq.wrapping_sub(prev).wrapping_sub(1) != 0 {
                self.health.gaps += 1;
            }
        }
        self.last_seq = Some(seq);

        match msg {
            // A Hello with our tag: the device runs a firmware from this checkout (again), so any
            // earlier mismatch is over (a later one gets its own warning).
            Msg::Hello(h) => {
                self.health.mismatch = None;
                self.told_mismatch = false;
                self.on_hello(&h, awaited);
            }
            Msg::Log(l) => self.log(LogSaid::Record {
                uptime_us: l.uptime_us,
                level: l.level,
                module: sanitize_line(l.module).into_owned(),
                message: sanitize_line(l.message).into_owned(),
            }),
            Msg::Print(p) => {
                for line in device_text(p.text.trim_end()).lines() {
                    self.log(LogSaid::Print { text: line.into() });
                }
            }
            Msg::Event(e) => {
                let field =
                    |(k, v): &(&str, &str)| (sanitize_line(k).into_owned(), sanitize_line(v).into_owned());
                self.said.push(Said::Event(EventSaid {
                    name: sanitize_line(e.name).into_owned(),
                    fields: e.fields.iter().map(field).collect(),
                }));
            }
            Msg::Dropped(d) => self.log(LogSaid::Lost { records: d.count }),
            Msg::ShellResponse(r) => self.on_response(&r, now),
            Msg::ShellCompletions(c) => self.on_completions(&c),
            _ => {}
        }
    }

    fn on_mismatch(&mut self, seen: Mismatch) {
        // Its Hello cannot be read but for the name, and it is the end of a start all the same.
        if seen.device.is_some() {
            self.health.starting = None;
        }
        // Name the device as soon as its Hello does (the first frame may not be one).
        let known = &mut self.health.mismatch;
        let named_now = seen.device.is_some() && known.as_ref().is_some_and(|m| m.device.is_none());
        Mismatch::note(known, seen);
        if (!self.told_mismatch || named_now)
            && let Some(Mismatch { tag, device }) = known.clone()
        {
            self.told_mismatch = true;
            self.log(LogSaid::Mismatch { device, tag });
        }
    }

    /// The device said what it runs: after a start, and again whenever a host connects. A new session
    /// is a new start, which the log shows as a line between the two. The first one heard tells only
    /// what the console is connected to, unless the board was restarted from here (`awaited`): with
    /// "started" it looked as if connecting did that.
    fn on_hello(&mut self, h: &Hello, awaited: bool) {
        let name = sanitize_line(&format!("{} {}", h.firmware_name, h.firmware_version)).into_owned();
        let session = h.session_id;
        let now = Some(Firmware { name, session });
        if self.health.firmware == now {
            return;
        }
        let before = std::mem::replace(&mut self.health.firmware, now.clone());
        let firmware = now.map(|f| f.name).unwrap_or_default();
        self.log(if awaited || before.is_some() {
            LogSaid::Started { firmware, session }
        } else {
            LogSaid::Connected { firmware, session }
        });
    }

    /// Route one `ShellResponse` chunk to its in-flight command, its text shown as it arrives (no wait
    /// for its end).
    ///
    /// Matched by `cmd_id` ANYWHERE in the queue, not just at the front. The device's shell
    /// serializes, so an answer for entry `i` proves every older entry is finished: its command was
    /// lost on the way in, its last chunk was CRC-dropped, or the device reset mid-command.
    /// Matching only the front let one such stale entry swallow every later response: the shell
    /// went permanently mute. Now the stale ones are closed with a marker and the stream carries
    /// on. An unknown `cmd_id` (a late chunk of an abandoned command) is ignored.
    fn on_response(&mut self, r: &ShellResponse, now: Instant) {
        let Some(idx) = self.commands.iter().position(|c| c.cmd_id == r.cmd_id) else {
            return;
        };
        for _ in 0..idx {
            self.abandon(None);
        }
        // The device is demonstrably working through the queue: restart every waiter's idle clock
        // (the commands behind this one can't be answered before it finishes).
        for c in &mut self.commands {
            c.idle_since = now;
        }
        if let Some(t) = &mut self.tab {
            t.idle_since = now;
        }
        let Some(front) = self.commands.front_mut() else {
            return;
        };
        let expected = front.next_chunk;
        front.next_chunk = r.chunk.wrapping_add(1);
        front.received += r.text.len();
        let endless = front.received > MAX_RESPONSE_BYTES;
        let silent = front.received == 0;
        // A `chunk` gap means a middle chunk was CRC-dropped (the decoder silently discards
        // corrupt frames): flag the truncation in place.
        if r.chunk != expected {
            self.shell(ShellSaid::Hole {
                expected,
                got: r.chunk,
            });
        }
        if endless {
            // A device streaming one response without end: stop showing it (bounded memory: the
            // open partial line can't grow forever either) and let the queue move on. Its
            // remaining chunks match nothing any more and are ignored.
            if let Some(c) = self.commands.pop_front() {
                self.shell(ShellSaid::Endless { line: c.line });
            }
            return;
        }
        self.answer_text(r.text);
        if let Some(result) = r.end {
            self.line_open = false;
            if result != ShellResult::Ok || silent {
                self.shell(ShellSaid::Done { result });
            }
            self.commands.pop_front();
        }
    }

    /// A response chunk's text line by line, continuing the open line in place when the previous chunk
    /// ended mid-line. A trailing piece without a newline stays open for the next chunk to extend.
    fn answer_text(&mut self, text: &str) {
        // A line's end may be cut between two chunks: its CR is the end already.
        let text = device_text(text.strip_suffix('\r').unwrap_or(text));
        let mut pieces = text.split('\n').peekable();
        while let Some(piece) = pieces.next() {
            let ended = pieces.peek().is_some();
            let joined = self.line_open;
            if joined || ended || !piece.is_empty() {
                let text = piece.to_string();
                self.shell(ShellSaid::Text { text, joined });
                self.line_open = !ended;
            }
        }
    }

    fn on_completions(&mut self, c: &ShellCompletions) {
        // An answer to an older question is ignored.
        let Some(tab) = self.tab.take_if(|t| t.req_id == c.req_id) else {
            return;
        };
        // `token_start` is device-supplied: the shared validation (`tower shell` uses it too) keeps
        // it on a char boundary and not past the cursor.
        let Some(start) = completion_start(&tab.line, tab.cursor, c.token_start) else {
            return;
        };
        let items = c.candidates.iter().map(|item| Candidate {
            text: sanitize_line(item.text).into_owned(),
            then: then(item.kind),
            kind: item.kind,
        });
        self.said.push(Said::Tab(TabSaid::Found(Completions {
            asked: tab.line[..tab.cursor].to_string(),
            kept: tab.line[..start].to_string(),
            common: sanitize_line(c.common_prefix).into_owned(),
            items: items.collect(),
            more: c.more,
            again: tab.again,
            line: tab.line,
        })));
    }

    // ---- what the front end does ----

    /// Send one command; `write` takes its frame to the board. A line that was not sent leaves no
    /// trace here, so the front end can keep it for another try.
    pub fn command(
        &mut self,
        line: &str,
        now: Instant,
        write: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> Result<(), NotSent> {
        let cmd_id = self.last_cmd.wrapping_add(1);
        self.send(MsgType::ShellCommand, &ShellCommand { cmd_id, line }, write)?;
        // `cmd_id` deliberately keeps counting across reconnects rather than restarting at 1, so a
        // late answer to an old command can never be mistaken for a new one's.
        self.last_cmd = cmd_id;
        // Queue (don't replace): a slow response must not block the next command. Bounded so a
        // dead device can't grow it without limit; the evicted oldest gets its marker, which
        // lands just above this command's echo.
        if self.commands.len() >= IN_FLIGHT {
            self.abandon(Some(Unanswered::TooMany));
        }
        // The echo closes any in-flight partial line; a late response continues on a fresh line
        // under this echo, in arrival order.
        self.shell(ShellSaid::Sent { line: line.into() });
        self.commands.push_back(Command {
            cmd_id,
            line: line.into(),
            next_chunk: 0,
            received: 0,
            sent: now,
            idle_since: now,
        });
        Ok(())
    }

    /// Ask what may follow in `line` at byte `cursor` (on a character's boundary); the answer is a
    /// [`TabSaid`].
    pub fn complete(
        &mut self,
        line: &str,
        cursor: usize,
        now: Instant,
        write: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> Result<(), NotSent> {
        // Asked already for the line as it stands, and the answer is still to come.
        if let Some(t) = &mut self.tab
            && (t.line.as_str(), t.cursor) == (line, cursor)
        {
            t.again = true;
            return Ok(());
        }
        let req_id = self.last_req.wrapping_add(1);
        let request = ShellComplete {
            req_id,
            line,
            cursor: u16::try_from(cursor).map_err(|_| NotSent::TooLong)?,
        };
        self.send(MsgType::ShellComplete, &request, write)?;
        self.last_req = req_id;
        self.tab = Some(Tab {
            req_id,
            line: line.into(),
            cursor,
            sent: now,
            idle_since: now,
            again: false,
        });
        Ok(())
    }

    fn send<T: Serialize>(
        &mut self,
        mt: MsgType,
        payload: &T,
        mut write: impl FnMut(&[u8]) -> io::Result<()>,
    ) -> Result<(), NotSent> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame(mt, self.seq, payload, &mut buf).map_err(|_| NotSent::TooLong)?;
        self.seq = self.seq.wrapping_add(1);
        write(&buf[..n]).map_err(|_| NotSent::Link)
    }

    /// The board's reset line was pulsed.
    pub fn restarted(&mut self, now: Instant) {
        self.health.starting = Some(now);
    }

    /// The link went down: close every in-flight command and completion, as their remaining frames can
    /// never arrive on a new connection.
    pub fn link_lost(&mut self) {
        while !self.commands.is_empty() {
            self.abandon(Some(Unanswered::LinkLost));
        }
        self.tab = None;
        self.line_open = false;
        self.dec.reset();
    }

    /// The link is up again, on `port` if that is another one than before.
    pub fn link_up(&mut self, moved: Option<&str>) {
        if let Some(port) = moved {
            self.log(LogSaid::Moved { port: port.into() });
        }
        self.dec.reset();
        // What the board said while the link was down did not go missing on the cable.
        self.last_seq = None;
    }

    /// Write off in-flight commands that have gone [`REPLY_WAIT`] with no response activity.
    /// Commands are queued in send order and activity restarts every clock at once, so the queue
    /// stays ordered by `idle_since` and expiry only ever peels from the front.
    pub fn expire(&mut self, now: Instant) {
        let idle = |since: Instant| now.saturating_duration_since(since) >= REPLY_WAIT;
        while self.commands.front().is_some_and(|c| idle(c.idle_since)) {
            self.abandon(Some(Unanswered::TimedOut));
        }
        if self.tab.take_if(|t| idle(t.idle_since)).is_some() {
            self.said.push(Said::Tab(TabSaid::NoAnswer));
        }
    }

    /// Close the oldest in-flight command without (the rest of) its response.
    fn abandon(&mut self, why: Option<Unanswered>) {
        if let Some(c) = self.commands.pop_front() {
            let begun = c.next_chunk != 0;
            self.shell(ShellSaid::Unanswered {
                line: c.line,
                begun,
                why,
            });
        }
    }

    fn log(&mut self, said: LogSaid) {
        self.said.push(Said::Log(said));
    }

    fn shell(&mut self, said: ShellSaid) {
        self.line_open = false;
        self.said.push(Said::Shell(said));
    }
}

#[cfg(test)]
mod tests {
    use tower_protocol::msg::{Candidate as Offered, Dropped, Event, Log, Print};
    use tower_protocol::{CONSOLE_TAG, encode_frame_with_tag};

    use super::*;

    /// The console schema tag of a device built from another checkout.
    const FOREIGN: u16 = CONSOLE_TAG ^ 0x0100;

    /// The inner bytes of a wire frame.
    fn inner(wire: &[u8]) -> Vec<u8> {
        let mut dec = FrameDecoder::new();
        let mut frames = wire.iter().filter_map(|&b| dec.push(b).map(<[u8]>::to_vec));
        frames.next().expect("one frame")
    }

    fn framed<T: Serialize>(tag: u16, mt: MsgType, seq: u16, payload: &T) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame_with_tag(tag, mt, seq, payload, &mut buf).unwrap();
        inner(&buf[..n])
    }

    /// A frame whose payload is these raw bytes, its CRC intact.
    fn raw(tag: u16, mt: MsgType, seq: u16, payload: &[u8]) -> Vec<u8> {
        let mut frame = vec![mt as u8];
        frame.extend_from_slice(&tag.to_le_bytes());
        frame.extend_from_slice(&seq.to_le_bytes());
        frame.extend_from_slice(payload);
        let crc = tower_protocol::crc::crc32_ieee(&frame);
        frame.extend_from_slice(&crc.to_le_bytes());
        frame
    }

    fn hello(tag: u16, session_id: u32) -> Vec<u8> {
        let hello = Hello {
            firmware_name: "app",
            firmware_version: "v1",
            session_id,
        };
        framed(tag, MsgType::Hello, 0, &hello)
    }

    fn log(seq: u16) -> Vec<u8> {
        let log = Log {
            level: Level::Info,
            uptime_us: 5,
            module: "t",
            message: "m",
        };
        framed(CONSOLE_TAG, MsgType::Log, seq, &log)
    }

    /// A session in which commands 1 to `n` (`c1`, `c2`, ...) were sent at `at`, their echoes taken.
    fn sent(n: u16, at: Instant) -> Session {
        let mut s = Session::new();
        for i in 1..=n {
            s.command(&format!("c{i}"), at, |_| Ok(())).unwrap();
        }
        s.take();
        s
    }

    fn answer(s: &mut Session, cmd_id: u16, chunk: u16, end: Option<ShellResult>, text: &str) {
        let response = ShellResponse {
            cmd_id,
            chunk,
            end,
            text,
        };
        s.frame(
            &framed(CONSOLE_TAG, MsgType::ShellResponse, 0, &response),
            Instant::now(),
        );
    }

    /// The shell as a screen shows it: the joined pieces put together.
    fn shell(s: &mut Session) -> Vec<String> {
        let mut lines: Vec<String> = Vec::new();
        for said in s.take() {
            match said {
                Said::Shell(ShellSaid::Text { text, joined: true }) => {
                    lines.last_mut().unwrap().push_str(&text)
                }
                Said::Shell(ShellSaid::Text { text, .. }) => lines.push(text),
                Said::Shell(ShellSaid::Sent { line }) => lines.push(format!("> {line}")),
                Said::Shell(ShellSaid::Done { result }) => lines.push(format!("= {result}")),
                Said::Shell(ShellSaid::Unanswered { line, begun, why }) => {
                    lines.push(format!("! {line} {begun} {why:?}"));
                }
                Said::Shell(other) => lines.push(format!("! {other:?}")),
                _ => {}
            }
        }
        lines
    }

    fn logged(s: &mut Session) -> Vec<LogSaid> {
        let of_log = |said| match said {
            Said::Log(line) => Some(line),
            _ => None,
        };
        s.take().into_iter().filter_map(of_log).collect()
    }

    // ---- the shell ----

    #[test]
    fn an_answer_is_shown_as_it_comes() {
        let mut s = sent(1, Instant::now());
        answer(&mut s, 9, 0, Some(ShellResult::Ok), "another command's");
        assert!(shell(&mut s).is_empty() && s.is_waiting());
        // Line one is visible before the end.
        answer(&mut s, 1, 0, None, "line one\r\nhello ");
        assert_eq!(shell(&mut s), ["line one", "hello "]);
        answer(&mut s, 1, 1, None, "world");
        assert_eq!(
            s.take(),
            [Said::Shell(ShellSaid::Text {
                text: "world".into(),
                joined: true
            })]
        );
        answer(&mut s, 1, 2, Some(ShellResult::Ok), "!\n\nlast");
        let pieces = s.take();
        assert!(matches!(&pieces[0], Said::Shell(ShellSaid::Text { text, joined: true }) if text == "!"));
        assert!(
            matches!(&pieces[1], Said::Shell(ShellSaid::Text { text, joined: false }) if text.is_empty())
        );
        assert!(matches!(&pieces[2], Said::Shell(ShellSaid::Text { text, joined: false }) if text == "last"));
        assert!(!s.is_waiting());
        // A line's end cut in two.
        s.command("c2", Instant::now(), |_| Ok(())).unwrap();
        answer(&mut s, 2, 0, None, "one\r");
        answer(&mut s, 2, 1, Some(ShellResult::Ok), "\ntwo");
        assert_eq!(shell(&mut s), ["> c2", "one", "two"]);
    }

    /// A command that printed says by it that it worked; a silent one is told, and so is a failure.
    #[test]
    fn a_command_ends_with_its_result_where_that_says_something() {
        let mut s = sent(3, Instant::now());
        answer(&mut s, 1, 0, Some(ShellResult::Ok), "1.2.0");
        answer(&mut s, 2, 0, Some(ShellResult::Ok), "");
        answer(&mut s, 3, 0, Some(ShellResult::NotFound), "what?");
        assert_eq!(shell(&mut s), ["1.2.0", "= ok", "what?", "= not found"]);
    }

    /// SSH flow: a command typed before the answer of the one before it came. The answers land in the
    /// order they arrive, and the echo between them closes a line that was open.
    #[test]
    fn a_slow_answer_lands_under_the_newer_echo() {
        let mut s = Session::new();
        let now = Instant::now();
        s.command("first", now, |_| Ok(())).unwrap();
        answer(&mut s, 1, 0, None, "half");
        s.command("second", now, |_| Ok(())).unwrap();
        answer(&mut s, 1, 1, Some(ShellResult::Ok), "other half");
        answer(&mut s, 2, 0, Some(ShellResult::Ok), "B");
        assert_eq!(shell(&mut s), ["> first", "half", "> second", "other half", "B"]);
    }

    #[test]
    fn a_lost_chunk_is_marked() {
        let mut s = sent(1, Instant::now());
        answer(&mut s, 1, 0, None, "a");
        answer(&mut s, 1, 2, Some(ShellResult::Ok), "c");
        assert_eq!(shell(&mut s), ["a", "! Hole { expected: 1, got: 2 }", "c"]);
    }

    /// The answer of command 1 never arrives (lost command / CRC-dropped frame). That of command 2 used
    /// to be dropped because only the FRONT entry could match; the shell went mute for good.
    #[test]
    fn an_answer_closes_the_stale_commands_before_it() {
        let mut s = sent(3, Instant::now());
        answer(&mut s, 2, 0, Some(ShellResult::Ok), "B");
        assert_eq!(shell(&mut s), ["! c1 false None", "B"]);
        answer(&mut s, 3, 0, Some(ShellResult::Ok), "C");
        assert_eq!(shell(&mut s), ["C"]);

        // One whose last chunk was lost.
        let mut s = sent(2, Instant::now());
        answer(&mut s, 1, 0, None, "half a li");
        answer(&mut s, 2, 0, Some(ShellResult::Ok), "next");
        assert_eq!(shell(&mut s), ["half a li", "! c1 true None", "next"]);
    }

    #[test]
    fn a_command_without_an_answer_is_written_off() {
        let at = Instant::now();
        let mut s = sent(1, at);
        s.expire(at + REPLY_WAIT / 2);
        assert!(s.is_waiting(), "still within its time");
        assert_eq!(s.running_for(at + REPLY_WAIT / 2), Some(REPLY_WAIT / 2));
        s.expire(at + REPLY_WAIT);
        assert_eq!(shell(&mut s), ["! c1 false Some(TimedOut)"]);
        assert!(!s.is_waiting() && s.running_for(at).is_none());
    }

    /// While a long command streams, the one behind it must not be written off: the board cannot answer
    /// it before. Nor the Tab, which waits behind both.
    #[test]
    fn activity_keeps_everybody_waiting() {
        let at = Instant::now().checked_sub(REPLY_WAIT).unwrap();
        let mut s = sent(2, at);
        s.complete("sys", 3, at, |_| Ok(())).unwrap();
        answer(&mut s, 1, 0, None, "still working\n");
        s.expire(Instant::now());
        assert!(s.commands.len() == 2 && s.tab.is_some());
        s.expire(Instant::now() + REPLY_WAIT);
        assert!(!s.is_waiting());
        assert_eq!(s.take().last(), Some(&Said::Tab(TabSaid::NoAnswer)));
    }

    /// A start closes what was asked before it; a command of the same instant may have reached the new
    /// session.
    #[test]
    fn a_start_closes_what_the_last_session_was_asked() {
        let now = Instant::now();
        let before = now.checked_sub(Duration::from_secs(1)).unwrap();
        let mut s = sent(1, before);
        s.complete("sys", 3, before, |_| Ok(())).unwrap();
        s.command("now", now, |_| Ok(())).unwrap();
        s.take();
        s.frame(&hello(CONSOLE_TAG, 2), now);
        assert!(s.tab.is_none());
        assert_eq!(shell(&mut s), ["! c1 false Some(Restarted)"]);
        answer(&mut s, 2, 0, Some(ShellResult::Ok), "ok");
        assert_eq!(shell(&mut s), ["ok"]);
    }

    #[test]
    fn a_lost_link_closes_everything_in_flight() {
        let now = Instant::now();
        let mut s = sent(1, now);
        s.complete("", 0, now, |_| Ok(())).unwrap();
        s.link_lost();
        assert!(!s.is_waiting());
        assert_eq!(shell(&mut s), ["! c1 false Some(LinkLost)"]);
        s.link_up(Some("/dev/b"));
        assert_eq!(
            logged(&mut s),
            [LogSaid::Moved {
                port: "/dev/b".into()
            }]
        );
        // The numbers go on: a late answer to the old command is nobody's.
        s.command("new", now, |_| Ok(())).unwrap();
        answer(&mut s, 1, 0, Some(ShellResult::Ok), "late");
        assert_eq!(shell(&mut s), ["> new"]);
    }

    /// A board streaming one answer forever (no end, no newline) must not grow anything without bound.
    #[test]
    fn an_endless_answer_is_cut_off() {
        let mut s = sent(1, Instant::now());
        s.commands[0].received = MAX_RESPONSE_BYTES - 1;
        answer(&mut s, 1, 0, None, "xx");
        assert_eq!(shell(&mut s), ["! Endless { line: \"c1\" }"]);
        answer(&mut s, 1, 1, None, "more");
        assert!(shell(&mut s).is_empty() && !s.is_waiting());
    }

    #[test]
    fn no_more_than_a_few_commands_wait() {
        let mut s = sent(8, Instant::now());
        s.command("c9", Instant::now(), |_| Ok(())).unwrap();
        assert_eq!(s.commands.len(), IN_FLIGHT);
        assert_eq!(shell(&mut s), ["! c1 false Some(TooMany)", "> c9"]);
    }

    /// What was not sent leaves no trace, so the line can be kept and sent again.
    #[test]
    fn a_line_that_was_not_sent_is_not_waited_for() {
        let now = Instant::now();
        let mut s = Session::new();
        // (A small command number leaves room for a few bytes more than every number does.)
        let long = "x".repeat(crate::session::MAX_LINE + 5);
        assert_eq!(s.command(&long, now, |_| Ok(())), Err(NotSent::TooLong));
        let down = |_: &[u8]| Err(io::ErrorKind::NotConnected.into());
        assert_eq!(s.command("led on", now, down), Err(NotSent::Link));
        assert_eq!(s.complete("led", 3, now, down), Err(NotSent::Link));
        assert!(s.take().is_empty() && !s.is_waiting());
    }

    // ---- Tab ----

    fn offers(s: &mut Session, req_id: u16, token_start: u16, common: &str, texts: &[(&str, CandidateKind)]) {
        let mut candidates = heapless::Vec::new();
        for &(text, kind) in texts {
            candidates.push(Offered { text, kind }).unwrap();
        }
        let completions = ShellCompletions {
            req_id,
            token_start,
            common_prefix: common,
            candidates,
            more: false,
        };
        s.frame(
            &framed(CONSOLE_TAG, MsgType::ShellCompletions, 0, &completions),
            Instant::now(),
        );
    }

    fn found(s: &mut Session) -> Option<Completions> {
        s.take().into_iter().find_map(|said| match said {
            Said::Tab(TabSaid::Found(c)) => Some(c),
            _ => None,
        })
    }

    #[test]
    fn a_tab_is_answered_for_the_line_it_was_about() {
        let mut s = Session::new();
        let now = Instant::now();
        // The line goes on behind the cursor.
        s.complete("system r x", 8, now, |_| Ok(())).unwrap();
        s.complete("system r x", 8, now, |_| panic!("asked twice"))
            .unwrap();
        let kinds = [("radio", CandidateKind::Menu), ("reset", CandidateKind::Arg)];
        offers(&mut s, 7, 7, "r", &kinds);
        assert!(found(&mut s).is_none(), "the answer to another question");
        offers(&mut s, 1, 7, "r", &kinds);
        let c = found(&mut s).unwrap();
        assert_eq!((c.asked.as_str(), c.kept.as_str()), ("system r", "system "));
        assert!(c.again && c.is_for("system r x", 8) && !c.is_for("system ra x", 9));
        let items: Vec<_> = c.items.iter().map(|i| format!("{}{}", i.text, i.then)).collect();
        assert_eq!(items, ["radio ", "reset="]);
        assert!(!s.is_waiting());
    }

    /// `token_start` comes from the board: one inside a character, or past the cursor, is ignored.
    #[test]
    fn a_nonsensical_completion_is_ignored() {
        for (line, cursor, start) in [("π", 2, 1), ("ab", 1, 2)] {
            let mut s = Session::new();
            s.complete(line, cursor, Instant::now(), |_| Ok(())).unwrap();
            offers(&mut s, 1, start, "", &[("system", CandidateKind::Command)]);
            assert!(found(&mut s).is_none() && !s.is_waiting());
        }
    }

    // ---- the board and its link ----

    /// The board names its firmware when it starts. The first `Hello` heard tells what is there; one
    /// of another session is a start; the same one announced again (a cable plugged in) is nothing new.
    #[test]
    fn a_start_is_told_apart_from_a_connection() {
        let firmware = || "app v1".to_string();
        let now = Instant::now();
        let mut s = Session::new();
        s.frame(&hello(CONSOLE_TAG, 2), now);
        s.frame(&hello(CONSOLE_TAG, 2), now);
        let connected = LogSaid::Connected {
            firmware: firmware(),
            session: 2,
        };
        assert_eq!(logged(&mut s), [connected]);
        s.frame(&hello(CONSOLE_TAG, 3), now);
        let started = |session| LogSaid::Started {
            firmware: firmware(),
            session,
        };
        assert_eq!(logged(&mut s), [started(3)]);

        let mut s = Session::new();
        s.restarted(now);
        assert!(s.health.starting.is_some());
        s.frame(&hello(CONSOLE_TAG, 4), now);
        assert_eq!(logged(&mut s), [started(4)]);
        assert!(s.health.starting.is_none());
    }

    /// A board from another checkout: told once, once more when its `Hello` names it, never
    /// interpreted, and over with a `Hello` of ours.
    #[test]
    fn a_board_from_another_checkout_is_told_once() {
        let mut s = Session::new();
        let now = Instant::now();
        let foreign = framed(FOREIGN, MsgType::Dropped, 0, &Dropped { count: 1 });
        s.frame(&foreign, now);
        let told = |device| LogSaid::Mismatch { device, tag: FOREIGN };
        assert_eq!(logged(&mut s), [told(None)]);
        s.frame(&hello(FOREIGN, 3), now);
        assert_eq!(logged(&mut s), [told(Some("app v1".into()))]);
        s.frame(&hello(FOREIGN, 3), now);
        s.frame(&foreign, now);
        assert!(logged(&mut s).is_empty(), "no spam after that");
        assert_eq!(s.health.bad_frames, 4);
        assert!(s.health.mismatch.is_some());

        s.frame(&hello(CONSOLE_TAG, 4), now);
        s.frame(&log(1), now);
        assert!(s.health.mismatch.is_none());
        assert_eq!(logged(&mut s).len(), 2, "the start, and the log again");
        s.frame(&foreign, now);
        assert_eq!(logged(&mut s).len(), 1, "another mismatch is told again");

        s.restarted(now);
        s.frame(&foreign, now);
        assert!(s.health.starting.is_some(), "from before the restart, it may be");
        s.frame(&hello(FOREIGN, 5), now);
        assert!(s.health.starting.is_none());
    }

    /// Every frame failing its CRC: told once, and it is not a schema mismatch.
    #[test]
    fn a_framing_difference_is_told_once() {
        let mut s = Session::new();
        let mut corrupt = log(0);
        *corrupt.last_mut().unwrap() ^= 0x01;
        for _ in 0..FramingWatch::THRESHOLD * 2 {
            s.frame(&corrupt, Instant::now());
        }
        assert_eq!(logged(&mut s), [LogSaid::Framing]);
        assert!(s.health.framing && s.health.mismatch.is_none());
    }

    #[test]
    fn missing_and_unreadable_frames_are_counted() {
        let now = Instant::now();
        let mut s = Session::new();
        for seq in [10, 11, 20] {
            s.frame(&log(seq), now);
        }
        assert_eq!(s.health.gaps, 1);
        // A `Hello` starts the count anew, even one that does not read.
        s.frame(&raw(CONSOLE_TAG, MsgType::Hello, 0, &[]), now);
        s.frame(&log(1), now);
        assert_eq!((s.health.gaps, s.health.unreadable), (1, 1));
        assert_eq!(s.health.bad_frames, 0);
    }

    /// Whatever the board sends, nothing in it reaches a terminal as a command.
    #[test]
    fn what_a_board_says_is_safe_to_show() {
        let now = Instant::now();
        let mut s = sent(1, now);
        let text = "one\r\ntwo \x1b[31m\r\n";
        s.frame(&framed(CONSOLE_TAG, MsgType::Print, 0, &Print { text }), now);
        let mut fields = heapless::Vec::new();
        fields.push(("k\x1b[2J", "v\n")).unwrap();
        let event = Event { name: "e", fields };
        s.frame(&framed(CONSOLE_TAG, MsgType::Event, 1, &event), now);
        answer(&mut s, 1, 0, Some(ShellResult::Ok), "\x1b]0;title\x07");
        let said = s.take();
        assert_eq!(said.len(), 4, "{said:?}");
        assert_eq!(said[0], Said::Log(LogSaid::Print { text: "one".into() }));
        assert!(!format!("{said:?}").contains("\\u{1b}"), "{said:?}");
    }

    /// Bytes arrive in any cut.
    #[test]
    fn bytes_become_frames() {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame(MsgType::Dropped, 0, &Dropped { count: 4 }, &mut buf).unwrap();
        let mut s = Session::new();
        let (a, b) = buf[..n].split_at(3);
        s.bytes(a, Instant::now());
        assert!(s.take().is_empty());
        s.bytes(b, Instant::now());
        assert_eq!(logged(&mut s), [LogSaid::Lost { records: 4 }]);
    }

    /// What the app's window gets: one flat object a line, told apart by `kind`.
    #[test]
    fn what_is_said_is_flat_in_json() {
        let json = |said: Said| serde_json::to_value(said).unwrap();
        let record = json(Said::Log(LogSaid::Record {
            uptime_us: 5,
            level: Level::Warn,
            module: "net".into(),
            message: "m".into(),
        }));
        assert_eq!(
            record,
            serde_json::json!({"kind": "record", "uptime_us": 5, "level": "Warn", "module": "net", "message": "m"})
        );
        let event = json(Said::Event(EventSaid {
            name: "button".into(),
            fields: vec![("count".into(), "3".into())],
        }));
        assert_eq!(
            event,
            serde_json::json!({"kind": "event", "name": "button", "fields": [["count", "3"]]})
        );
        let done = json(Said::Shell(ShellSaid::Done {
            result: ShellResult::NotFound,
        }));
        assert_eq!(done, serde_json::json!({"kind": "done", "result": "NotFound"}));
        assert_eq!(
            json(Said::Tab(TabSaid::NoAnswer)),
            serde_json::json!({"kind": "no_answer"})
        );
    }
}
