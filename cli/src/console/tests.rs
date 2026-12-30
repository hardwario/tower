//! The console without a terminal or a board: its state driven by frames and by keys, its screens
//! drawn into ratatui's test backend.

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use tower_protocol::msg::Candidate;

use super::draw::ui;
use super::keys::{on_key, on_mouse, on_paste};
use super::*;

/// An app without a board, and with a clock that stands.
fn test_app() -> App {
    let mut app = App::new("/dev/mock".to_string(), History::in_memory(Vec::new()));
    app.clock = || "12:34:56.789".into();
    app
}

/// A freshly sent in-flight command `cmd_id` (its line is `/c<cmd_id>`).
fn pending(cmd_id: u16) -> PendingCmd {
    PendingCmd::new(cmd_id, format!("/c{cmd_id}"), Instant::now())
}

/// A completion asked for at `at`, for an empty line.
fn asked(req_id: u16, at: Instant) -> PendingReq {
    PendingReq {
        req_id,
        line: String::new(),
        cursor: 0,
        sent: at,
        idle_since: at,
        again: false,
    }
}

/// The deframed inner bytes of a well-formed boot `Hello`.
fn hello_inner() -> Vec<u8> {
    let payload = postcard::to_allocvec(&Hello {
        firmware_name: "app",
        firmware_version: "test",
        session_id: 2,
    })
    .unwrap();
    valid_inner(MsgType::Hello, 0, &payload)
}

/// The console schema tag of a device built from another checkout.
const FOREIGN: u16 = tower_protocol::CONSOLE_TAG ^ 0x0100;

/// A deframed inner frame carrying schema `tag`, CRC intact, with a caller-supplied raw
/// payload: `tag` = ours makes `decode_frame` succeed and exercises the postcard parse (e.g.
/// an empty payload for a `Log` fails to parse → a payload error, not a frame error); another
/// tag is what a device built from another checkout puts on the wire (`SchemaMismatch`).
fn tagged_inner(tag: u16, mt: MsgType, seq: u16, payload: &[u8]) -> Vec<u8> {
    let mut inner = vec![mt as u8];
    inner.extend_from_slice(&tag.to_le_bytes());
    inner.extend_from_slice(&seq.to_le_bytes());
    inner.extend_from_slice(payload);
    let crc = tower_protocol::crc::crc32_ieee(&inner);
    inner.extend_from_slice(&crc.to_le_bytes());
    inner
}

/// [`tagged_inner`] with our tag.
fn valid_inner(mt: MsgType, seq: u16, payload: &[u8]) -> Vec<u8> {
    tagged_inner(tower_protocol::CONSOLE_TAG, mt, seq, payload)
}

/// The boot `Hello` of a device built from another checkout (it still names the firmware).
fn foreign_hello_inner() -> Vec<u8> {
    let payload = postcard::to_allocvec(&Hello {
        firmware_name: "app",
        firmware_version: "v0.0.9",
        session_id: 3,
    })
    .unwrap();
    tagged_inner(FOREIGN, MsgType::Hello, 0, &payload)
}

/// The deframed inner bytes of a well-formed `Log` frame at sequence `seq`.
fn log_inner(seq: u16) -> Vec<u8> {
    let mut buf = [0u8; tower_protocol::MAX_WIRE];
    let n = encode_frame(
        MsgType::Log,
        seq,
        &Log {
            level: Level::Info,
            uptime_us: 0,
            module: "t",
            message: "m",
        },
        &mut buf,
    )
    .unwrap();
    let mut dec = FrameDecoder::new();
    let mut inner = Vec::new();
    for &b in &buf[..n] {
        if let Some(f) = dec.push(b) {
            inner = f.to_vec();
        }
    }
    inner
}

fn render_sized(app: &mut App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| ui(f, app)).unwrap();
    let cells = terminal.backend().buffer().content().to_vec();
    cells
        .chunks(usize::from(w))
        .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
        .collect::<Vec<_>>()
        .join("\n")
}

fn render(app: &mut App) -> String {
    render_sized(app, 120, 36)
}

/// A key pressed by somebody who has read what is on the screen.
fn press(app: &mut App, code: KeyCode) {
    app.seen.read_at_once(app.modal.as_ref());
    on_key(app, code, KeyModifiers::NONE);
}

fn type_in(app: &mut App, text: &str) {
    for c in text.chars() {
        press(app, KeyCode::Char(c));
    }
}

/// What the shell pane holds, as text: `> ` before a command sent, `! ` before what went wrong.
fn scrollback(app: &App) -> Vec<String> {
    let text = |line: &ShellLine| match line {
        ShellLine::Sent(s) => format!("> {s}"),
        ShellLine::Text(s) => s.clone(),
        ShellLine::Trouble(s) => format!("! {s}"),
        ShellLine::Done(r) => format!("result {r}"),
    };
    app.shell.iter().map(text).collect()
}

fn record(level: Level, module: &str, message: &str) -> LogLine {
    LogLine::Record {
        uptime_us: 1_250_000,
        level,
        module: module.into(),
        message: message.into(),
    }
}

// ---- the link: what frames do ----

fn resp_frame(cmd_id: u16, chunk: u16, last: bool, text: &str) -> Vec<u8> {
    let mut buf = [0u8; tower_protocol::MAX_WIRE];
    let n = encode_frame(
        MsgType::ShellResponse,
        0,
        &ShellResponse {
            cmd_id,
            result: 0,
            chunk,
            last,
            text,
        },
        &mut buf,
    )
    .unwrap();
    // decode_frame in handle_frame wants the *inner* bytes; feed via a decoder to deframe.
    let mut dec = FrameDecoder::new();
    let mut inner = Vec::new();
    for &b in &buf[..n] {
        if let Some(f) = dec.push(b) {
            inner = f.to_vec();
        }
    }
    inner
}

#[test]
fn handle_frame_ignores_wrong_cmd_id() {
    let mut app = test_app();
    app.pending.push_back(pending(5));
    // A response for a different command must not populate this one (C18).
    handle_frame(&mut app, &resp_frame(9, 0, true, "stale"));
    assert!(app.shell.is_empty());
    assert!(!app.pending.is_empty(), "the real command is still awaited");
}

#[test]
fn handle_frame_reassembles_matching_cmd_id() {
    let mut app = test_app();
    app.pending.push_back(pending(5));
    handle_frame(&mut app, &resp_frame(5, 0, false, "line one\n"));
    // Chunks stream in as they arrive: line one is visible BEFORE `last`.
    assert_eq!(scrollback(&app), ["line one"]);
    handle_frame(&mut app, &resp_frame(5, 1, true, "line two"));
    assert_eq!(scrollback(&app), ["line one", "line two"]);
    assert!(app.pending.is_empty()); // cleared on `last`
}

