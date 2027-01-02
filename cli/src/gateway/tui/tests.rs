//! The gateway TUI without a terminal or a dongle: its state driven by the bridge's events and by
//! keys, its screens drawn into ratatui's test backend.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::Instant;

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use tower_mqtt::api::{Error, ErrorCode, NodeKey};
use tower_mqtt::pair::{PairError, Step};
use tower_mqtt::payload::{Class, Health, PairingState, Queued};
use tower_protocol::table::Table;

use super::draw::json_spans;
use super::keys::{on_key, on_mouse, on_paste};
use super::*;
use crate::random_user::RandomUser;

const KITCHEN: u32 = 0x0000_AB12;
const GREENHOUSE: u32 = 0x0000_CD34;
const LIGHTS: u32 = 0x00F0_0D01;
/// The Unix time at which these tests stand.
const NOW: u64 = 1_700_000_000;

/// An app with nothing in it, the bridge's end of its two channels, and a clock that stands.
fn test_app() -> (App, Sender<Event>, Receiver<Input>) {
    let (etx, erx) = channel();
    let (itx, irx) = channel();
    let mut app = App::new(
        Bridge {
            events: erx,
            input: itx,
            prefix: "tower/".into(),
            port: "/dev/ttyTEST".into(),
            broker: "127.0.0.1:1883".into(),
            simulated: false,
        },
        History::in_memory(Vec::new()),
    );
    app.mqtt_up = true;
    app.clock = || "12:34:56".into();
    app.now = || NOW;
    (app, etx, irx)
}

fn render_sized(app: &mut App, w: u16, h: u16) -> String {
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| draw::ui(f, app)).unwrap();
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

fn node(addr: u32, name: &str, kind: &str) -> NodeView {
    NodeView {
        addr,
        name: name.into(),
        kind: kind.into(),
        table: Table::standard_named(kind),
        class: Class::Sleeping,
        last_seen: Some(NOW - 12),
        health: Health::Good,
        rssi: Some(-67),
        uplinks: 12,
        queued: 0,
        renewing: false,
        queue: Vec::new(),
    }
}

fn message(dir: MqttDir, topic: &str, payload: &str, retain: bool) -> Event {
    Event::Mqtt(MqttMsg {
        dir,
        topic: format!("tower/{topic}"),
        payload: payload.as_bytes().to_vec(),
        retain,
    })
}

