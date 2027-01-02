//! The console through a whole service, on a [`Desk`] with one board that a test unplugs and lets speak.

use std::sync::{Mutex, MutexGuard};

use tower_host::console::{LogSaid, ShellSaid};
use tower_mqtt::bridge::{Bridge, BridgeConfig, StartError};
use tower_mqtt::serial::tap;
use tower_protocol::msg::{
    Candidate, CandidateKind, Hello, Level, Log, ShellCompletions, ShellResponse, ShellResult,
};
use tower_protocol::{FrameDecoder, MAX_WIRE, Msg, MsgType, decode_msg, encode_frame};

use super::*;
use crate::devices::{Described, DeviceError};
use crate::{Paths, Service, ServiceConfig, ServiceHandle};

const PORT: &str = "/dev/cu.usbserial-1";
const ELSEWHERE: &str = "/dev/cu.usbserial-2";
const SERIAL: &str = "hio-core-module-2416969388";

/// The board: what it sends is in `says`, and it answers every command and every Tab.
struct FakeBoard {
    /// Where it is plugged in.
    port: Option<&'static str>,
    says: Vec<u8>,
    seq: u16,
    session: u32,
    /// Another program has its port open.
    taken: bool,
    /// How many consoles are open on it now, and were in all.
    open: usize,
    opened: usize,
}

impl FakeBoard {
    fn say<T: Serialize>(&mut self, mt: MsgType, payload: &T) {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame(mt, self.seq, payload, &mut buf).unwrap();
        self.seq += 1;
        self.says.extend_from_slice(&buf[..n]);
    }

    fn start(&mut self) {
        self.seq = 0;
        self.session += 1;
        let hello = Hello {
            firmware_name: "radio_climate",
            firmware_version: "v1",
            session_id: self.session,
        };
        self.say(MsgType::Hello, &hello);
    }

    fn log(&mut self, message: &str) {
        let log = Log {
            level: Level::Info,
            uptime_us: 1,
            module: "app",
            message,
        };
        self.say(MsgType::Log, &log);
    }

    fn answer(&mut self, inner: &[u8]) {
        match decode_msg(inner).unwrap().1 {
            Msg::ShellCommand(c) => {
                let text = format!("ran {}\n", c.line);
                let answer = ShellResponse {
                    cmd_id: c.cmd_id,
                    chunk: 0,
                    end: Some(ShellResult::Ok),
                    text: &text,
                };
                self.say(MsgType::ShellResponse, &answer);
            }
            Msg::ShellComplete(c) if c.line.starts_with('?') => {}
            Msg::ShellComplete(c) => {
                let candidate = Candidate {
                    text: "system",
                    kind: CandidateKind::Menu,
                };
                let found = ShellCompletions {
                    req_id: c.req_id,
                    token_start: 0,
                    common_prefix: "system",
                    candidates: [candidate].into_iter().collect(),
                    more: false,
                };
                self.say(MsgType::ShellCompletions, &found);
            }
            other => panic!("{other:?}"),
        }
    }
}

struct Desk(Mutex<FakeBoard>);

impl Desk {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(FakeBoard {
            port: Some(PORT),
            says: Vec::new(),
            seq: 0,
            session: 0,
            taken: false,
            open: 0,
            opened: 0,
        })))
    }

    fn board(&self) -> MutexGuard<'_, FakeBoard> {
        self.0.lock().unwrap()
    }
}

struct Plug {
    desk: Arc<Desk>,
    port: String,
    dec: FrameDecoder,
}

impl Read for Plug {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut board = self.desk.board();
        if board.port != Some(&*self.port) {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if board.says.is_empty() {
            drop(board);
            std::thread::sleep(Duration::from_millis(1));
            return Err(io::ErrorKind::TimedOut.into());
        }
        let n = board.says.len().min(buf.len());
        buf[..n].copy_from_slice(&board.says[..n]);
        board.says.drain(..n);
        Ok(n)
    }
}