#[test]
fn slow_response_lands_under_the_newer_echo() {
    // SSH flow: cmd A is sent, then cmd B is typed before A's response arrives. A's
    // (and then B's) lines land in arrival order right above the prompt; nothing
    // blocks, nothing is dropped.
    let mut app = test_app();
    app.pending.push_back(pending(1));
    app.push_shell(ShellLine::Sent("first".into()));
    app.push_shell(ShellLine::Sent("second".into())); // typed before A answered
    app.pending.push_back(pending(2));
    handle_frame(&mut app, &resp_frame(1, 0, true, "answer A"));
    handle_frame(&mut app, &resp_frame(2, 0, true, "answer B"));
    assert_eq!(scrollback(&app), ["> first", "> second", "answer A", "answer B"]);
    assert!(app.pending.is_empty());
}

#[test]
fn partial_chunk_line_is_continued_in_place() {
    let mut app = test_app();
    app.pending.push_back(pending(3));
    handle_frame(&mut app, &resp_frame(3, 0, false, "hello "));
    assert_eq!(scrollback(&app), ["hello "]);
    handle_frame(&mut app, &resp_frame(3, 1, true, "world"));
    assert_eq!(scrollback(&app), ["hello world"]);
}

#[test]
fn handle_frame_flags_chunk_gap() {
    let mut app = test_app();
    app.pending.push_back(pending(2));
    handle_frame(&mut app, &resp_frame(2, 0, false, "a"));
    handle_frame(&mut app, &resp_frame(2, 2, true, "c")); // chunk 1 missing → gap (C19)
    assert!(scrollback(&app)[1].contains("chunk dropped"));
}

// ---- pending queue: one lost answer must not mute the shell (CLI-1) ----

#[test]
fn answer_for_a_later_command_closes_the_stale_one() {
    // cmd 1's answer never arrives (lost command / CRC-dropped frame). cmd 2's answer used
    // to be dropped because only the FRONT entry could match; the shell went mute for
    // good. Now cmd 2 is answered and cmd 1 is closed with a visible marker.
    let mut app = test_app();
    app.pending.push_back(pending(1));
    app.pending.push_back(pending(2));
    handle_frame(&mut app, &resp_frame(2, 0, true, "answer B"));
    assert_eq!(scrollback(&app), vec!["! no response to `/c1`", "answer B"]);
    assert!(app.pending.is_empty());
    // And the shell keeps working afterwards.
    app.pending.push_back(pending(3));
    handle_frame(&mut app, &resp_frame(3, 0, true, "answer C"));
    assert_eq!(scrollback(&app).last().unwrap(), "answer C");
}

#[test]
fn stale_command_with_lost_last_chunk_is_marked_incomplete() {
    let mut app = test_app();
    app.pending.push_back(pending(1));
    app.pending.push_back(pending(2));
    handle_frame(&mut app, &resp_frame(1, 0, false, "half a li")); // `last` never comes
    handle_frame(&mut app, &resp_frame(2, 0, true, "next"));
    assert_eq!(
        scrollback(&app),
        vec!["half a li", "! incomplete response to `/c1`", "next"]
    );
    assert!(!app.resp_partial);
}

#[test]
fn idle_commands_time_out_with_a_marker() {
    let mut app = test_app();
    app.pending.push_back(pending(1));
    let sent = app.pending[0].idle_since;
    expire_pending(&mut app, sent + PENDING_IDLE / 2);
    assert_eq!(app.pending.len(), 1, "still within its idle budget");
    expire_pending(&mut app, sent + PENDING_IDLE);
    assert!(app.pending.is_empty());
    assert_eq!(scrollback(&app), vec!["! no response to `/c1` (timed out)"]);
}

#[test]
fn activity_restarts_every_waiters_idle_clock() {
    // cmd 2 waits behind a long-running cmd 1; while cmd 1 keeps streaming, cmd 2 must not
    // be written off: the device can't answer it before cmd 1 finishes.
    let mut app = test_app();
    app.pending.push_back(pending(1));
    app.pending.push_back(pending(2));
    let sent = app.pending[1].idle_since;
    std::thread::sleep(Duration::from_millis(5));
    handle_frame(&mut app, &resp_frame(1, 0, false, "still working\n"));
    expire_pending(&mut app, sent + PENDING_IDLE);
    assert_eq!(app.pending.len(), 2, "streaming activity keeps the queue alive");
}

#[test]
fn hello_closes_commands_from_the_previous_session() {
    let mut app = test_app();
    let mut old = pending(1);
    old.sent -= Duration::from_secs(1); // well before the device rebooted
    app.pending.push_back(old);
    app.pending.push_back(pending(2)); // typed in the very instant of the Hello
    handle_frame(&mut app, &hello_inner());
    assert_eq!(
        scrollback(&app),
        vec!["! no response to `/c1` (device restarted)"]
    );
    assert_eq!(
        app.pending.len(),
        1,
        "a command inside the Hello race may be answered"
    );
    handle_frame(&mut app, &resp_frame(2, 0, true, "ok"));
    assert!(app.pending.is_empty());
}

#[test]
fn lost_link_closes_everything_in_flight() {
    let mut app = test_app();
    app.pending.push_back(pending(1));
    app.pending_req = Some(asked(4, Instant::now()));
    drop_link(&mut app);
    assert!(app.pending.is_empty() && app.pending_req.is_none());
    assert_eq!(scrollback(&app), vec!["! no response to `/c1` (link lost)"]);
}

#[test]
fn endless_response_is_capped() {
    // A device streaming one response forever (no `last`, no newline) must not grow the
    // open partial line (or anything else) without bound.
    let mut app = test_app();
    let mut p = pending(1);
    p.received = MAX_RESPONSE_BYTES - 1;
    app.pending.push_back(p);
    handle_frame(&mut app, &resp_frame(1, 0, false, "xx"));
    assert!(app.pending.is_empty());
    assert!(!app.resp_partial);
    assert_eq!(
        scrollback(&app),
        vec!["! response to `/c1` exceeded 256 KiB; truncated"]
    );
    handle_frame(&mut app, &resp_frame(1, 1, false, "more")); // the rest is ignored
    assert_eq!(scrollback(&app).len(), 1);
}