/// A node reports `prop` = `json`.
fn state(app: &mut App, addr: u32, prop: &str, json: &str) {
    let known = app.node(addr).and_then(|n| n.view.table?.prop_named(prop));
    let topic = match known {
        Some(prop) => topics::node_prop("", addr, prop),
        None => topics::node_state("", addr, prop),
    };
    app.on_event(message(
        MqttDir::Out,
        &topic,
        &format!(r#"{{"value":{json},"ts":1700000003}}"#),
        true,
    ));
}

fn kitchen() -> NodeView {
    let entry = |at: u16, line: &str| Queued {
        r#ref: Some(at),
        state: QueueState::Queued,
        what: Command::Shell {
            id: format!("tui-{at}"),
            line: line.into(),
        },
    };
    NodeView {
        queue: vec![
            entry(9, "system settings set sample-period=30"),
            entry(10, "led blink"),
        ],
        queued: 2,
        renewing: false,
        ..node(KITCHEN, "kitchen", "climate")
    }
}

fn shell_rsp(id: &str, chunk: u16, text: &str, done: bool, error: Option<ErrorCode>) -> ShellRsp {
    ShellRsp {
        id: id.into(),
        chunk,
        text: text.into(),
        truncated: false,
        done,
        ok: done.then_some(error.is_none()),
        error: error.map(Error::from),
    }
}

/// A gateway at work: a climate node with two commands waiting, a node with the longest name and
/// a kind wider than its column, one not heard and not named yet, a listening one; the values the
/// climate node reports, a shell with every kind of line, traffic both ways (a node key redacted,
/// a cleared retained topic), log lines of each severity, radio readings with marks.
fn busy() -> App {
    let (mut app, _etx, _irx) = test_app();
    app.on_event(Event::Registry(vec![
        kitchen(),
        NodeView {
            last_seen: Some(NOW - 7412),
            health: Health::Lost,
            rssi: Some(-101),
            uplinks: 3051,
            ..node(GREENHOUSE, "greenhouse-mon:0", "greenhouse-monitor")
        },
        NodeView {
            last_seen: None,
            health: Health::Unknown,
            rssi: None,
            uplinks: 0,
            ..node(0x0001_0203, "", "")
        },
        NodeView {
            class: Class::Listening,
            last_seen: Some(NOW),
            rssi: Some(-48),
            ..node(LIGHTS, "lights", "actuator")
        },
    ]));

    let answer = |id: &str, text: &str, error: Option<ErrorCode>| Event::Shell {
        node: KITCHEN,
        rsp: shell_rsp(id, 0, text, true, error),
    };
    app.dialog_push(KITCHEN, ShellLine::Sent("system status".into()));
    app.on_event(answer(
        "tui-1",
        "firmware: radio_climate v1.2.0\nuptime: 3600 s\n",
        None,
    ));
    app.dialog_push(KITCHEN, ShellLine::Sent("system eeprom wipe".into()));
    app.on_event(answer("tui-2", "", Some(ErrorCode::Denied)));
    app.dialog_push(KITCHEN, ShellLine::Sent("led on".into()));
    app.on_event(answer("tui-3", "", Some(ErrorCode::Expired)));

    let status = r#"{"state":"online","schema":9,"addr":"0x00000001","firmware":"radio_gateway","firmware_version":"v1.2.0"}"#;
    app.on_event(message(MqttDir::Out, "gateway/status", status, true));
    // The reports before the last one: a room that someone came into.
    for (celsius, percent, lux, ppm) in [
        (20.12, 41.0, 2.0, 540),
        (20.1, 41.1, 2.0, 538),
        (20.15, 41.0, 280.0, 552),
        (20.4, 42.2, 305.0, 610),
        (20.72, 43.1, 310.0, 702),
        (20.98, 43.9, 318.0, 791),
        (21.2, 44.6, 322.0, 866),
        (21.31, 45.0, 320.0, 905),
        (21.4, 44.8, 315.0, 851),
    ] {
        state(&mut app, KITCHEN, "temperature/climate", &celsius.to_string());
        state(&mut app, KITCHEN, "humidity", &percent.to_string());
        state(&mut app, KITCHEN, "illuminance", &lux.to_string());
        state(&mut app, KITCHEN, "co2", &ppm.to_string());
        state(&mut app, KITCHEN, "temperature/system", "23.9");
        state(&mut app, KITCHEN, "heartbeat", "900");
    }
    for (prop, json) in [
        ("temperature/climate", "21.48"),
        ("humidity", "44.5"),
        ("illuminance", "312.0"),
        ("co2", "812"),
        ("temperature/system", "23.9"),
        ("heartbeat", "900"),
        ("sample-period", "60"),
        ("led", "true"),
        ("tilt-sensitivity", r#""medium""#),
        ("band", r#""eu868""#),
    ] {
        state(&mut app, KITCHEN, prop, json);
    }
    state(&mut app, LIGHTS, "power-relay", "true");
    state(&mut app, LIGHTS, "strip-color", r##""#ff8000""##);
    state(&mut app, LIGHTS, "temperature/system", "25.1");
    let key = br#"{"id":"u1","op":"node_add","params":{"addr":"0x0000cd34","key":"0123456789abcdef0001020304050607"}}"#;
    let redacted = String::from_utf8(tower_mqtt::payload::redact_secrets(key).into_owned()).unwrap();
    for (dir, topic, payload, retain) in [
        (
            MqttDir::Out,
            "nodes/0x0000ab12/event/button",
            r#"{"value":"click","count":42,"counter":1234,"ts":1700000000}"#,
            false,
        ),
        (MqttDir::In, "gateway/cmd", &redacted, false),
        (MqttDir::Out, "gateway/rsp/u1", r#"{"id":"u1","ok":true}"#, false),
        (
            MqttDir::In,
            "nodes/0x0000ab12/shell/req",
            r#"{"id":"tui-5","line":"led on"}"#,
            false,
        ),
        (MqttDir::Out, "nodes/0x00000077", "", true),
        (
            MqttDir::Out,
            "radio/tx",
            r#"{"addr":"0x0000ab12","ref":9,"outcome":"not_delivered","ack_rssi":null,"ts":1700000004}"#,
            false,
        ),
    ] {
        app.on_event(message(dir, topic, payload, retain));
    }
    for line in [
        "gateway 0x00000001 on /dev/ttyTEST (16 node slots)",
        "auto-naming node 0x0000cd34 \"greenhouse-mon:0\"",
        "[   12.345] WARN  radio: duty budget at 80 %",
        "[   13.001] ERROR net: replay lane write failed",
    ] {
        app.on_event(Event::Log(line.into()));
    }
    app.on_event(Event::Set(SetNews {
        node: KITCHEN,
        prop: "power-relay".into(),
        value: true.into(),
        fate: SetFate::Rejected(Error::new(
            ErrorCode::BadArgument,
            "a `climate` has no property `power-relay`",
        )),
    }));
    // A noise floor with a busy stretch and two hot spikes.
    let readings = (0..60i32).map(|i| {
        let spike = match i % 17 {
            0 => 38,
            1 | 2 => 14,
            _ => 0,
        };
        f64::from(-104 + (i * 11) % 9 + spike)
    });
    app.chart.fill(
        readings,
        &[(52, -67.0), (57, -101.0)],
        &[(53, -35.0), (59, -35.0)],
    );
    app
}

/// The pictures of the documentation (`crate::snapshot::picture`).
#[test]
fn pictures() {
    let size = (132, 40);
    let mut app = busy();
    crate::snapshot::picture("gateway", size, |f| draw::ui(f, &mut app));
    afternoon(&mut app);
    crate::snapshot::picture("gateway-chart", size, |f| draw::ui(f, &mut app));
    let mut app = busy();
    app.on_event(Event::Pairing(Pairing {
        state: PairingState::Open,
        remaining: Some(45),
        joined: None,
        refused: None,
    }));
    app.modal = Some(Modal::PairOta {
        opened_at: Instant::now(),
        seen_open: true,
    });
    crate::snapshot::picture("gateway-pairing", size, |f| draw::ui(f, &mut app));
}

fn port(name: &str, usb_serial: Option<&str>, usb_id: (u16, u16)) -> tower_host::port::Port {
    tower_host::port::Port {
        name: name.into(),
        usb: true,
        usb_serial: usb_serial.map(String::from),
        usb_id: Some(usb_id),
    }
}

fn click(app: &mut App, column: u16, row: u16) {
    app.seen.read_at_once(app.modal.as_ref());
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

/// The RPC the screen sent last, if it sent one.
fn sent_rpc(irx: &Receiver<Input>) -> Option<Request> {
    irx.try_iter()
        .filter_map(|i| match i {
            Input::Frontend(FrontendCmd::Rpc { request, .. }) => Some(request),
            _ => None,
        })
        .last()
}

fn answer(app: &mut App, outcome: Result<serde_json::Value, Error>) {
    let id = format!("tui-{}", app.next_req);
    app.on_event(Event::Rpc(Response::new(id, outcome)));
}

fn kitchen_addr() -> String {
    topics::node_hex(KITCHEN)
}

// ---- the panes ----

#[test]
fn an_empty_gateway_says_what_to_do() {
    let (mut app, _etx, _irx) = test_app();
    let text = render(&mut app);
    assert!(
        text.contains("No nodes yet") && text.contains("to pair the first one"),
        "{text}"
    );
    press(&mut app, KeyCode::Enter); // nothing to open
    assert_eq!(app.focus, Pane::Nodes);
}

/// The table: who, what, the newest reading, how well it is heard; and what waits for it.
#[test]
fn a_node_is_one_row() {
    let mut app = busy();
    let text = render_sized(&mut app, 160, 40);
    let row = text.lines().find(|l| l.contains("kitchen ↓2")).expect("its row");
    for part in ["climate", "21.5 °C", "0x0000ab12", "▂▄▆█ -67"] {
        assert!(row.contains(part), "{part}: {row}");
    }
    assert!(
        text.contains("0x00010203") && text.contains("not yet"),
        "a node not named, not heard"
    );
    assert!(
        text.lines().next().unwrap().contains("1 node silent for long"),
        "{text}"
    );
}

#[test]
fn tab_and_the_numbers_walk_the_panes() {
    let mut app = busy();
    let mut walked = Vec::new();
    for _ in 0..6 {
        press(&mut app, KeyCode::Tab);
        walked.push(app.focus);
    }
    assert_eq!(walked[..5], Pane::ALL[1..]);
    assert_eq!(walked[5], Pane::Nodes);
    press(&mut app, KeyCode::BackTab);
    assert_eq!(app.focus, Pane::Radio);
    press(&mut app, KeyCode::Char('5'));
    assert_eq!(app.focus, Pane::Log);
    press(&mut app, KeyCode::Esc);
    assert_eq!(app.focus, Pane::Nodes);
}

/// Zoomed, the focused pane has the whole body and the others are tabs over it.
#[test]
fn a_zoomed_pane_keeps_the_others_as_tabs() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('5'));
    press(&mut app, KeyCode::Char('z'));
    let text = render(&mut app);
    assert!(
        text.contains("replay lane write failed") && !text.contains("SIGNAL"),
        "{text}"
    );
    assert!(
        text.lines().nth(1).unwrap().contains("1 Nodes  2 Values"),
        "{text}"
    );
    press(&mut app, KeyCode::Tab);
    assert!(render(&mut app).contains("dBm"), "the next one, zoomed too");
    press(&mut app, KeyCode::Esc);
    assert!(!app.zoom);
}

/// A small terminal shows the nodes and one more pane, the one asked for last.
#[test]
fn a_small_terminal_shares_the_lower_pane() {
    let mut app = busy();
    let text = render_sized(&mut app, 80, 24);
    assert!(text.contains("SIGNAL") && text.contains("Humidity"), "{text}");
    let (tab, _) = *app.places.panes.iter().find(|(_, p)| *p == Pane::Log).unwrap();
    click(&mut app, tab.x + 1, tab.y);
    assert_eq!(app.focus, Pane::Log);
    press(&mut app, KeyCode::Char('1'));
    let text = render_sized(&mut app, 80, 24);
    assert!(
        text.contains("replay lane write failed") && !text.contains("Humidity"),
        "{text}"
    );
}

/// Nothing is drawn outside the smallest screens, and nothing panics on them.
#[test]
fn tiny_terminals_do_not_panic() {
    for (w, h) in [(1, 1), (10, 3), (20, 5), (40, 10), (100, 8), (300, 90)] {
        for pane in Pane::ALL {
            for modal in [None, Some(Modal::Help), Some(Modal::PairMenu { selected: 0 })] {
                let mut app = busy();
                app.set_focus(pane);
                app.modal = modal;
                app.say(
                    Tone::Bad,
                    "a notice that is longer than most of these screens are wide",
                );
                render_sized(&mut app, w, h);
            }
        }
    }
}

// ---- the shell ----

#[test]
fn a_command_goes_to_the_selected_node() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    press(&mut app, KeyCode::Enter); // the shell of the selected node
    assert_eq!(app.focus, Pane::Shell);
    type_in(&mut app, "led on");
    press(&mut app, KeyCode::Enter);
    match irx.try_recv() {
        Ok(Input::Frontend(FrontendCmd::Shell { node, req })) => {
            assert_eq!((node, req.line.as_str()), (KITCHEN, "led on"));
            assert!(req.id.starts_with("tui-sh-"));
        }
        other => panic!("expected a shell command, got {other:?}"),
    }
    assert!(app.prompt.line.is_empty());
    assert_eq!(app.prompt.history.entries(), ["led on"]);
    // Alt-Down goes to the next node's shell without leaving the prompt.
    on_key(&mut app, KeyCode::Down, KeyModifiers::ALT);
    assert_eq!((app.selected, app.focus), (Some(GREENHOUSE), Pane::Shell));
}

/// "temperature-delta: 0.5" straddles two chunks: the 56 B radio chunks split at byte offsets, not
/// at line breaks.
#[test]
fn chunks_are_put_together_across_line_breaks() {
    let (mut app, _etx, _irx) = test_app();
    app.on_event(Event::Registry(vec![node(KITCHEN, "hello", "climate")]));
    for (chunk, text, done) in [
        (0, "sample-period: 60\ntemp", false),
        (1, "erature-delta: 0.5\r\ntilt-sensitivity: medium\n", true),
    ] {
        let rsp = shell_rsp("u-1", chunk, text, done, None);
        app.on_event(Event::Shell { node: KITCHEN, rsp });
    }
    let said: Vec<ShellLine> = app.dialogs[&KITCHEN].iter().cloned().collect();
    let text = |s: &str| ShellLine::Text(s.into());
    let want = [
        text("sample-period: 60"),
        text("temperature-delta: 0.5"),
        text("tilt-sensitivity: medium"),
    ];
    assert_eq!(said, want);
}

// ---- the values ----

/// What is set goes out as the property's own text, shows next to the old value, and is over when
/// the node reports it.
#[test]
fn a_switch_is_turned_and_waits_for_the_node() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    app.select(LIGHTS);
    press(&mut app, KeyCode::Char('2'));
    app.value = Some("power-relay".into());
    // Pressed again before the node reports, it goes back.
    for want in ["off", "on", "off"] {
        press(&mut app, KeyCode::Enter);
        match irx.try_recv() {
            Ok(Input::Frontend(FrontendCmd::Set { node, prop, value })) => {
                assert_eq!(
                    (node, prop.as_str(), value.as_slice()),
                    (LIGHTS, "power-relay", want.as_bytes())
                );
            }
            other => panic!("expected a set, got {other:?}"),
        }
        let text = render(&mut app);
        assert!(text.contains(&format!("→ {want}")), "{text}");
        assert!(
            text.contains(&format!("› lights: setting Power relay to {want}")),
            "{text}"
        );
    }
    state(&mut app, LIGHTS, "power-relay", "false");
    assert!(app.wanted.is_empty());
    let text = render(&mut app);
    assert!(!text.contains("→ off"), "{text}");
    assert!(text.contains("✓ lights: Power relay is off"), "{text}");

    // It will not reach the node: the arrow goes, and a notice says why. Not for the value that
    // another client set meanwhile.
    press(&mut app, KeyCode::Enter);
    for (value, left) in [("off", 1), ("on", 0)] {
        app.on_event(Event::Set(SetNews {
            node: LIGHTS,
            prop: "power-relay".into(),
            value: value.into(),
            fate: SetFate::Rejected(Error::new(ErrorCode::Expired, "it was not heard for an hour")),
        }));
        assert_eq!(app.wanted.len(), left, "{value}");
    }
    assert!(render(&mut app).contains("Power relay is not set: it was not heard for an hour"));
}

#[test]
fn a_number_is_checked_before_it_is_sent() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    press(&mut app, KeyCode::Char('2'));
    app.value = Some("sample-period".into());
    press(&mut app, KeyCode::Enter);
    // What is typed takes the place of the old value, it is never added to it.
    type_in(&mut app, "4x");
    press(&mut app, KeyCode::Enter);
    assert!(irx.try_recv().is_err());
    let text = render(&mut app);
    assert!(
        text.contains("Sample period takes 5 to 86400 s, whole, not \"4x\""),
        "{text}"
    );
    on_key(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL);
    type_in(&mut app, "30");
    press(&mut app, KeyCode::Enter);
    assert!(matches!(irx.try_recv(), Ok(Input::Frontend(FrontendCmd::Set { value, .. })) if value == b"30"));
    // It sleeps: nothing is done yet, and the screen does not say so.
    let text = render(&mut app);
    assert!(
        text.contains("› kitchen: Sample period will be 30 s at its next report"),
        "{text}"
    );
    // A report on its way meanwhile still has the old value; the one after it is the answer.
    state(&mut app, KITCHEN, "sample-period", "60");
    assert_eq!(app.wanted.len(), 1);
    state(&mut app, KITCHEN, "sample-period", "30");
    assert!(app.wanted.is_empty());
    assert_eq!(
        app.notice.as_ref().unwrap().text,
        "kitchen: Sample period is 30 s"
    );
    // Somebody else's value came through: it is not told as this one.
    press(&mut app, KeyCode::Enter);
    type_in(&mut app, "20");
    press(&mut app, KeyCode::Enter);
    assert!(irx.try_recv().is_ok());
    state(&mut app, KITCHEN, "sample-period", "45");
    state(&mut app, KITCHEN, "sample-period", "45");
    assert!(app.wanted.is_empty());
    assert!(app.notice.as_ref().unwrap().text.contains("will be 20 s"));
    // A measurement, and what only the cable may set, say why not.
    for (name, why) in [("button", "it cannot be set"), ("band", "USB cable")] {
        app.value = Some(name.into());
        press(&mut app, KeyCode::Enter);
        assert!(app.modal.is_none() && irx.try_recv().is_err());
        assert!(app.notice.as_ref().unwrap().text.contains(why), "{name}");
    }
}

/// Enter on a measured value shows how it moved; the arrows go on to the others.
#[test]
fn a_measured_value_has_a_chart() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('2'));
    app.value = Some("humidity".into());
    assert!(render(&mut app).contains(" Enter  Chart"));
    press(&mut app, KeyCode::Enter);
    let text = render(&mut app);
    assert!(
        text.contains(" Humidity ") && text.contains("% in 10 reports"),
        "{text}"
    );
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    assert_eq!(app.value.as_deref(), Some("co2"));
    let text = render(&mut app);
    assert!(text.contains("ppm in 10 reports"), "{text}");
    press(&mut app, KeyCode::Esc);
    assert!(app.modal.is_none());
    assert_eq!(app.value.as_deref(), Some("co2"), "the row it was closed on");
}

