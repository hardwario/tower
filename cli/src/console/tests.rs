//! The console without a terminal or a board: its state driven by frames and by keys, its screens
//! drawn into ratatui's test backend.

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use tower_host::console::{BOOT_LIMIT, Firmware};
use tower_host::mock::MockPort;
use tower_host::session::REPLY_WAIT;
use tower_protocol::msg::{
    Candidate as Offered, CandidateKind, Hello, ShellCompletions, ShellResponse, ShellResult,
};
use tower_protocol::{CONSOLE_TAG, MsgType};

use super::draw::ui;
use super::keys::{on_key, on_mouse, on_paste};
use super::*;
use crate::random_user::RandomUser;

/// An app without a board, and with a clock that stands.
fn test_app() -> App {
    let mut link = Link::mock("/dev/mock", MockPort::default());
    link.close();
    let mut app = App::new(link, History::in_memory(Vec::new()));
    app.clock = || "12:34:56.789".into();
    app
}

/// One frame of the board, its COBS framing taken off.
fn handle_frame(app: &mut App, inner: &[u8]) {
    app.session.frame(inner, Instant::now());
    app.hear();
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
        ShellLine::Done(r) => format!("result: {r}"),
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

/// The answer to command `cmd_id`, or a piece of it.
fn answer(app: &mut App, cmd_id: u16, chunk: u16, end: Option<ShellResult>, text: &str) {
    let response = ShellResponse {
        cmd_id,
        chunk,
        end,
        text,
    };
    let payload = postcard::to_allocvec(&response).unwrap();
    handle_frame(app, &valid_inner(MsgType::ShellResponse, chunk, &payload));
}

/// A command typed and sent.
fn run(app: &mut App, line: &str) {
    type_in(app, line);
    press(app, KeyCode::Enter);
}

/// A board is there, and says nothing.
fn connect(app: &mut App) {
    app.link = Link::mock(app.link.port(), MockPort::default());
}

// ---- the link, as the screen tells it ----

/// A board being restarted is counted for in the header, and the firmware it names then stands there.
#[test]
fn a_start_names_the_firmware() {
    let mut app = test_app();
    app.session.restarted(Instant::now());
    assert!(render(&mut app).contains("starting"));
    handle_frame(&mut app, &hello_inner());
    let text = render(&mut app);
    assert!(text.lines().next().unwrap().contains("app test"), "{text}");
    assert!(text.contains("app test started, session 2"), "{text}");
    app.session.health.starting = Instant::now().checked_sub(BOOT_LIMIT);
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

/// The tags and the remedy of a board from another checkout, in the log and in the header.
#[test]
fn a_board_from_another_checkout_is_told() {
    let mut app = test_app();
    handle_frame(&mut app, &foreign_hello_inner());
    let told = app.logs.iter().find_map(|(_, l)| match l {
        LogLine::Note(Tone::Bad, text) => Some(text.clone()),
        _ => None,
    });
    let told = told.unwrap();
    for part in [
        "SCHEMA MISMATCH: the device (app v0.0.9) speaks",
        &format!("{FOREIGN:#06x}, this `tower` {CONSOLE_TAG:#06x}"),
        "rebuild both from the same checkout",
    ] {
        assert!(told.contains(part), "{told}");
    }
    let text = render_sized(&mut app, 160, 24);
    assert!(text.contains(&format!("schema {FOREIGN:#06x}")), "{text}");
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
    connect(&mut app);
    let health = &mut app.session.health;
    (health.bad_frames, health.gaps, health.unreadable) = (37, 1, 2);
    health.framing = true;
    let text = render_sized(&mut app, 160, 24);
    assert!(
        text.contains("37 bad frames (framing?), 1 gap, 2 unreadable"),
        "{text}"
    );
    assert!(!text.contains("reconnecting"), "{text}");
}

/// What the session notes, in this screen's words: every line that is no answer says so.
#[test]
fn what_goes_wrong_has_its_words() {
    let why = |begun, why| ShellSaid::Unanswered {
        line: "c".into(),
        begun,
        why,
    };
    for (said, text) in [
        (why(false, None), "no response to `c`"),
        (why(true, None), "incomplete response to `c`"),
        (
            why(false, Some(Unanswered::TimedOut)),
            "no response to `c` (timed out)",
        ),
        (
            why(false, Some(Unanswered::Restarted)),
            "no response to `c` (device restarted)",
        ),
        (
            ShellSaid::Hole { expected: 1, got: 2 },
            "response chunk dropped (expected #1, got #2); output truncated",
        ),
        (
            ShellSaid::Endless { line: "c".into() },
            "response to `c` exceeded 256 KiB; truncated",
        ),
    ] {
        assert_eq!(shell_line(said), ShellLine::Trouble(text.into()));
    }
}

// ---- the shell ----

/// With no connection the send fails: the typed line stays, nothing is echoed or waited for, and
/// a notice says why.
#[test]
fn a_command_that_cannot_be_sent_stays_in_the_line() {
    let mut app = test_app();
    run(&mut app, "system radio");
    assert_eq!(app.prompt.line, "system radio");
    assert!(!app.session.is_waiting() && app.shell.is_empty());
    assert!(render(&mut app).contains("Not sent: the board is not connected"));
}

/// A command goes out, is echoed and kept for Up; its answer ends with what it printed, or with
/// "done" when it printed nothing, or with the name of what went wrong.
#[test]
fn a_command_and_its_ends() {
    let mut app = test_app();
    connect(&mut app);
    for (id, line, text, result) in [
        (1, "led on", "", ShellResult::Ok),
        (2, "version", "1.2.0", ShellResult::Ok),
        (3, "nonsense", "", ShellResult::NotFound),
    ] {
        run(&mut app, line);
        answer(&mut app, id, 0, Some(result), text);
    }
    let said = [
        "> led on",
        "result: ok",
        "> version",
        "1.2.0",
        "> nonsense",
        "result: not found",
    ];
    assert_eq!(scrollback(&app), said);
    let text = render(&mut app);
    assert!(text.contains("✓ done") && text.contains("✖ not found"), "{text}");
    press(&mut app, KeyCode::Up);
    assert_eq!(app.prompt.line, "nonsense");
}

/// The board offers these for the Tab before, its `req_id`th.
fn offers(app: &mut App, req_id: u16, token_start: u16, common: &str, texts: &[(&str, CandidateKind)]) {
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
    let payload = postcard::to_allocvec(&completions).unwrap();
    handle_frame(app, &valid_inner(MsgType::ShellCompletions, req_id, &payload));
}

#[test]
fn a_single_completion_is_put_in_with_what_follows_it() {
    for (kind, want) in [
        (CandidateKind::Menu, "system "),
        (CandidateKind::Arg, "system="),
        (CandidateKind::Value, "system"),
    ] {
        let mut app = test_app();
        connect(&mut app);
        type_in(&mut app, "sys");
        press(&mut app, KeyCode::Tab);
        offers(&mut app, 1, 0, "system", &[("system", kind)]);
        assert_eq!((app.prompt.line.as_str(), app.prompt.cursor), (want, want.len()));
    }
}

/// Several completions open a list: Tab and Shift-Tab put its entries into the line in turn, a
/// letter goes on with the line, Esc closes it, a click picks one.
#[test]
fn several_completions_are_a_list_tab_walks_through() {
    let kinds = [("radio", CandidateKind::Menu), ("reboot", CandidateKind::Command)];
    let mut app = test_app();
    connect(&mut app);
    type_in(&mut app, "system r");
    press(&mut app, KeyCode::Tab);
    offers(&mut app, 1, 7, "r", &kinds);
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

    press(&mut app, KeyCode::Tab);
    offers(&mut app, 2, 14, "", &kinds);
    press(&mut app, KeyCode::Esc);
    assert!(app.completions.is_none() && app.focus == Pane::Shell);

    press(&mut app, KeyCode::Tab);
    offers(&mut app, 3, 14, "", &kinds);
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
    connect(&mut app);
    type_in(&mut app, "sy");
    press(&mut app, KeyCode::Tab);
    type_in(&mut app, "s");
    let system = [("system", CandidateKind::Menu)];
    offers(&mut app, 1, 0, "system", &system);
    assert_eq!(app.prompt.line, "sys");
    press(&mut app, KeyCode::Tab);
    offers(&mut app, 2, 0, "system", &system);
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
    connect(&mut app);
    type_in(&mut app, "sys");
    press(&mut app, KeyCode::Tab);
    press(&mut app, KeyCode::Tab);
    offers(&mut app, 1, 0, "system", &[("system", CandidateKind::Menu)]);
    assert_eq!(app.prompt.line, "system ");
    offers(&mut app, 2, 7, "", &[("reboot", CandidateKind::Command)]);
    assert_eq!(app.prompt.line, "system reboot ");
    assert!(!app.session.is_waiting(), "the second one was pressed once");
}

/// Restarting is asked about; Esc does not, Enter does and the header counts.
#[test]
fn restarting_asks_first() {
    let mut app = test_app();
    connect(&mut app);
    press(&mut app, KeyCode::F(4));
    assert!(render(&mut app).contains("Its settings and its pairing stay"));
    press(&mut app, KeyCode::Esc);
    assert!(app.session.health.starting.is_none() && app.modal.is_none());
    press(&mut app, KeyCode::F(4));
    press(&mut app, KeyCode::Enter);
    assert!(app.session.health.starting.is_some() && app.connected());
}

/// A word typed ahead, or without looking, opens the dialog; its Enter does not answer it.
#[test]
fn a_word_does_not_restart_the_board() {
    let mut app = test_app();
    connect(&mut app);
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
        assert!(app.session.health.starting.is_none(), "{look}");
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
    assert!(app.modal.is_none() && !app.session.is_waiting());
    assert!(app.notice.as_ref().unwrap().text.contains("first line"));
    app.set_focus(Pane::Logs);
    press(&mut app, KeyCode::Char('/'));
    on_paste(&mut app, "rejoin");
    assert_eq!(app.filter.text, "rejoin");
    app.modal = Some(Modal::Restart);
    on_paste(&mut app, "y");
    assert_eq!(app.modal, Some(Modal::Restart));
}

/// A Tab the board does not answer is told.
#[test]
fn a_completion_without_an_answer_ends() {
    let mut app = test_app();
    connect(&mut app);
    press(&mut app, KeyCode::Tab);
    app.session.expire(Instant::now() + REPLY_WAIT);
    app.hear();
    assert!(!app.session.is_waiting());
    assert_eq!(app.notice.as_ref().unwrap().text, "The board does not answer");
}

/// A cleared shell goes on with the rest of a line that was half there.
#[test]
fn a_line_goes_on_after_a_clear() {
    let mut app = test_app();
    connect(&mut app);
    run(&mut app, "export");
    answer(&mut app, 1, 0, None, "hel");
    press(&mut app, KeyCode::F(8));
    answer(&mut app, 1, 1, None, "lo");
    answer(&mut app, 1, 2, Some(ShellResult::Ok), " there");
    assert_eq!(scrollback(&app), ["lo there"]);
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
                    app.shell.push(ShellLine::Text(text.into()), true);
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
/// Whatever is pressed, clicked and pasted while the board goes on, nothing panics.
#[test]
fn any_key_at_any_time() {
    for run in 0..25 {
        let mut user = RandomUser::new(run);
        let mut app = session();
        for _ in 0..200 {
            let (w, h) = (1 + user.below(150), 1 + user.below(45));
            if user.below(3) > 0 {
                app.seen.read_at_once(app.modal.as_ref());
            }
            match user.below(16) {
                0 => on_mouse(&mut app, user.mouse(w, h)),
                1 => on_paste(&mut app, user.text()),
                2 => app.push_log(record(Level::Warn, "radio", user.text())),
                3 => {
                    press(&mut app, KeyCode::Tab);
                    let (start, of) = (user.below(9), CandidateKind::Menu);
                    for tab in 1..40 {
                        offers(&mut app, tab, start, "s", &[("system", of), ("sensor", of)]);
                    }
                }
                4 => connect(&mut app),
                _ => {
                    let (code, mods) = user.key();
                    on_key(&mut app, code, mods);
                }
            }
            if user.below(4) == 0 {
                render_sized(&mut app, w, h);
            }
        }
    }
}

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
        app.shell.push(ShellLine::Text("r".into()), true);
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
// the layouts that broke before without a test noticing: a long line of a response cut off instead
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
/// them long), free text, and a shell dialog that ends with a line wider than any pane, and a command
/// being typed.
fn session() -> App {
    let mut app = test_app();
    app.link = Link::mock("/dev/cu.usbserial-2130", MockPort::default());
    app.session.health.firmware = Some(Firmware {
        name: "radio_climate v1.2.0".into(),
        session: 7,
    });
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
        text("heartbeat: 900"),
        text("sample-period: 60"),
        text("band: eu868"),
        ShellLine::Sent("led on".into()),
        ShellLine::Done(ShellResult::Ok),
        ShellLine::Sent("nonsense".into()),
        ShellLine::Done(ShellResult::NotFound),
        ShellLine::Sent("export".into()),
        text("system settings set heartbeat=900"),
        text("system settings set sample-period=60"),
        ShellLine::Sent("system crash status".into()),
        text("last crash: panic"),
        text(
            "message: src/main.rs:41:9: the sensor on I2C1 did not answer its address in 5 tries, one second apart",
        ),
    ] {
        app.shell.push(line, true);
    }
    app.prompt.line = "system settings set sample-period=30".to_string();
    app.prompt.cursor = app.prompt.line.len();
    app
}

/// What the device offers after `system `.
fn offered() -> Offer {
    let items = [
        ("status", CandidateKind::Command),
        ("settings", CandidateKind::Menu),
        ("eeprom", CandidateKind::Menu),
        ("stack", CandidateKind::Menu),
        ("crash", CandidateKind::Menu),
        ("reboot", CandidateKind::Command),
    ];
    let item = |&(text, kind): &(&str, CandidateKind)| Candidate {
        text: text.into(),
        then: " ",
        kind,
    };
    Offer {
        start: 7,
        items: items.iter().map(item).collect(),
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
    (app.session.health.bad_frames, app.session.health.gaps) = (37, 1);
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