// ---- handle_frame: decode-failure surfacing + seq gaps + payload errors ----

#[test]
fn handle_frame_surfaces_a_device_from_another_checkout() {
    // Frames carrying another schema tag are counted (not silently dropped) and never
    // interpreted; the first one shouts a red line naming the tags and the remedy, the
    // device's Hello names its firmware (a second red line, once), the header shows the
    // tags, and a Hello with our tag (the device reflashed from this checkout) ends it.
    let mut app = test_app();
    handle_frame(&mut app, &tagged_inner(FOREIGN, MsgType::Dropped, 0, &[1]));
    assert_eq!(app.decode_failures, 1);
    assert!(app.warned_mismatch);
    let red = |app: &App| {
        app.logs
            .iter()
            .filter_map(|(_, l)| match l {
                LogLine::Note(Tone::Bad, text) if text.contains("SCHEMA MISMATCH") => Some(text.clone()),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let first = red(&app);
    assert_eq!(first.len(), 1, "the first foreign frame pushes a red line");
    assert!(first[0].contains(&format!("{FOREIGN:#06x}")), "{}", first[0]);
    assert!(
        first[0].contains("rebuild both from the same checkout"),
        "{}",
        first[0]
    );
    handle_frame(&mut app, &foreign_hello_inner());
    let named = red(&app);
    assert_eq!(named.len(), 2, "the Hello names the firmware, once");
    assert!(named[1].contains("app v0.0.9"), "{}", named[1]);
    handle_frame(&mut app, &foreign_hello_inner());
    handle_frame(&mut app, &tagged_inner(FOREIGN, MsgType::Log, 1, &[]));
    assert_eq!(red(&app).len(), 2, "no spam after that");
    assert_eq!(app.decode_failures, 4);
    let text = render_sized(&mut app, 160, 24);
    assert!(text.contains(&format!("schema {FOREIGN:#06x}")), "{text}");

    handle_frame(&mut app, &hello_inner());
    assert!(app.mismatch.is_none() && !app.warned_mismatch);
    handle_frame(&mut app, &log_inner(1));
    let newest = app.logs.iter().next_back().map(|(_, l)| l.clone());
    assert!(
        matches!(newest, Some(LogLine::Record { .. })),
        "a matching device is shown again"
    );
}

#[test]
fn handle_frame_reports_a_framing_difference_once() {
    // Every frame failing its CRC: one red line at the threshold, not one per frame.
    let mut app = test_app();
    let mut corrupt = log_inner(0);
    let last = corrupt.len() - 1;
    corrupt[last] ^= 0x01;
    for _ in 0..(FramingWatch::THRESHOLD * 2) {
        handle_frame(&mut app, &corrupt);
    }
    let said = |l: &&(String, LogLine)| matches!(&l.1, LogLine::Note(Tone::Bad, t) if t.contains("every frame fails its CRC"));
    let lines = app.logs.iter().filter(said).count();
    assert_eq!(lines, 1);
    assert!(
        !app.warned_mismatch,
        "a framing difference is not a schema mismatch"
    );
    let text = render_sized(&mut app, 160, 24);
    assert!(text.contains("(framing?)"), "{text}");
}

#[test]
fn handle_frame_counts_seq_gaps() {
    let mut app = test_app();
    handle_frame(&mut app, &log_inner(10));
    handle_frame(&mut app, &log_inner(11)); // contiguous: no gap
    handle_frame(&mut app, &log_inner(20)); // jump: one gap
    assert_eq!(app.seq_gaps, 1);
    assert_eq!(app.last_seq, Some(20));
}

#[test]
fn handle_frame_rebaselines_seq_on_hello() {
    // A Hello re-baselines seq tracking, so a fresh session at seq 0 after an earlier
    // stream isn't reported as a spurious gap.
    let mut app = test_app();
    handle_frame(&mut app, &log_inner(100));
    handle_frame(&mut app, &valid_inner(MsgType::Hello, 0, &[])); // empty Hello payload
    // The empty-payload Hello counts as a payload error, but the seq re-baseline still ran.
    assert_eq!(app.seq_gaps, 0);
    assert_eq!(app.last_seq, Some(0));
}

#[test]
fn handle_frame_counts_payload_errors() {
    // A frame that decodes at the frame layer (CRC + tag ok) but whose payload isn't a
    // valid Log is counted, not silently dropped.
    let mut app = test_app();
    handle_frame(&mut app, &valid_inner(MsgType::Log, 0, &[]));
    assert_eq!(app.payload_errors, 1);
    assert_eq!(app.decode_failures, 0);
}

/// A serial port that is merely there: `App::connected` asks only whether one is held, and
/// the snapshots show the connected screen. It never yields a byte.
struct IdlePort;

impl std::io::Read for IdlePort {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        Err(std::io::ErrorKind::TimedOut.into())
    }
}

impl Write for IdlePort {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl serialport::SerialPort for IdlePort {
    fn name(&self) -> Option<String> {
        None
    }
    fn baud_rate(&self) -> serialport::Result<u32> {
        Ok(115_200)
    }
    fn data_bits(&self) -> serialport::Result<serialport::DataBits> {
        Ok(serialport::DataBits::Eight)
    }
    fn flow_control(&self) -> serialport::Result<serialport::FlowControl> {
        Ok(serialport::FlowControl::None)
    }
    fn parity(&self) -> serialport::Result<serialport::Parity> {
        Ok(serialport::Parity::None)
    }
    fn stop_bits(&self) -> serialport::Result<serialport::StopBits> {
        Ok(serialport::StopBits::One)
    }
    fn timeout(&self) -> Duration {
        Duration::ZERO
    }
    fn set_baud_rate(&mut self, _: u32) -> serialport::Result<()> {
        Ok(())
    }
    fn set_data_bits(&mut self, _: serialport::DataBits) -> serialport::Result<()> {
        Ok(())
    }
    fn set_flow_control(&mut self, _: serialport::FlowControl) -> serialport::Result<()> {
        Ok(())
    }
    fn set_parity(&mut self, _: serialport::Parity) -> serialport::Result<()> {
        Ok(())
    }
    fn set_stop_bits(&mut self, _: serialport::StopBits) -> serialport::Result<()> {
        Ok(())
    }
    fn set_timeout(&mut self, _: Duration) -> serialport::Result<()> {
        Ok(())
    }
    fn write_request_to_send(&mut self, _: bool) -> serialport::Result<()> {
        Ok(())
    }
    fn write_data_terminal_ready(&mut self, _: bool) -> serialport::Result<()> {
        Ok(())
    }
    fn read_clear_to_send(&mut self) -> serialport::Result<bool> {
        Ok(false)
    }
    fn read_data_set_ready(&mut self) -> serialport::Result<bool> {
        Ok(false)
    }
    fn read_ring_indicator(&mut self) -> serialport::Result<bool> {
        Ok(false)
    }
    fn read_carrier_detect(&mut self) -> serialport::Result<bool> {
        Ok(false)
    }
    fn bytes_to_read(&self) -> serialport::Result<u32> {
        Ok(0)
    }
    fn bytes_to_write(&self) -> serialport::Result<u32> {
        Ok(0)
    }
    fn clear(&self, _: serialport::ClearBuffer) -> serialport::Result<()> {
        Ok(())
    }
    fn try_clone(&self) -> serialport::Result<Box<dyn serialport::SerialPort>> {
        Ok(Box::new(IdlePort))
    }
    fn set_break(&self) -> serialport::Result<()> {
        Ok(())
    }
    fn clear_break(&self) -> serialport::Result<()> {
        Ok(())
    }
}

// ---- the link, as the screen tells it ----

/// The board names its firmware when it starts: the header shows it, the logs get a line between
/// the two sessions. The same session announced again (a cable plugged in) changes nothing.
#[test]
fn a_start_names_the_firmware() {
    let mut app = test_app();
    app.boot_wait = Some(Instant::now());
    assert!(render(&mut app).contains("starting"));
    handle_frame(&mut app, &hello_inner());
    handle_frame(&mut app, &hello_inner());
    assert!(app.boot_wait.is_none());
    let text = render(&mut app);
    assert!(text.lines().next().unwrap().contains("app test"), "{text}");
    assert_eq!(app.logs.iter().count(), 1);
    assert!(text.contains("app test started, session 2"), "{text}");
    app.boot_wait = Instant::now().checked_sub(BOOT_LIMIT);
    assert!(render(&mut app).contains("silent for 8 s"));

    // A board that was running already did not start because somebody looked.
    let mut app = test_app();
    handle_frame(&mut app, &hello_inner());
    let text = render(&mut app);
    assert!(
        text.contains("Connected to app test, session 2") && !text.contains("started"),
        "{text}"
    );
}

#[test]
fn the_header_tells_what_is_wrong() {
    let mut app = test_app();
    app.last_open_error = Some("Device or resource busy".into());
    let text = render(&mut app);
    assert!(
        text.contains("mock reconnecting") && text.contains("Device or resource busy"),
        "{text}"
    );
    app.sp = Some(tower_host::port::Console(Box::new(IdlePort)));
    app.decode_failures = 37;
    app.mismatch = Some(Mismatch {
        tag: 0x1234,
        device: None,
    });
    app.seq_gaps = 1;
    app.payload_errors = 2;
    let text = render(&mut app);
    assert!(
        text.contains("schema 0x1234") && text.contains("37 bad frames, 1 gap, 2 unreadable"),
        "{text}"
    );
    assert!(!text.contains("reconnecting"), "{text}");
}

/// Text the app prints becomes a line each, and nothing in it reaches the terminal as a command.
#[test]
fn printed_text_is_split_into_lines() {
    let mut app = test_app();
    let payload = postcard::to_allocvec(&Print {
        text: "one\r\ntwo \x1b[31m\r\n",
    })
    .unwrap();
    handle_frame(&mut app, &valid_inner(MsgType::Print, 0, &payload));
    let lines: Vec<LogLine> = app.logs.iter().map(|(_, l)| l.clone()).collect();
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert_eq!(lines[0], LogLine::Print("one".into()));
    assert!(matches!(&lines[1], LogLine::Print(t) if t.starts_with("two") && !t.contains('\x1b')));
}

// ---- the shell ----

/// With no connection the send fails: the typed line stays, nothing is echoed or waited for, and
/// a notice says why.
#[test]
fn a_command_that_cannot_be_sent_stays_in_the_line() {
    let mut app = test_app();
    type_in(&mut app, "system radio");
    press(&mut app, KeyCode::Enter);
    assert_eq!(app.prompt.line, "system radio");
    assert!(app.pending.is_empty() && app.shell.is_empty());
    assert_eq!(app.cmd_id, 1);
    assert!(render(&mut app).contains("Not sent: the board is not connected"));
}

/// A command goes out, is echoed and kept for Up; its answer ends with what it printed, or with
/// "done" when it printed nothing, or with the name of what went wrong.
#[test]
fn a_command_and_its_ends() {
    let mut app = test_app();
    app.sp = Some(tower_host::port::Console(Box::new(IdlePort)));
    for (line, text, result) in [("led on", "", 0), ("version", "1.2.0", 0), ("nonsense", "", 1)] {
        type_in(&mut app, line);
        press(&mut app, KeyCode::Enter);
        let id = app.pending.back().expect("sent").cmd_id;
        let answer = postcard::to_allocvec(&ShellResponse {
            cmd_id: id,
            result,
            chunk: 0,
            last: true,
            text,
        });
        handle_frame(
            &mut app,
            &valid_inner(MsgType::ShellResponse, id, &answer.unwrap()),
        );
    }
    let said = [
        "> led on",
        "result 0",
        "> version",
        "1.2.0",
        "> nonsense",
        "result 1",
    ];
    assert_eq!(scrollback(&app), said);
    let text = render(&mut app);
    assert!(
        text.contains("✓ done") && text.contains("✖ result 1: not found"),
        "{text}"
    );
    press(&mut app, KeyCode::Up);
    assert_eq!(app.prompt.line, "nonsense");
}

fn completions(token_start: u16, prefix: &str, cands: &[(&str, CandidateKind)]) -> ShellCompletions<'static> {
    // Leak the strings so the returned struct is 'static for the test (small, one-shot).
    let mut v: heapless::Vec<Candidate<'static>, 16> = heapless::Vec::new();
    for (t, k) in cands {
        v.push(Candidate {
            text: Box::leak(t.to_string().into_boxed_str()),
            kind: *k,
        })
        .unwrap();
    }
    ShellCompletions {
        req_id: 1,
        token_start,
        common_prefix: Box::leak(prefix.to_string().into_boxed_str()),
        candidates: v,
        more: false,
    }
}

/// `token_start` comes from the device: one inside a character, or past the cursor, is ignored.
#[test]
fn a_nonsensical_completion_is_ignored() {
    for (line, cursor, start) in [("π", 2, 1), ("ab", 1, 2)] {
        let mut app = test_app();
        (app.prompt.line, app.prompt.cursor) = (line.into(), cursor);
        apply_completion(
            &mut app,
            &completions(start, "", &[("system", CandidateKind::Command)]),
            false,
        );
        assert_eq!(app.prompt.line, line);
    }
}

#[test]
fn a_single_completion_is_put_in_with_what_follows_it() {
    for (kind, want) in [
        (CandidateKind::Menu, "system "),
        (CandidateKind::Arg, "system="),
        (CandidateKind::Value, "system"),
    ] {
        let mut app = test_app();
        type_in(&mut app, "sys");
        apply_completion(&mut app, &completions(0, "system", &[("system", kind)]), false);
        assert_eq!((app.prompt.line.as_str(), app.prompt.cursor), (want, want.len()));
    }
}

/// Several completions open a list: Tab and Shift-Tab put its entries into the line in turn, a
/// letter goes on with the line, Esc closes it, a click picks one.
#[test]
fn several_completions_are_a_list_tab_walks_through() {
    let kinds = [("radio", CandidateKind::Menu), ("reboot", CandidateKind::Command)];
    let mut app = test_app();
    app.sp = Some(tower_host::port::Console(Box::new(IdlePort)));
    type_in(&mut app, "system r");
    apply_completion(&mut app, &completions(7, "r", &kinds), false);
    let text = render(&mut app);
    assert!(text.contains(" radio ") && text.contains(" reboot "), "{text}");
    assert_eq!(app.prompt.line, "system r");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.prompt.line, "system radio");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.prompt.line, "system reboot");
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::BackTab);
    assert_eq!(app.prompt.line, "system reboot", "round and back");
    press(&mut app, KeyCode::Char(' '));
    assert!(app.completions.is_none());
    assert_eq!(app.prompt.line, "system reboot ");

    apply_completion(&mut app, &completions(14, "", &kinds), false);
    press(&mut app, KeyCode::Esc);
    assert!(app.completions.is_none() && app.focus == Pane::Shell);

    apply_completion(&mut app, &completions(14, "", &kinds), false);
    render(&mut app);
    let (place, _) = app.places.completions[1];
    click(&mut app, place.x + 1, place.y);
    assert_eq!(app.prompt.line, "system reboot reboot");
    assert!(app.completions.is_none());
}