/// A colour is written as everywhere else, shown while it is typed, and sent in one form.
#[test]
fn a_colour_is_typed_in_hex() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    app.select(LIGHTS);
    state(&mut app, LIGHTS, "strip-color", r##""#00ff00""##);
    press(&mut app, KeyCode::Char('2'));
    app.value = Some("strip-color".into());
    press(&mut app, KeyCode::Enter);
    let text = render(&mut app);
    assert!(text.contains(" #00ff00"), "{text}");
    type_in(&mut app, "red");
    press(&mut app, KeyCode::Enter);
    let text = render(&mut app);
    assert!(text.contains("Strip color takes #RRGGBB, not \"red\""), "{text}");
    on_key(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL);
    type_in(&mut app, "#FF80");
    assert!(!render(&mut app).contains("#FF80             ██"));
    press(&mut app, KeyCode::Enter);
    assert!(app.modal.is_some() && irx.try_recv().is_err(), "not finished");
    type_in(&mut app, "00");
    let text = render(&mut app);
    assert!(
        text.contains("██") && text.contains("It takes #RRGGBB."),
        "{text}"
    );
    press(&mut app, KeyCode::Enter);
    assert!(
        matches!(irx.try_recv(), Ok(Input::Frontend(FrontendCmd::Set { value, .. })) if value == b"#ff8000")
    );
    state(&mut app, LIGHTS, "strip-color", r##""#ff8000""##);
    assert!(app.wanted.is_empty());
}

// ---- the dialogs ----

#[test]
fn quitting_asks() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('q'));
    press(&mut app, KeyCode::Esc);
    assert!(!app.quit && app.modal.is_none());
    press(&mut app, KeyCode::Char('q'));
    press(&mut app, KeyCode::Enter);
    assert!(app.quit);
}