impl Write for Plug {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        for &b in buf {
            if let Some(inner) = self.dec.push(b) {
                self.desk.board().answer(inner);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Cable for Plug {
    fn reset(&mut self) -> io::Result<()> {
        self.desk.board().start();
        Ok(())
    }
}

impl Drop for Plug {
    fn drop(&mut self) {
        self.desk.board().open -= 1;
    }
}

struct OnDesk(Arc<Desk>);

impl Usb for OnDesk {
    fn ports(&self) -> Result<Vec<Port>, String> {
        let port = self.0.board().port.map(|name| Port {
            name: name.into(),
            usb: true,
            usb_serial: Some(SERIAL.into()),
            usb_id: None,
        });
        Ok(port.into_iter().collect())
    }

    /// Like a real one it needs the port for itself.
    fn describe(&self, _port: &str) -> Result<Described, DeviceError> {
        assert_eq!(self.0.board().open, 0, "the console gave the port up");
        Ok(Described::Silent)
    }

    fn console(&self, port: &str) -> Result<Box<dyn Cable>, OpenError> {
        let mut board = self.0.board();
        if board.taken {
            return Err(OpenError {
                port: port.into(),
                kind: OpenErrorKind::Busy,
                reason: "taken".into(),
            });
        }
        board.open += 1;
        board.opened += 1;
        Ok(Box::new(Plug {
            desk: self.0.clone(),
            port: port.into(),
            dec: FrameDecoder::new(),
        }))
    }

    fn start(&self, _: &str, _: BridgeConfig, _: &Sender<HubMsg>) -> Result<Bridge, StartError> {
        unreachable!("no dongle is chosen")
    }
}

struct Rig {
    hub: ServiceHandle,
    desk: Arc<Desk>,
    service: Service,
    _folder: tempfile::TempDir,
}

fn rig() -> Rig {
    let folder = tempfile::tempdir().unwrap();
    let desk = Desk::new();
    let config = ServiceConfig::test(Paths::at(folder.path()));
    let service = Service::start_with(config, Arc::new(OnDesk(desk.clone()))).unwrap();
    Rig {
        hub: service.handle(),
        desk,
        service,
        _folder: folder,
    }
}

impl Rig {
    fn opened() -> Self {
        let rig = rig();
        rig.hub.open_console(PORT).unwrap();
        rig.until_link(&ConsoleLink::Cable);
        rig
    }

    fn console(&self) -> Option<ConsoleState> {
        self.hub.state().snapshot().console
    }

    fn until(&self, what: &str, done: impl Fn(&Self) -> bool) {
        let begun = Instant::now();
        while !done(self) {
            assert!(
                begun.elapsed() < Duration::from_secs(10),
                "waited for {what}: {:?}, {:?}",
                self.console(),
                self.lines()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn until_link(&self, link: &ConsoleLink) {
        self.until(&format!("{link:?}"), |r| {
            r.console().is_some_and(|c| c.link == *link)
        });
    }

    fn until_said(&self, said: &str) {
        self.until(said, |r| r.lines().iter().any(|l| l == said));
    }

    /// The lines in short.
    fn lines(&self) -> Vec<String> {
        let line = |l: ConsoleLine| match l.said {
            Said::Log(LogSaid::Record { message, .. }) => message,
            Said::Log(LogSaid::Connected { session, .. }) => format!("connected {session}"),
            Said::Log(LogSaid::Started { session, .. }) => format!("started {session}"),
            Said::Log(LogSaid::Moved { port }) => format!("moved {port}"),
            Said::Shell(ShellSaid::Sent { line }) => format!("> {line}"),
            Said::Shell(ShellSaid::Text { text, .. }) => text,
            other => format!("{other:?}"),
        };
        let lines = self.hub.state().console_lines(None);
        lines.into_iter().map(line).collect()
    }
}

#[test]
fn a_board_is_read_and_answers() {
    let rig = Rig::opened();
    {
        let mut board = rig.desk.board();
        board.start();
        board.log("hello");
    }
    rig.until_said("hello");
    assert_eq!(rig.lines(), ["connected 1", "hello"]);
    let firmware = rig.console().unwrap().firmware.unwrap();
    assert_eq!(
        (firmware.name.as_str(), firmware.session),
        ("radio_climate v1", 1)
    );

    rig.hub.console_run("system status").unwrap();
    rig.until_said("ran system status");
    let found = rig.hub.console_complete("sys", 3).unwrap().unwrap();
    assert_eq!((found.common.as_str(), found.items[0].then), ("system", " "));
    let long = "x".repeat(300);
    assert_eq!(rig.hub.console_run(&long), Err(Error::LineTooLong));

    rig.hub.console_restart().unwrap();
    rig.until_said("started 2");
    rig.until("the start's end", |r| r.console().unwrap().starting.is_none());

    // The numbers go on over a clear, and a window that reloads asks for what it does not have.
    let last = rig.hub.state().console_lines(None).last().unwrap().seq;
    rig.hub.clear_console().unwrap();
    assert!(rig.lines().is_empty());
    rig.desk.board().log("more");
    rig.until_said("more");
    assert_eq!(rig.hub.state().console_lines(Some(last))[0].seq, last + 1);
    assert!(rig.hub.state().console_lines(Some(last + 1)).is_empty());
}

#[test]
fn a_chatty_board_does_not_push_out_the_shells_answers() {
    let print = |n: u64| (n, Said::Log(LogSaid::Lost { records: 1 }));
    let mut log = ConsoleLog::default();
    log.push(vec![
        print(0),
        (0, Said::Shell(ShellSaid::Sent { line: "help".into() })),
    ]);
    log.push((0..CONSOLE_LINES as u64).map(print).collect());
    let lines = log.since(None);
    assert_eq!(lines.len(), CONSOLE_LINES + 1);
    assert_eq!((lines[0].seq, lines[1].seq), (2, 3));
    assert!(matches!(lines[0].said, Said::Shell(_)));
}

/// A line of the console as the window gets it.
#[test]
fn a_line_is_one_flat_object() {
    let line = ConsoleLine {
        seq: 7,
        ts_ms: 1000,
        said: Said::Shell(ShellSaid::Sent { line: "help".into() }),
    };
    let json = serde_json::to_value(&line).unwrap();
    let wanted = serde_json::json!({"seq": 7, "ts_ms": 1000, "kind": "sent", "line": "help"});
    assert_eq!(json, wanted);
}

#[test]
fn it_steps_aside_for_another_action_and_comes_back() {
    let rig = Rig::opened();
    assert_eq!(rig.hub.describe_device(PORT), Ok(Described::Silent));
    rig.until("the port again", |r| r.desk.board().opened == 2);
    rig.desk.board().log("after");
    rig.until_said("after");

    // An action that takes long is named, and the board's first words after it are heard.
    let ports = rig.hub.state().ports.clone();
    let flash = Action::Flash("blinky".into());
    let claim = ports.claim_within(PORT, flash, Duration::ZERO).ok().unwrap();
    rig.until_link(&ConsoleLink::Aside {
        action: "flash",
        image: Some("blinky".into()),
    });
    assert_eq!(rig.hub.console_run("help"), Err(Error::ConsoleDown));
    rig.desk.board().start();
    drop(claim);
    rig.until_said("connected 1");
}

#[test]
fn it_follows_the_board_into_another_socket() {
    let rig = Rig::opened();
    rig.desk.board().port = None;
    rig.until_link(&ConsoleLink::Unplugged);
    assert_eq!(rig.hub.console_complete("sys", 3), Err(Error::ConsoleDown));
    rig.desk.board().port = Some(ELSEWHERE);
    rig.until_link(&ConsoleLink::Cable);
    assert_eq!(rig.console().unwrap().port, ELSEWHERE);
    assert_eq!(rig.lines(), [format!("moved {ELSEWHERE}")]);
}

#[test]
fn a_port_another_program_has_is_tried_again() {
    let rig = rig();
    rig.desk.board().taken = true;
    rig.hub.open_console(PORT).unwrap();
    rig.until("the refusal", |r| {
        matches!(r.console().unwrap().link, ConsoleLink::Busy { .. })
    });
    rig.desk.board().taken = false;
    rig.until_link(&ConsoleLink::Cable);
}

#[test]
fn a_closed_console_frees_its_port_and_keeps_its_lines() {
    let rig = Rig::opened();
    rig.desk.board().log("hello");
    rig.until_said("hello");
    // It answers whoever waits for the board.
    let hub = rig.hub.clone();
    let waiting = std::thread::spawn(move || hub.console_complete("?", 1));
    std::thread::sleep(Duration::from_millis(100));
    rig.hub.close_console().unwrap();
    assert_eq!(waiting.join().unwrap(), Err(Error::NoConsole));
    assert_eq!(rig.console(), None);
    assert_eq!(rig.hub.console_run("help"), Err(Error::NoConsole));
    rig.until("a free port", |r| r.desk.board().open == 0);
    assert_eq!(rig.lines(), ["hello"]);

    let unknown = rig.hub.open_console("/dev/none").unwrap_err();
    assert_eq!(unknown.code(), "unplugged");

    // The service's end closes the port before it answers.
    rig.hub.open_console(PORT).unwrap();
    rig.until_link(&ConsoleLink::Cable);
    assert!(rig.service.shutdown(Duration::from_secs(5)));
    assert_eq!(rig.desk.board().open, 0);
}

/// On the gateway's dongle the console hears what the gateway's serial thread tells it, and it lets go
/// when the gateway ends.
#[test]
fn the_gateways_dongle_is_heard_through_the_gateway() {
    let (hub, news) = mpsc::channel();
    let (asks, asked) = mpsc::channel();
    let (gateway, tapped) = tap();
    let mut console = Console {
        board: Board {
            port: PORT.into(),
            usb_serial: Some(SERIAL.into()),
            kind: BoardKind::RadioDongle,
        },
        generation: 1,
        usb: Arc::new(OnDesk(Desk::new())),
        ports: Arc::default(),
        hub,
        asks: asked,
        ended: false,
        session: Session::new(),
        link: ConsoleLink::Opening,
        tab: None,
        said: Vec::new(),
        told: None,
        batch: Instant::now(),
    };
    let thread = std::thread::spawn(move || {
        console.on_gateway(tapped);
        console
    });
    let links = |wanted: &ConsoleLink| {
        let begun = Instant::now();
        while begun.elapsed() < Duration::from_secs(10) {
            if let Ok(HubMsg::ConsoleSaid { state, .. }) = news.recv_timeout(Duration::from_secs(1))
                && state.link == *wanted
            {
                return true;
            }
        }
        false
    };
    gateway.heard.send(Heard::Up(PORT.into())).unwrap();
    assert!(links(&ConsoleLink::Gateway));
    let (reply, sent) = mpsc::channel();
    let line = "help".to_string();
    asks.send(Ask::Run { line, reply }).unwrap();
    assert_eq!(sent.recv().unwrap(), Ok(()));
    let frame = gateway.frames.recv().unwrap();
    let mut dec = FrameDecoder::new();
    let inner = frame.iter().find_map(|&b| dec.push(b).map(<[u8]>::to_vec));
    assert!(matches!(decode_msg(&inner.unwrap()), Ok((_, Msg::ShellCommand(c))) if c.line == "help"));
    gateway.heard.send(Heard::Down).unwrap();
    assert!(links(&ConsoleLink::Unplugged));
    drop(gateway);
    assert!(!thread.join().unwrap().link.is_up());
}

/// One line of the service itself, while somebody types in the console beside it: only the answer to it
/// counts, and a failure is told in the board's words.
#[test]
fn a_line_is_run_beside_the_console() {
    let answer = |cmd_id, end, text| {
        let mut wire = [0u8; MAX_WIRE];
        let said = ShellResponse {
            cmd_id,
            chunk: 0,
            end,
            text,
        };
        let n = encode_frame(MsgType::ShellResponse, 0, &said, &mut wire).unwrap();
        let mut dec = FrameDecoder::new();
        let frame = wire[..n].iter().find_map(|&b| dec.push(b).map(<[u8]>::to_vec));
        Heard::Frame(frame.unwrap())
    };
    let run = |heard: Vec<Heard>| {
        let (gateway, mut tapped) = tap();
        for said in heard {
            gateway.heard.send(said).unwrap();
        }
        let asked = gateway.frames;
        drop(gateway.heard);
        (
            run_line(&mut tapped, "system settings set band=us915"),
            asked.try_iter().count(),
        )
    };
    let up = || Heard::Up(PORT.into());
    let others = || answer(1, Some(ShellResult::Failed), "not for us");
    let ok = answer(LINE_ID, Some(ShellResult::Ok), "");
    assert_eq!(run(vec![up(), others(), ok]), (Ok(()), 1));
    let refused = vec![
        up(),
        answer(LINE_ID, None, "no such "),
        answer(LINE_ID, Some(ShellResult::Failed), "setting\n"),
    ];
    let why = DeviceError::Failed("no such setting".into());
    assert_eq!(run(refused), (Err(why.into()), 1));
    assert_eq!(run(vec![Heard::Down]), (Err(Error::SerialDown), 0));
    assert_eq!(run(vec![up()]).0, Err(Error::SerialDown), "the gateway ended");
}