/// An answer to a Tab that comes after more was typed is about a line that is gone.
#[test]
fn a_late_completion_does_not_touch_the_line() {
    let mut app = test_app();
    app.sp = Some(tower_host::port::Console(Box::new(IdlePort)));
    type_in(&mut app, "sy");
    press(&mut app, KeyCode::Tab);
    type_in(&mut app, "s");
    let answer =
        postcard::to_allocvec(&completions(0, "system", &[("system", CandidateKind::Menu)])).unwrap();
    handle_frame(&mut app, &valid_inner(MsgType::ShellCompletions, 0, &answer));
    assert_eq!(app.prompt.line, "sys");
    press(&mut app, KeyCode::Tab);
    let mut fresh = completions(0, "system", &[("system", CandidateKind::Menu)]);
    fresh.req_id = 2;
    let answer = postcard::to_allocvec(&fresh).unwrap();
    handle_frame(&mut app, &valid_inner(MsgType::ShellCompletions, 1, &answer));
    assert_eq!(app.prompt.line, "system ");
}

// ---- the panes and the keys ----

fn click(app: &mut App, column: u16, row: u16) {
    let kind = MouseEventKind::Down(MouseButton::Left);
    let modifiers = KeyModifiers::NONE;
    on_mouse(
        app,
        MouseEvent {
            kind,
            column,
            row,
            modifiers,
        },
    );
}