/// Ctrl-C ends what is at hand first: the search, the line, the dialog. Then it asks as Q does,
/// and once more agrees.
#[test]
fn ctrl_c_ends_one_thing_at_a_time() {
    let mut app = busy();
    let interrupt = |app: &mut App| on_key(app, KeyCode::Char('c'), KeyModifiers::CONTROL);
    app.set_focus(Pane::Shell);
    type_in(&mut app, "hel");
    on_key(&mut app, KeyCode::Char('r'), KeyModifiers::CONTROL);
    interrupt(&mut app);
    assert!(app.prompt.search.is_none());
    assert_eq!(app.prompt.line, "hel");
    interrupt(&mut app);
    assert_eq!((app.focus, app.prompt.line.as_str()), (Pane::Shell, ""));
    app.set_focus(Pane::Nodes);
    press(&mut app, KeyCode::Char('r'));
    interrupt(&mut app);
    assert!(app.modal.is_none() && !app.quit);
    interrupt(&mut app);
    assert!(matches!(app.modal, Some(Modal::Quit)) && !app.quit);
    interrupt(&mut app);
    assert!(app.quit);
}

/// The key is shown only after it is confirmed, and any key hides it.
#[test]
fn a_node_key_is_shown_only_when_confirmed() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    press(&mut app, KeyCode::F(4));
    assert!(matches!(app.modal, Some(Modal::ConfirmReveal(KITCHEN))));
    assert!(sent_rpc(&irx).is_none(), "nothing before the confirmation");
    press(&mut app, KeyCode::Enter);
    let addr = kitchen_addr();
    assert_eq!(
        sent_rpc(&irx).unwrap(),
        Request::NodeKeyReveal { addr: addr.clone() }
    );
    let key = "a0a1a2a3a4a5a6a7a8a9aaabacadaeaf";
    let revealed = RevealedKey {
        addr,
        key: NodeKey::from_hex(key).unwrap(),
        tx_floor: 1,
        rx_floor: 1,
    };
    answer(&mut app, Ok(serde_json::to_value(revealed).unwrap()));
    let text = render(&mut app).replace(' ', "");
    assert!(text.contains(key), "{text}");
    press(&mut app, KeyCode::Esc);
    assert!(app.modal.is_none());
}

/// Rename acts on the selected node from any pane but the shell, where the keys are the line's;
/// remove only where the node itself is selected, and never on Backspace: over a value both mean
/// something else. What the bridge answers is told, a refusal with its reason.
#[test]
fn the_selected_node_is_renamed_and_removed() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    press(&mut app, KeyCode::Char('5'));
    press(&mut app, KeyCode::Char('r'));
    type_in(&mut app, "a name far too long for it");
    press(&mut app, KeyCode::Enter);
    let rename = |name: &str| Request::NodeRename {
        addr: kitchen_addr(),
        name: name.into(),
    };
    assert_eq!(sent_rpc(&irx).unwrap(), rename("a name far too l"), "16 bytes");
    let taken = Error::new(ErrorCode::BadArgument, "name taken");
    answer(&mut app, Err(taken));
    assert!(render(&mut app).contains("Renaming kitchen failed: name taken"));

    for pane in Pane::ALL {
        app.set_focus(pane);
        for key in [KeyCode::Delete, KeyCode::Backspace, KeyCode::Char('x')] {
            if pane != Pane::Nodes || key == KeyCode::Backspace {
                press(&mut app, key);
                assert!(app.modal.is_none(), "{pane:?} {key:?}");
            }
        }
    }
    app.prompt.key(KeyCode::Char('u'), KeyModifiers::CONTROL);
    app.set_focus(Pane::Nodes);
    for key in [KeyCode::Delete, KeyCode::Char('x')] {
        press(&mut app, key);
        assert!(matches!(app.modal, Some(Modal::Remove(KITCHEN))));
        press(&mut app, KeyCode::Esc);
    }
    // Enter keeps it: a word typed without looking ends in one.
    press(&mut app, KeyCode::Char('x'));
    press(&mut app, KeyCode::Enter);
    assert!(app.modal.is_none());
    assert!(sent_rpc(&irx).is_none());
    press(&mut app, KeyCode::Char('x'));
    press(&mut app, KeyCode::Char('y'));
    let addr = kitchen_addr();
    assert_eq!(sent_rpc(&irx).unwrap(), Request::NodeRemove { addr });
    answer(&mut app, Ok(serde_json::Value::Null));
    assert!(render(&mut app).contains("Removed kitchen"));

    app.set_focus(Pane::Shell);
    type_in(&mut app, "xr");
    press(&mut app, KeyCode::Backspace);
    assert!(app.modal.is_none());
    assert_eq!(app.prompt.line, "x");
}

/// A name that would not do is told in the dialog, where it can be put right; the notice of a
/// rename says the old name, the only way back from one typed by mistake.
#[test]
fn a_name_that_would_not_do_stays_in_the_dialog() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    press(&mut app, KeyCode::Char('r'));
    for (name, why) in [
        ("   ", "Type a name, or press Esc."),
        ("", "Type a name, or press Esc."),
        ("Lights ", "is called \"lights\" already."),
    ] {
        on_key(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL);
        type_in(&mut app, name);
        press(&mut app, KeyCode::Enter);
        let text = render(&mut app);
        assert!(text.contains(why), "{name:?}: {text}");
        assert!(sent_rpc(&irx).is_none(), "{name:?}");
    }
    on_key(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL);
    type_in(&mut app, " pantry ");
    assert!(!render(&mut app).contains("already."), "typing clears it");
    press(&mut app, KeyCode::Enter);
    assert!(matches!(sent_rpc(&irx).unwrap(), Request::NodeRename { name, .. } if name == "pantry"));
    answer(&mut app, Ok(serde_json::Value::Null));
    assert_eq!(app.notice.as_ref().unwrap().text, "Renamed kitchen to pantry");
}

fn take_back(at: u16) -> Request {
    Request::QueueDrop {
        addr: kitchen_addr(),
        r#ref: std::num::NonZeroU16::new(at),
    }
}

/// What waits for a sleeping node can be taken back: a command, and a value set, by another client too.
#[test]
fn what_waits_is_taken_back() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    press(&mut app, KeyCode::Char('w'));
    press(&mut app, KeyCode::Down);
    assert!(render(&mut app).contains("led blink"));
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(sent_rpc(&irx).unwrap(), take_back(10));
    press(&mut app, KeyCode::Esc);

    press(&mut app, KeyCode::Char('2'));
    app.value = Some("led".into());
    press(&mut app, KeyCode::Enter);
    app.on_event(Event::Registry(vec![NodeView {
        queued: 1,
        queue: Vec::new(),
        ..kitchen()
    }]));
    let text = render(&mut app);
    assert!(text.contains(" ↓1") && text.contains(" W  Waiting"), "{text}");
    press(&mut app, KeyCode::Char('w'));
    let text = render(&mut app);
    assert!(text.contains("▸ LED → ") || text.contains("LED → "), "{text}");
    assert!(text.contains(" X  Take it back"), "{text}");
    while irx.try_recv().is_ok() {}
    press(&mut app, KeyCode::Char('x'));
    assert!(
        matches!(irx.try_recv(), Ok(Input::Frontend(FrontendCmd::TakeBack { node: KITCHEN, prop })) if prop == "led")
    );
    assert!(app.wanted.is_empty());
    assert!(app.notice.as_ref().unwrap().text.contains("kitchen: LED stays "));
    assert!(render(&mut app).contains("Nothing waits"));

    let set = Queued {
        r#ref: None,
        state: QueueState::Waiting,
        what: Command::Set {
            prop: "sample-period".into(),
            value: 30.into(),
        },
    };
    app.on_event(Event::Registry(vec![NodeView {
        queued: 1,
        queue: vec![set],
        ..kitchen()
    }]));
    press(&mut app, KeyCode::Down);
    assert!(render(&mut app).contains("Sample period → 30"));
    press(&mut app, KeyCode::Char('x'));
    assert!(
        matches!(irx.try_recv(), Ok(Input::Frontend(FrontendCmd::TakeBack { node: KITCHEN, prop })) if prop == "sample-period")
    );
}