/// In the shell the letters are text; Esc leaves it for the pane from before, where they are
/// commands, and gives it back.
#[test]
fn letters_are_text_in_the_shell_and_commands_elsewhere() {
    let mut app = test_app();
    type_in(&mut app, "q?z1");
    assert_eq!(app.prompt.line, "q?z1");
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.focus, Pane::Logs);
    press(&mut app, KeyCode::Char('2'));
    assert_eq!(app.focus, Pane::Events);
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.focus, Pane::Shell);
    press(&mut app, KeyCode::BackTab);
    assert_eq!(app.focus, Pane::Events, "the one it came from");
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.focus, Pane::Shell);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('z'));
    assert!(app.zoom);
    press(&mut app, KeyCode::Char('?'));
    assert_eq!(app.modal, Some(Modal::Help));
    assert!(render(&mut app).contains("Restart") || render(&mut app).contains("restart the board"));
    press(&mut app, KeyCode::Char('q')); // closes the help, does not quit
    assert!(app.modal.is_none() && !app.quit);
    press(&mut app, KeyCode::Char('q'));
    assert!(app.quit);
}

#[test]
fn f10_quits_from_anywhere() {
    for modal in [None, Some(Modal::Restart)] {
        let mut app = test_app();
        app.modal = modal;
        press(&mut app, KeyCode::F(10));
        assert!(app.quit);
    }
}

/// Ctrl-C ends what is at hand first: the dialog, the search, the line; then the program.
#[test]
fn ctrl_c_ends_one_thing_at_a_time() {
    let mut app = test_app();
    let interrupt = |app: &mut App| on_key(app, KeyCode::Char('c'), KeyModifiers::CONTROL);
    app.modal = Some(Modal::Restart);
    interrupt(&mut app);
    assert!(app.modal.is_none());
    app.set_focus(Pane::Logs);
    press(&mut app, KeyCode::Char('/'));
    type_in(&mut app, "net");
    interrupt(&mut app);
    assert!(!app.finding && app.filter.text.is_empty());
    app.set_focus(Pane::Shell);
    type_in(&mut app, "hel");
    interrupt(&mut app);
    assert_eq!((app.quit, app.prompt.line.as_str()), (false, ""));
    // The list that Tab opens on an empty line.
    app.completions = Some(offered());
    interrupt(&mut app);
    assert!(!app.quit && app.completions.is_none());
    interrupt(&mut app);
    assert!(app.quit);
}

/// Tab pressed twice before the board answered: the first one finishes the word, the second asks
/// what may follow it.
#[test]
fn a_second_tab_is_not_lost() {
    let mut app = test_app();
    app.sp = Some(tower_host::port::Console(Box::new(IdlePort)));
    type_in(&mut app, "sys");
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Tab);
    let first = app.pending_req.take().unwrap();
    assert!(first.again);
    let system = [("system", CandidateKind::Menu)];
    apply_completion(&mut app, &completions(0, "system", &system), first.again);
    assert_eq!(app.prompt.line, "system ");
    let second = app.pending_req.as_ref().unwrap();
    assert_eq!((second.line.as_str(), second.again), ("system ", false));
    assert_ne!(second.req_id, first.req_id);
}

/// Restarting is asked about; Esc does not, Enter does and the header counts.
#[test]
fn restarting_asks_first() {
    let mut app = test_app();
    app.sp = Some(tower_host::port::Console(Box::new(IdlePort)));
    press(&mut app, KeyCode::F(4));
    assert!(render(&mut app).contains("Its settings and its pairing stay"));
    press(&mut app, KeyCode::Esc);
    assert!(app.boot_wait.is_none() && app.modal.is_none());
    press(&mut app, KeyCode::F(4));
    press(&mut app, KeyCode::Enter);
    assert!(app.boot_wait.is_some() && app.connected());
}

/// A word typed ahead, or without looking, opens the dialog; its Enter does not answer it.
#[test]
fn a_word_does_not_restart_the_board() {
    let mut app = test_app();
    app.sp = Some(tower_host::port::Console(Box::new(IdlePort)));
    app.set_focus(Pane::Logs);
    for look in [false, true] {
        for c in "reboot".chars() {
            on_key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
            if look {
                app.seen.read_at_once(app.modal.as_ref()); // slowly, on a screen that is drawn
            }
        }
        on_key(&mut app, KeyCode::Char('x'), KeyModifiers::NONE);
        on_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert_eq!(app.modal, Some(Modal::Restart));
        assert!(app.boot_wait.is_none(), "{look}");
        press(&mut app, KeyCode::Esc);
    }
}

/// F5 and F7 work from the shell without taking the focus from the line: what follows is still
/// the line's.
#[test]
fn a_function_key_does_not_end_the_typing() {
    let mut app = test_app();
    app.set_focus(Pane::Events);
    app.set_focus(Pane::Shell);
    type_in(&mut app, "sys");
    press(&mut app, KeyCode::F(5));
    assert!(app.events.held() && app.notice.as_ref().unwrap().text == "The events hold still");
    press(&mut app, KeyCode::F(7));
    type_in(&mut app, "tem reboot");
    assert_eq!(
        (app.focus, app.prompt.line.as_str()),
        (Pane::Shell, "system reboot")
    );
    assert!(app.modal.is_none() && app.mouse);
    assert_eq!(app.feed, Pane::Logs, "a small screen shows what it is about");
    assert_eq!(app.notice.as_ref().unwrap().text, "The logs show without debug");
}

/// A click on another pane ends the search: what is typed next goes where the cursor is.
#[test]
fn a_click_ends_the_search() {
    let mut app = test_app();
    app.set_focus(Pane::Logs);
    press(&mut app, KeyCode::Char('f'));
    type_in(&mut app, "net");
    render(&mut app);
    let (shell, _) = *app.places.panes.iter().find(|(_, p)| *p == Pane::Shell).unwrap();
    click(&mut app, shell.x + 3, shell.y + 3);
    type_in(&mut app, "led");
    assert_eq!(
        (app.prompt.line.as_str(), app.filter.text.as_str()),
        ("led", "net")
    );
}

/// A paste is a line, never keys: its line ends run nothing, its letters press nothing.
#[test]
fn a_paste_goes_into_a_line() {
    let mut app = test_app();
    app.set_focus(Pane::Logs);
    on_paste(&mut app, "  led\tblink\r\rreboot\r");
    assert_eq!((app.focus, app.prompt.line.as_str()), (Pane::Shell, "led blink"));
    assert!(app.modal.is_none() && app.pending.is_empty());
    assert!(app.notice.as_ref().unwrap().text.contains("first line"));
    app.set_focus(Pane::Logs);
    press(&mut app, KeyCode::Char('/'));
    on_paste(&mut app, "rejoin");
    assert_eq!(app.filter.text, "rejoin");
    app.modal = Some(Modal::Restart);
    on_paste(&mut app, "y");
    assert_eq!(app.modal, Some(Modal::Restart));
}

/// A Tab the board does not answer is told, and the loop goes back to its slow pace; a board that
/// is still at work has its time again with every line it sends.
#[test]
fn a_completion_without_an_answer_ends() {
    let mut app = test_app();
    let long_ago = Instant::now() - PENDING_IDLE;
    app.pending_req = Some(asked(1, long_ago));
    app.pending.push_back(pending(1));
    handle_frame(&mut app, &resp_frame(1, 0, false, "still "));
    expire_pending(&mut app, Instant::now());
    assert!(app.pending_req.is_some());
    app.pending_req = Some(asked(1, long_ago));
    expire_pending(&mut app, Instant::now());
    assert!(app.pending_req.is_none());
    assert_eq!(app.notice.as_ref().unwrap().text, "The board does not answer");
    // A restarted board has forgotten the question.
    app.pending_req = Some(asked(2, long_ago));
    handle_frame(&mut app, &hello_inner());
    assert!(app.pending_req.is_none());
}