/// The commands `help` listed complete with Tab, as far as they are the same; then what they go on
/// with is told.
#[test]
fn tab_completes_what_help_listed() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    app.set_focus(Pane::Shell);
    let tab = |app: &mut App, line: &str| {
        app.prompt.take(line.into());
        app.notice = None;
        press(app, KeyCode::Tab);
        let said = app.notice.as_ref().map(|n| n.text.clone());
        (app.prompt.line.clone(), said.unwrap_or_default())
    };
    assert!(tab(&mut app, "sys").1.contains("help lists the commands"));
    for line in [
        "system status",
        "system settings print",
        "system settings set <name>=<value>",
        "climate status",
        "climate: 21.5",
    ] {
        app.dialog_push(KITCHEN, ShellLine::Text(line.into()));
    }
    let done = |line: &str, said: &str| (line.to_string(), said.to_string());
    assert_eq!(tab(&mut app, "cl"), done("climate status", ""));
    assert_eq!(
        tab(&mut app, "sys"),
        done("system s", "settings print, settings set , status")
    );
    assert_eq!(
        tab(&mut app, "system se"),
        done("system settings ", "print, set ")
    );
    assert_eq!(tab(&mut app, "system settings s").0, "system settings set ");
    // No board has these commands: the screen answers.
    app.prompt.take("exit".into());
    press(&mut app, KeyCode::Enter);
    assert!(irx.try_recv().is_err() && app.prompt.line.is_empty());
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .text
            .contains("F10 stops the gateway")
    );
}

/// Tab in a line that is begun completes it from the commands run before, and never leaves it: the
/// rest of the word would be commands of the next pane.
#[test]
fn tab_stays_in_a_line_that_is_begun() {
    let mut app = busy();
    app.prompt = Prompt::new(History::in_memory(vec!["relay pulse".into(), "led on".into()]));
    app.set_focus(Pane::Shell);
    type_in(&mut app, "relay");
    press(&mut app, KeyCode::Tab);
    type_in(&mut app, " 5");
    assert_eq!(
        (app.focus, app.prompt.line.as_str()),
        (Pane::Shell, "relay pulse 5")
    );
    press(&mut app, KeyCode::Tab);
    assert_eq!(
        (app.focus, app.prompt.line.as_str()),
        (Pane::Shell, "relay pulse 5")
    );
    assert!(
        app.notice
            .as_ref()
            .unwrap()
            .text
            .starts_with("Nothing listed here begins")
    );
    // In the search it takes the match, as in the console.
    on_key(&mut app, KeyCode::Char('r'), KeyModifiers::CONTROL);
    type_in(&mut app, "led");
    press(&mut app, KeyCode::Tab);
    assert_eq!((app.focus, app.prompt.line.as_str()), (Pane::Shell, "led on"));
    assert!(app.prompt.search.is_none());
    on_key(&mut app, KeyCode::Char('u'), KeyModifiers::CONTROL);
    press(&mut app, KeyCode::Tab);
    assert_eq!(app.focus, Pane::Messages);
}

/// Pairing over the air from the menu to the name: the window opens, a node joins, its dialog
/// goes on with the name. No code to compare on the way.
#[test]
fn a_node_paired_over_the_air_is_named_next() {
    let (mut app, _etx, irx) = test_app();
    press(&mut app, KeyCode::Char('p'));
    press(&mut app, KeyCode::Enter);
    assert_eq!(sent_rpc(&irx).unwrap(), Request::PairingOpen { window: Some(60) });
    let pairing = |state: PairingState, joined: Option<&str>| {
        Event::Pairing(Pairing {
            remaining: (state == PairingState::Open).then_some(42),
            state,
            joined: joined.map(Into::into),
            refused: None,
        })
    };
    app.on_event(pairing(PairingState::Open, None));
    tick_pairing(&mut app);
    let text = render(&mut app);
    assert!(text.contains("PAIRING 42 s"), "{text}");
    app.on_event(Event::Registry(vec![node(KITCHEN, "climate:0", "climate")]));
    app.on_event(pairing(PairingState::Idle, Some("0x0000ab12")));
    assert!(
        matches!(&app.modal, Some(Modal::Rename { node: KITCHEN, fresh: true, field, .. }) if field.text() == "climate:0")
    );
    assert_eq!(app.selected, Some(KITCHEN));

    // One that is in the list already gets no answer: the panel says why, and the end does too.
    let refused = |state: PairingState| {
        let open = state == PairingState::Open;
        Event::Pairing(Pairing {
            state,
            remaining: open.then_some(30),
            joined: None,
            refused: open.then(|| "0x0000ab12".into()),
        })
    };
    app.modal = Some(Modal::PairOta {
        opened_at: Instant::now(),
        seen_open: true,
    });
    app.on_event(refused(PairingState::Open));
    let text = render(&mut app);
    assert!(
        text.contains("climate:0 asks to pair, but it is in the list already."),
        "{text}"
    );
    app.on_event(refused(PairingState::Idle));
    let text = render(&mut app);
    assert!(
        text.contains("No node joined: climate:0 is in the list already"),
        "{text}"
    );

    // Cancelled: the window is closed on the device too.
    app.modal = None;
    press(&mut app, KeyCode::Char('p'));
    press(&mut app, KeyCode::Char('1'));
    press(&mut app, KeyCode::Esc);
    assert_eq!(sent_rpc(&irx).unwrap(), Request::PairingCancel);
    // Nobody came.
    app.on_event(pairing(PairingState::Open, None));
    app.modal = Some(Modal::PairOta {
        opened_at: Instant::now(),
        seen_open: true,
    });
    app.on_event(pairing(PairingState::Idle, None));
    assert!(app.modal.is_none());
    assert!(app.notice.as_ref().unwrap().text.starts_with("No node joined"));
}

// ---- what is meant for one thing does not reach another ----

fn without_kitchen() -> Event {
    Event::Registry(vec![
        node(GREENHOUSE, "greenhouse", "climate"),
        node(LIGHTS, "lights", "actuator"),
    ])
}

/// A word typed ahead or without looking (`x` asks to remove the node) ends in an Enter that does
/// not answer the dialog; F7 in the middle of a line does not turn the rest of it into commands.
#[test]
fn a_word_does_not_remove_the_node() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    for look in [false, true] {
        for c in "export".chars() {
            on_key(&mut app, KeyCode::Char(c), KeyModifiers::NONE);
            if look && c != 't' {
                app.seen.read_at_once(app.modal.as_ref()); // slowly, on a screen that is drawn
            }
        }
        on_key(&mut app, KeyCode::Enter, KeyModifiers::NONE);
        assert!(matches!(app.modal, Some(Modal::Remove(KITCHEN))), "{look}");
        assert!(sent_rpc(&irx).is_none(), "{look}");
        press(&mut app, KeyCode::Esc);
    }
    app.set_focus(Pane::Shell);
    type_in(&mut app, "ex");
    press(&mut app, KeyCode::F(7));
    type_in(&mut app, "port");
    assert_eq!((app.focus, app.prompt.line.as_str()), (Pane::Shell, "export"));
    assert!(app.only_selected && app.modal.is_none());
    assert_eq!(app.notice.as_ref().unwrap().text, "Messages of kitchen only");
}

/// The node a command is being typed for leaves the network: the command goes nowhere until
/// another node is chosen, and to the same one when it comes back.
#[test]
fn a_command_does_not_go_to_the_neighbour() {
    let mut app = busy();
    let (itx, irx) = channel();
    app.input = itx;
    app.set_focus(Pane::Shell);
    type_in(&mut app, "system reboot");
    app.on_event(without_kitchen());
    assert_eq!(app.selected, None);
    let text = render(&mut app);
    assert!(text.contains("kitchen is no longer on the network"), "{text}");
    assert!(text.contains("❯ system reboot"), "{text}");
    press(&mut app, KeyCode::Enter);
    assert!(irx.try_recv().is_err());
    assert_eq!(app.prompt.line, "system reboot");
    app.on_event(without_kitchen());
    assert_eq!(app.selected, None, "not at the next list either");
    app.on_event(Event::Registry(vec![
        kitchen(),
        node(LIGHTS, "lights", "actuator"),
    ]));
    assert_eq!(app.selected, Some(KITCHEN));
    // In the list of nodes the one that took its place is selected, as in any list.
    app.on_event(without_kitchen());
    press(&mut app, KeyCode::Esc);
    assert_eq!((app.focus, app.selected), (Pane::Nodes, Some(GREENHOUSE)));
    app.on_event(Event::Registry(vec![node(LIGHTS, "lights", "actuator")]));
    assert_eq!(app.selected, Some(LIGHTS));
    app.on_event(Event::Registry(Vec::new()));
    assert_eq!(app.selected, None);
}

/// A dialog about a node closes when the node leaves the network, and what is typed on answers no
/// dialog about its neighbour. One about a node paired just now waits for the list.
#[test]
fn a_dialog_goes_with_its_node() {
    for key in ['r', 'x', 'k'] {
        let mut app = busy();
        let (itx, irx) = channel();
        app.input = itx;
        press(&mut app, KeyCode::Char(key));
        app.seen.read_at_once(app.modal.as_ref());
        assert_eq!(app.modal.as_ref().and_then(Modal::node), Some(KITCHEN), "{key}");
        app.on_event(without_kitchen());
        assert!(app.modal.is_none(), "{key}");
        assert_eq!(
            app.notice.as_ref().unwrap().text,
            "kitchen is no longer on the network"
        );
        for code in [KeyCode::Char('x'), KeyCode::Enter] {
            on_key(&mut app, code, KeyModifiers::NONE);
        }
        assert!(irx.try_recv().is_err(), "{key}");
    }
    let mut app = busy();
    app.on_event(without_kitchen());
    app.on_paired(KITCHEN, true);
    app.on_event(without_kitchen());
    assert!(matches!(
        app.modal,
        Some(Modal::Rename {
            node: KITCHEN,
            fresh: true,
            ..
        })
    ));
}

/// A node paired just now is selected although the list with it is still on its way.
#[test]
fn a_new_node_stays_selected_until_it_is_listed() {
    let mut app = busy();
    app.on_event(without_kitchen());
    app.on_paired(KITCHEN, false);
    app.on_event(without_kitchen());
    assert_eq!(app.selected, Some(KITCHEN));
    app.on_event(Event::Registry(vec![kitchen()]));
    assert_eq!(app.selected_node().unwrap().addr(), KITCHEN);
}

/// The selected value, waiting command and port stay the same ones while their lists change, and
/// nothing is selected once they are gone.
#[test]
fn a_selection_stays_on_its_entry() {
    let (mut app, _etx, irx) = test_app();
    app.on_event(Event::Registry(vec![kitchen()]));
    state(&mut app, KITCHEN, "sample-period", "60");
    press(&mut app, KeyCode::Char('2'));
    render(&mut app);
    let first = app.value.clone();
    assert!(first.is_some());
    state(&mut app, KITCHEN, "temperature/climate", "21.5");
    render(&mut app);
    assert_eq!(app.value, first);
    app.value = Some("temperature/climate".into());
    app.on_event(message(
        MqttDir::Out,
        "nodes/0x0000ab12/state/temperature/climate",
        "",
        true,
    ));
    press(&mut app, KeyCode::Enter);
    assert!(app.modal.is_none() && irx.try_recv().is_err());
    press(&mut app, KeyCode::Down);
    assert_eq!(app.value_row(&app.rows().0), Some(0));

    press(&mut app, KeyCode::Char('w'));
    press(&mut app, KeyCode::Down); // `led blink`
    let mut view = kitchen();
    view.queue.remove(0);
    app.on_event(Event::Registry(vec![view.clone()]));
    press(&mut app, KeyCode::Char('x'));
    assert_eq!(sent_rpc(&irx).unwrap(), take_back(10));
    view.queue[0].r#ref = Some(11);
    app.on_event(Event::Registry(vec![view]));
    press(&mut app, KeyCode::Char('x'));
    assert!(sent_rpc(&irx).is_none());

    let on = |name: &str| port(name, Some("hio-core-module-1"), (0x0403, 0x6015));
    let (mut ports, mut selected) = (vec![on("a"), on("b"), on("c")], Some(1));
    update_ports(&mut ports, &mut selected, vec![on("b"), on("c")]);
    assert_eq!(selected, Some(0), "still b");
    update_ports(&mut ports, &mut selected, vec![on("c"), on("d")]);
    assert_eq!((ports.len(), selected), (2, None), "b is unplugged");
    update_ports(&mut ports, &mut selected, Vec::new());
    update_ports(&mut ports, &mut selected, vec![on("e")]);
    assert_eq!(selected, Some(0), "the first one to show up");
}

/// One pairing over a cable at a time: while a hidden one runs, P shows it again.
#[test]
fn a_running_cable_pairing_is_shown_again() {
    let mut app = busy();
    let (reports, progress) = channel();
    let (answers, _receiver) = channel();
    app.cable = Some(CableSession {
        progress,
        answers,
        port: "/dev/cu.usbserial-2130".into(),
        steps: Vec::new(),
    });
    reports.send(Progress::Step(Step::Registering)).unwrap();
    tick_pairing(&mut app);
    press(&mut app, KeyCode::Char('p'));
    assert!(render(&mut app).contains("registering it on the gateway"));
    press(&mut app, KeyCode::Esc);
    let failed = PairError::Key("no random numbers".into());
    reports.send(Progress::Ended(Err(failed))).unwrap();
    tick_pairing(&mut app);
    press(&mut app, KeyCode::Char('p'));
    assert!(matches!(app.modal, Some(Modal::PairMenu { .. })));
}

/// A paste is a line, never keys: its line ends run nothing, its letters press nothing.
#[test]
fn a_paste_goes_into_a_line() {
    let mut app = busy();
    on_paste(&mut app, "export\rsystem reboot\r");
    assert_eq!((app.focus, app.prompt.line.as_str()), (Pane::Shell, "export"));
    assert!(app.modal.is_none());
    app.set_focus(Pane::Nodes);
    press(&mut app, KeyCode::Char('x'));
    on_paste(&mut app, "y\r");
    assert!(matches!(app.modal, Some(Modal::Remove(KITCHEN))));
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('r'));
    on_paste(&mut app, "the pantry behind the kitchen");
    assert!(matches!(&app.modal, Some(Modal::Rename { field, .. }) if field.text() == "the pantry behin"));
    let (mut app, _etx, _irx) = test_app();
    on_paste(&mut app, "led on");
    assert!(app.prompt.line.is_empty() && app.notice.is_some());
}

// ---- the feeds ----

/// F5 holds a feed from the panes that are none too, and says which.
#[test]
fn a_feed_is_held_from_any_pane() {
    let mut app = busy();
    press(&mut app, KeyCode::F(5));
    assert!(app.messages.held());
    assert_eq!(app.notice.as_ref().unwrap().text, "The messages hold still");
    press(&mut app, KeyCode::F(5));
    assert_eq!(app.notice.as_ref().unwrap().text, "The messages follow again");
    app.set_focus(Pane::Log);
    app.set_focus(Pane::Shell);
    press(&mut app, KeyCode::F(5));
    assert!(app.log.held() && !app.messages.held());
}