/// The help is higher than a classic terminal: it scrolls, by the keys and the wheel.
#[test]
fn the_whole_help_can_be_read() {
    let mut app = test_app();
    press(&mut app, KeyCode::F(1));
    let top = render_sized(&mut app, 80, 24);
    assert!(top.contains("Everywhere") && top.contains("More"), "{top}");
    assert!(!top.contains("back to the shell"));
    let mut seen = top;
    for _ in 0..4 {
        press(&mut app, KeyCode::PageDown);
        seen.push_str(&render_sized(&mut app, 80, 24));
    }
    for (group, keys) in super::draw::KEYS {
        assert!(seen.contains(group), "{group}");
        assert!(keys.iter().all(|(_, what)| seen.contains(what)), "{group}");
    }
    let up = MouseEvent {
        kind: MouseEventKind::ScrollUp,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    (0..9).for_each(|_| on_mouse(&mut app, up));
    assert!(render_sized(&mut app, 80, 24).contains("Everywhere"));
    press(&mut app, KeyCode::Enter);
    assert!(app.modal.is_none());
}

/// No size of the terminal and no text breaks the drawing: a wide character in a pane one column
/// wide did.
#[test]
fn every_size_is_drawn() {
    let texts = [
        "温度温度温",
        "e\u{301}e\u{301}\u{301}",
        "\u{1b}]52;c;aGk=\u{7}",
        "a\tb, 温",
        "",
    ];
    for (w, h) in (1..14).flat_map(|w| (1..12).map(move |h| (w, h))) {
        for pane in Pane::ALL {
            for modal in [None, Some(Modal::Help), Some(Modal::Restart)] {
                let mut app = test_app();
                app.set_focus(pane);
                app.zoom = w % 2 == 0;
                app.finding = h % 2 == 0;
                app.modal = modal;
                app.completions = Some(offered());
                app.say(Tone::Bad, texts[0]);
                for text in texts {
                    app.push_shell(ShellLine::Text(text.into()));
                    app.push_log(LogLine::Print(text.into()));
                    let event = EventLine {
                        name: text.into(),
                        fields: Vec::new(),
                    };
                    app.events.push((text.into(), event), true);
                }
                render_sized(&mut app, w, h);
            }
        }
    }
}

/// Holding stops the view, not the capture: the newest line comes into sight when it is let go.
#[test]
fn holding_keeps_the_view_while_lines_arrive() {
    let mut app = test_app();
    for i in 0..50 {
        app.push_log(record(Level::Info, "app", &format!("before {i}")));
    }
    press(&mut app, KeyCode::F(5));
    app.push_log(record(Level::Info, "app", "after"));
    let text = render(&mut app);
    assert!(
        text.contains("before 49") && !text.contains("after") && text.contains("1 newer"),
        "{text}"
    );
    press(&mut app, KeyCode::F(5));
    assert!(render(&mut app).contains("after"));
}

/// The level and the text narrow what is shown, never what is kept; what the console itself says
/// about the link stays in sight.
#[test]
fn the_logs_are_filtered_by_level_and_text() {
    let mut app = test_app();
    app.push_log(LogLine::Note(Tone::Warn, "3 records lost".into()));
    app.push_log(record(Level::Debug, "net", "counter at 7"));
    app.push_log(record(Level::Info, "net", "joined"));
    app.push_log(LogLine::Print("plain text".into()));
    app.push_log(record(Level::Warn, "radio", "duty budget"));
    app.push_log(record(Level::Error, "kv", "store full"));
    let all = [
        "records lost",
        "counter at 7",
        "joined",
        "plain text",
        "duty budget",
        "store full",
    ];
    let seen = |app: &mut App| {
        let text = render(app);
        all.iter().map(|w| u8::from(text.contains(w))).collect::<Vec<_>>()
    };
    press(&mut app, KeyCode::Esc);
    assert_eq!(seen(&mut app), [1, 1, 1, 1, 1, 1]);
    press(&mut app, KeyCode::Char('l'));
    assert_eq!(seen(&mut app), [1, 0, 1, 1, 1, 1]);
    press(&mut app, KeyCode::Char('l'));
    assert_eq!(seen(&mut app), [1, 0, 0, 0, 1, 1]);
    assert!(render(&mut app).contains("only warnings and errors"));
    press(&mut app, KeyCode::Char('l'));
    assert_eq!(seen(&mut app), [1, 0, 0, 0, 0, 1]);
    press(&mut app, KeyCode::Char('l'));
    assert_eq!(app.logs.iter().count(), 6);

    press(&mut app, KeyCode::Char('/'));
    type_in(&mut app, "NET");
    assert_eq!(seen(&mut app), [1, 1, 1, 0, 0, 0]);
    press(&mut app, KeyCode::Backspace);
    press(&mut app, KeyCode::Enter); // kept, and the letters are commands again
    assert!(render(&mut app).contains("only with \"NE\""));
    press(&mut app, KeyCode::Char('2'));
    assert_eq!(app.focus, Pane::Events);
    press(&mut app, KeyCode::Esc);
    assert_eq!(seen(&mut app), [1, 1, 1, 1, 1, 1], "Esc takes the search back");
    assert_eq!(app.focus, Pane::Events);
    // That the board started is a line like the others to the search, but has no severity.
    app.push_log(LogLine::Note(Tone::Info, "app started".into()));
    app.set_focus(Pane::Logs);
    type_in(&mut app, "/zzz");
    let text = render(&mut app);
    assert!(
        !text.contains("app started") && text.contains("records lost"),
        "{text}"
    );
    press(&mut app, KeyCode::Esc);
    (0..3).for_each(|_| press(&mut app, KeyCode::Char('l')));
    assert!(render(&mut app).contains("app started"));
}

#[test]
fn tiny_terminals_do_not_panic() {
    for (w, h) in [(1, 1), (10, 3), (20, 5), (40, 10), (100, 8), (300, 90)] {
        for pane in Pane::ALL {
            let mut app = session();
            app.set_focus(pane);
            app.completions = Some(offered());
            app.say(
                Tone::Bad,
                "a notice that is longer than most of these screens are wide",
            );
            render_sized(&mut app, w, h);
            app.modal = Some(Modal::Help);
            render_sized(&mut app, w, h);
        }
    }
}

#[test]
fn clearing_is_for_the_pane_and_shift_for_all() {
    let mut app = test_app();
    let fill = |app: &mut App| {
        app.push_log(record(Level::Info, "app", "x"));
        let event = EventLine {
            name: "e".into(),
            fields: Vec::new(),
        };
        app.events.push((String::new(), event), true);
        app.push_shell(ShellLine::Text("r".into()));
    };
    let empty = |app: &App| [app.logs.is_empty(), app.events.is_empty(), app.shell.is_empty()];
    fill(&mut app);
    press(&mut app, KeyCode::F(8));
    assert_eq!(empty(&app), [false, false, true]);
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('c'));
    assert_eq!(empty(&app), [true, false, true]);
    fill(&mut app);
    on_key(&mut app, KeyCode::F(8), KeyModifiers::SHIFT);
    assert_eq!(empty(&app), [true, true, true]);
}

/// A click presses a key of the bar and goes to a pane or a tab; the wheel scrolls what is under
/// the pointer, whatever has the focus.
#[test]
fn the_mouse() {
    let mut app = test_app();
    for i in 0..100 {
        app.push_log(record(Level::Info, "app", &format!("line {i}")));
    }
    render_sized(&mut app, 80, 24);
    let (events_tab, _) = *app.places.panes.iter().find(|(_, p)| *p == Pane::Events).unwrap();
    let kind = MouseEventKind::ScrollUp;
    let wheel = MouseEvent {
        kind,
        column: 5,
        row: 5,
        modifiers: KeyModifiers::NONE,
    };
    on_mouse(&mut app, wheel);
    assert!(!app.logs.live() && app.focus == Pane::Shell);
    click(&mut app, events_tab.x + 2, events_tab.y);
    assert_eq!(app.focus, Pane::Events);
    let text = render_sized(&mut app, 80, 24);
    let bar = text.lines().last().unwrap();
    let help = bar.chars().position(|c| c == '?').unwrap() as u16;
    click(&mut app, help, 23);
    assert_eq!(app.modal, Some(Modal::Help));
    press(&mut app, KeyCode::Esc);
    click(&mut app, 10, 20);
    assert_eq!(app.focus, Pane::Shell);
}