#[test]
fn a_message_is_its_direction_topic_and_payload() {
    let (mut app, _etx, _irx) = test_app();
    let topic = "nodes/0x0000ab12/event/button";
    app.on_event(message(
        MqttDir::Out,
        topic,
        r#"{"value":"click","count":42}"#,
        false,
    ));
    let text = render(&mut app);
    assert!(
        text.contains(r#"▲ nodes/0x0000ab12/event/button  {"value":"click","count":42}"#),
        "{text}"
    );
}

/// `F` narrows the messages to the selected node's; nothing is lost by it.
#[test]
fn the_messages_of_one_node() {
    let (mut app, _etx, _irx) = test_app();
    app.on_event(Event::Registry(vec![
        node(KITCHEN, "kitchen", "climate"),
        node(GREENHOUSE, "greenhouse", "climate"),
    ]));
    for topic in ["nodes/0x0000ab12", "nodes/0x0000cd34", "gateway/stats"] {
        app.on_event(message(MqttDir::Out, topic, "{}", true));
    }
    let seen = |app: &mut App| {
        let text = render(app);
        ["▲ nodes/0x0000ab12", "▲ nodes/0x0000cd34", "▲ gateway/stats"].map(|t| text.contains(t))
    };
    assert_eq!(seen(&mut app), [true; 3]);
    press(&mut app, KeyCode::Char('f'));
    assert_eq!(seen(&mut app), [true, false, false]);
    assert!(render(&mut app).contains("only kitchen"));
    press(&mut app, KeyCode::Char('1'));
    press(&mut app, KeyCode::Down);
    assert_eq!(seen(&mut app), [false, true, false], "it follows the selection");
    press(&mut app, KeyCode::F(7));
    assert_eq!(seen(&mut app), [true; 3]);
    assert_eq!(app.messages.iter().count(), 3);

    // What the radio says about a node is about the node.
    let tx = r#"{"dest":"0x0000ab12","item":3,"outcome":"delivered","ack_rssi":-61,"ts":1}"#;
    app.on_event(message(MqttDir::Out, "radio/tx", tx, false));
    let radio = |app: &mut App| render(app).contains("▲ radio/tx");
    press(&mut app, KeyCode::F(7));
    assert!(!radio(&mut app), "greenhouse is selected");
    app.select(KITCHEN);
    assert!(radio(&mut app));
}

/// A held view stays where it is when the filter changes.
#[test]
fn the_filter_does_not_let_go_of_a_held_view() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('4'));
    press(&mut app, KeyCode::Char(' '));
    press(&mut app, KeyCode::PageUp);
    assert!(render(&mut app).contains(" held, ↓ "));
    for _ in 0..2 {
        press(&mut app, KeyCode::Char('f'));
        assert!(app.messages.held());
        let text = render(&mut app);
        assert!(
            text.contains(" held, ↓ ") && text.contains(" Esc  Follow"),
            "{text}"
        );
    }
    press(&mut app, KeyCode::Esc);
    assert!(app.messages.live() && app.focus == Pane::Messages);
    assert!(render(&mut app).contains(" Esc  Nodes"));
}

#[test]
fn clearing_is_for_the_pane_with_the_focus() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('4'));
    press(&mut app, KeyCode::Char('c'));
    assert!(app.messages.is_empty() && !app.log.is_empty());
    press(&mut app, KeyCode::Char('5'));
    press(&mut app, KeyCode::F(8));
    assert!(app.log.is_empty());
}

/// A click presses a key of the bar, chooses a node, an entry of a dialog; with the mouse given
/// to the terminal it does nothing.
#[test]
fn the_mouse() {
    let mut app = busy();
    render(&mut app);
    let (row, addr) = app.places.nodes[1];
    click(&mut app, row.x + 5, row.y);
    assert_eq!((app.selected, addr), (Some(GREENHOUSE), GREENHOUSE));
    let text = render(&mut app);
    let bar = text.lines().last().unwrap();
    let pair = bar[..bar.find("Pair a node").unwrap()].chars().count() as u16;
    click(&mut app, pair, 35);
    assert!(matches!(app.modal, Some(Modal::PairMenu { selected: 0 })));
    render(&mut app);
    let (entry, _) = app.places.choices[2];
    click(&mut app, entry.x + 3, entry.y);
    assert!(matches!(app.modal, Some(Modal::PairPorts { .. })));
    press(&mut app, KeyCode::Esc);
    app.mouse = false;
    click(&mut app, pair, 35);
    assert!(app.modal.is_none());
}

/// The help is higher than a classic terminal: it scrolls, by the keys and the wheel.
#[test]
fn the_whole_help_can_be_read() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('?'));
    let mut seen = render_sized(&mut app, 80, 24);
    let down = MouseEvent {
        kind: MouseEventKind::ScrollDown,
        column: 0,
        row: 0,
        modifiers: KeyModifiers::NONE,
    };
    for _ in 0..40 {
        on_mouse(&mut app, down);
        seen.push_str(&render_sized(&mut app, 80, 24));
    }
    for (group, keys) in dialogs::KEYS {
        assert!(seen.contains(group), "{group}");
        assert!(keys.iter().all(|(_, what)| seen.contains(what)), "{group}");
    }
}

/// How a node is doing can be told without the colours, too.
#[test]
fn a_node_that_is_silent_has_another_sign() {
    let mut app = busy();
    let healths = [Health::Good, Health::Late, Health::Lost, Health::Unknown];
    for (node, health) in app.nodes.iter_mut().zip(healths) {
        node.view.health = health;
    }
    let text = render(&mut app);
    for (name, mark) in [("kitchen", '●'), ("lights", '·')] {
        let mut rows = text.lines().filter(|l| l.starts_with('│'));
        let row = rows.find(|l| l.contains(name)).unwrap();
        assert!(row.contains(mark), "{row}");
    }
    assert!(text.contains('◐') && text.contains('○'), "{text}");
}

/// No size of the terminal and no text breaks the drawing: a wide character in a pane one column
/// wide did.
#[test]
fn every_size_is_drawn() {
    let modals: [fn() -> Option<Modal>; 5] = [
        || None,
        || Some(Modal::Help),
        || Some(Modal::PairMenu { selected: 2 }),
        || {
            Some(Modal::Rename {
                node: KITCHEN,
                field: Field::new("温度温度"),
                fresh: true,
                error: None,
            })
        },
        || {
            Some(Modal::Waiting {
                node: KITCHEN,
                chosen: Some(Waits::Command(10)),
            })
        },
    ];
    for (w, h) in (1..14).flat_map(|w| (1..12).map(move |h| (w, h))) {
        for pane in Pane::ALL {
            let mut app = busy();
            app.set_focus(pane);
            app.zoom = w % 2 == 0;
            for text in ["温度温度温", "a, b, 温", "\u{1b}[2J\t"] {
                app.dialog_push(KITCHEN, ShellLine::Text(text.into()));
                app.push_log(text);
                app.on_event(message(MqttDir::Out, text, text, true));
                app.say(Tone::Bad, text);
            }
            for modal in modals {
                app.modal = modal();
                render_sized(&mut app, w, h);
            }
        }
    }
}

/// Whatever is pressed, clicked and pasted while the gateway goes on, nothing panics.
#[test]
fn any_key_at_any_time() {
    for run in 0..25 {
        let mut user = RandomUser::new(run);
        let mut app = busy();
        for _ in 0..200 {
            let (w, h) = (1 + user.below(150), 1 + user.below(45));
            if user.below(3) > 0 {
                app.seen.read_at_once(app.modal.as_ref());
            }
            match user.below(16) {
                0 => on_mouse(&mut app, user.mouse(w, h)),
                1 => on_paste(&mut app, user.text()),
                2 => app.on_event(without_kitchen()),
                3 => app.on_event(Event::Registry(vec![kitchen()])),
                4 => answer(
                    &mut app,
                    Ok(serde_json::json!({ "addr": kitchen_addr(), "key": "00" })),
                ),
                5 => answer(&mut app, Err(ErrorCode::NoAnswer.into())),
                _ => {
                    let (code, mods) = user.key();
                    on_key(&mut app, code, mods);
                }
            }
            // The boards on this computer are not for a test.
            if let Some(Modal::PairPorts { ports, .. }) = &mut app.modal {
                ports.clear();
            }
            if user.below(4) == 0 {
                render_sized(&mut app, w, h);
            }
        }
    }
}

#[test]
fn json_payloads_are_coloured_and_never_changed() {
    let raw = r#"{"k":"v","n":-1.5e3,"b":true,"z":null,"e":"\"x"}"#;
    let spans = json_spans(raw.as_bytes());
    let texts: Vec<&str> = spans.iter().map(|s| s.content.as_ref()).collect();
    for part in ["\"k\"", "\"v\"", "-1.5e3", "true", "null"] {
        assert!(texts.contains(&part), "{part}");
    }
    assert_eq!(texts.concat(), raw);
    let color = |part: &str| spans.iter().find(|s| s.content == part).unwrap().style.fg;
    assert_ne!(color("\"k\""), color("\"v\""), "a key is not a value");
    // Cut off, not JSON, not text: still shown, all of it.
    for odd in ["{\"a", "\"ž\\", "ahoj ž 1", ""] {
        let text: String = json_spans(odd.as_bytes())
            .iter()
            .map(|s| s.content.to_string())
            .collect();
        assert_eq!(text, if odd.is_empty() { "(cleared)" } else { odd });
    }
    assert!(json_spans(&[0xFF, 0xFE])[0].content.contains("binary"));
}

// ---- the frames (`crate::snapshot`: the screen and its styles) ----
//
// Whole frames of a gateway at work, compared with the `.snap` files in `snapshots/`. A frame
// that changes fails its test and leaves a `.snap.new` beside the old one to compare
// (`crate::snapshot` says how to accept it).

/// A classic terminal (two panes), the smallest one with all six, and a wide one.
const SIZES: [(u16, u16); 3] = [(80, 24), (100, 30), (200, 45)];

fn check(name: &str, app: &mut App, sizes: &[(u16, u16)]) {
    for &(w, h) in sizes {
        let frame = crate::snapshot::shoot(w, h, |f| draw::ui(f, app));
        insta::assert_snapshot!(format!("gateway_{name}_{w}x{h}"), frame);
    }
}

#[test]
fn snapshot_empty() {
    check("empty", &mut test_app().0, &SIZES[..2]);
}

#[test]
fn snapshot_busy() {
    check("busy", &mut busy(), &SIZES);
}

/// The focus elsewhere: the selected value, the prompt with its hint.
#[test]
fn snapshot_values_and_shell() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('2'));
    app.value = Some("led".into());
    check("values", &mut app, &SIZES[..2]);
    app.set_focus(Pane::Shell);
    type_in(&mut app, "system settings set heartbeat=600");
    check("shell", &mut app, &SIZES[..2]);
}

/// The zoomed messages, held and narrowed to one node.
#[test]
fn snapshot_messages_held() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('f'));
    press(&mut app, KeyCode::Char('z'));
    press(&mut app, KeyCode::Char(' '));
    check("messages_held", &mut app, &SIZES[..2]);
}

/// The radio's chart with the focus, whose legend is on its lower edge; and a name refused.
#[test]
fn snapshot_radio_and_refusal() {
    let mut app = busy();
    press(&mut app, KeyCode::Char('6'));
    check("radio", &mut app, &SIZES[..2]);
    app.modal = Some(Modal::Rename {
        node: KITCHEN,
        field: Field::new(""),
        fresh: false,
        error: Some("Type a name, or press Esc.".into()),
    });
    check("rename_refused", &mut app, &SIZES[..1]);
}

/// The chart of the kitchen's temperature is open: a warm afternoon with a window opened once.
fn afternoon(app: &mut App) {
    let mut course = course::Course::default();
    let now = Instant::now();
    for i in 0..90u64 {
        let minutes = i as f64;
        let warm = 21.0 + 2.4 * (minutes / 28.0).sin() - if (52..58).contains(&i) { 1.8 } else { 0.0 };
        // Off the borders of the columns, so that the time the test takes moves nothing.
        let at = now - Duration::from_secs((89 - i) * 60 + 30);
        course.push(at, (warm * 100.0).round() / 100.0);
    }
    let readings = app.readings.get_mut(&KITCHEN).unwrap();
    readings.get_mut("temperature/climate").unwrap().course = course;
    app.modal = Some(Modal::Course {
        node: KITCHEN,
        prop: Table::standard_named("climate")
            .unwrap()
            .prop_named("temperature/climate")
            .unwrap(),
    });
}

#[test]
fn snapshot_course() {
    let mut app = busy();
    afternoon(&mut app);
    check("course", &mut app, &SIZES[..1]);
}

/// The dialogs, over the screen of two sizes. (The key's own dialog and the wait for a cable
/// count down on the wall clock, so they are left out.)
#[test]
fn snapshot_dialogs() {
    let effect = Table::standard_named("actuator")
        .unwrap()
        .prop_named("strip-effect")
        .unwrap();
    let period = Table::standard_named("climate")
        .unwrap()
        .prop_named("sample-period")
        .unwrap();
    let color = Table::standard_named("actuator")
        .unwrap()
        .prop_named("strip-color")
        .unwrap();
    // A field somebody has typed in.
    let typed = |text: &str| {
        let mut field = Field::new("");
        for c in text.chars() {
            field.key(KeyCode::Char(c), KeyModifiers::NONE, 16);
        }
        field
    };
    let run = |failed: Option<&str>| Modal::PairRun {
        port: "/dev/cu.usbserial-2130".into(),
        steps: vec![
            "looking at the board".into(),
            "node climate found".into(),
            "installing the key".into(),
        ],
        failed: failed.map(Into::into),
    };
    for (name, modal) in [
        ("help", Modal::Help),
        ("quit", Modal::Quit),
        ("remove", Modal::Remove(KITCHEN)),
        ("pair_menu", Modal::PairMenu { selected: 1 }),
        ("pair_run", run(None)),
        (
            "pair_failed",
            run(Some("the node did not answer (is it a TOWER radio app?)")),
        ),
        (
            "waiting",
            Modal::Waiting {
                node: KITCHEN,
                chosen: Some(Waits::Command(10)),
            },
        ),
        (
            "rename",
            Modal::Rename {
                node: KITCHEN,
                field: Field::new("pantry"),
                fresh: true,
                error: None,
            },
        ),
        (
            "pair_ports",
            Modal::PairPorts {
                ports: vec![
                    port(
                        "/dev/cu.usbserial-140",
                        Some("hio-core-module-2416969388"),
                        (0x0403, 0x6015),
                    ),
                    port(
                        "/dev/cu.usbmodem1201",
                        Some("hio-core-module-r1-0123456789ABCDEF01234567"),
                        tower_host::port::NATIVE_USB_CONSOLE,
                    ),
                    port("/dev/cu.usbserial-7", None, (0x10c4, 0xea60)),
                ],
                selected: Some(1),
            },
        ),
        (
            "choose",
            Modal::Choose {
                node: LIGHTS,
                prop: effect,
                selected: 2,
            },
        ),
        (
            "enter",
            Modal::Enter {
                node: KITCHEN,
                prop: period,
                field: typed("0"),
                error: Some("Report period takes 5 to 86400 s, whole, not \"0\"".into()),
            },
        ),
        (
            "enter_color",
            Modal::Enter {
                node: LIGHTS,
                prop: color,
                field: typed("#ff8000"),
                error: None,
            },
        ),
    ] {
        let mut app = busy();
        app.modal = Some(modal);
        check(name, &mut app, &SIZES[..1]);
    }
}