// ---- the frames (`crate::snapshot`: the screen and its styles) ----
//
// Whole frames of a canned session, compared with the `.snap` files in `snapshots/`. They hold
// the layouts that broke before without a test noticing: a long `export` response cut off instead
// of wrapped, pane text flush against the borders, chips unreadable when lit. A frame that
// changes fails its test and leaves a `.snap.new` beside the old one to compare
// (`crate::snapshot` says how to accept it).

/// A classic terminal, a roomy window, a cramped split.
const SIZES: [(u16, u16); 3] = [(80, 24), (120, 36), (60, 16)];

fn check(name: &str, app: &mut App, sizes: &[(u16, u16)]) {
    for &(w, h) in sizes {
        let frame = crate::snapshot::shoot(w, h, |f| ui(f, app));
        insta::assert_snapshot!(format!("console_{name}_{w}x{h}"), frame);
    }
}

/// A connected session with something in every pane: events, a log line of every severity (one of
/// them long), free text, and a shell dialog that ends with an `export` whose lines are wider than
/// any pane, and a command being typed.
fn session() -> App {
    let mut app = test_app();
    app.port_name = "/dev/cu.usbserial-2130".into();
    app.sp = Some(tower_host::port::Console(Box::new(IdlePort)));
    app.device = Some(("radio_climate v1.2.0".into(), 7));
    app.push_log(LogLine::Note(
        Tone::Info,
        "radio_climate v1.2.0 started, session 7".into(),
    ));
    for (uptime_us, level, module, message) in [
        (4_000, Level::Info, "app", "climate module found, 4 sensors"),
        (120_400, Level::Debug, "net", "tx counter resumed at 2049"),
        (
            1_250_000,
            Level::Info,
            "net",
            "joined 0x4ebb5a77, channel 3, -61 dBm",
        ),
        (
            62_250_000,
            Level::Warn,
            "radio",
            "duty budget at 80 %, the heartbeat waits until the window has moved on",
        ),
        (63_500_000, Level::Error, "kv", "store full, compacting"),
        (63_750_000, Level::Trace, "button", "edge 1"),
    ] {
        app.push_log(LogLine::Record {
            uptime_us,
            level,
            module: module.into(),
            message: message.into(),
        });
    }
    app.push_log(LogLine::Print("printed by the app".into()));
    for (at, name, fields) in [
        (
            "12:33:21.300",
            "boot",
            vec![("reason", "power-on"), ("session", "7")],
        ),
        ("12:33:24.120", "button", vec![("event", "click"), ("count", "3")]),
        ("12:34:09.870", "temperature", vec![("value", "21.50")]),
        ("12:34:15.004", "button", vec![("event", "hold"), ("count", "4")]),
    ] {
        let fields = fields
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        app.events.push(
            (
                at.into(),
                EventLine {
                    name: name.into(),
                    fields,
                },
            ),
            true,
        );
    }
    let text = |s: &str| ShellLine::Text(s.into());
    for line in [
        ShellLine::Sent("system settings print".into()),
        text("heartbeat = 900"),
        text("report-period = 60"),
        text("band = eu868"),
        ShellLine::Sent("led on".into()),
        ShellLine::Done(0),
        ShellLine::Sent("nonsense".into()),
        ShellLine::Done(1),
        ShellLine::Sent("export".into()),
        text(
            "system settings set heartbeat=900 report-period=60 report-delta=0.50 led=on \
             hold-time=1000 accel=medium click-timeout=500",
        ),
        text("radio settings set band=eu868 channel=0"),
    ] {
        app.push_shell(line);
    }
    app.prompt.line = "system settings set report-period=30".to_string();
    app.prompt.cursor = app.prompt.line.len();
    app
}

/// What the device offers after `system `.
fn offered() -> Completions {
    let items = [
        ("info", CandidateKind::Menu),
        ("resource", CandidateKind::Menu),
        ("settings", CandidateKind::Menu),
        ("eeprom", CandidateKind::Menu),
        ("stack", CandidateKind::Menu),
        ("reboot", CandidateKind::Command),
        ("identity", CandidateKind::Command),
    ];
    Completions {
        start: 7,
        items: items.iter().map(|(s, k)| ((*s).to_string(), *k)).collect(),
        more: false,
        picked: Some(2),
    }
}

#[test]
fn snapshot_session() {
    check("session", &mut session(), &SIZES);
}

/// The list Tab opened, over the output, the picked entry in the line.
#[test]
fn snapshot_completions() {
    let mut app = session();
    app.prompt.line = "system settings".into();
    app.prompt.cursor = 15;
    app.completions = Some(offered());
    check("completions", &mut app, &SIZES[..2]);
}

/// The logs over the whole body, held, filtered, with the search being typed.
#[test]
fn snapshot_logs() {
    let mut app = session();
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('z'));
    press(&mut app, KeyCode::Char('l'));
    press(&mut app, KeyCode::Char(' '));
    check("logs_held", &mut app, &SIZES);
    press(&mut app, KeyCode::Char('f'));
    type_in(&mut app, "net");
    check("logs_find", &mut app, &SIZES[..1]);
}

/// No board: why, in the header; the panes say what they are for.
#[test]
fn snapshot_reconnecting() {
    let mut app = test_app();
    app.last_open_error = Some("Permission denied".into());
    app.decode_failures = 37;
    app.seq_gaps = 1;
    check("reconnecting", &mut app, &SIZES);
}

#[test]
fn snapshot_dialogs() {
    let mut app = session();
    app.modal = Some(Modal::Help);
    check("help", &mut app, &SIZES[..2]);
    app.modal = Some(Modal::Restart);
    check("restart", &mut app, &SIZES[..1]);
}

/// The pictures of the documentation (`crate::snapshot::picture`).
#[test]
fn pictures() {
    let mut app = session();
    app.prompt.line = "system settings".into();
    app.prompt.cursor = 15;
    app.completions = Some(offered());
    crate::snapshot::picture("console", (132, 36), |f| ui(f, &mut app));
}
