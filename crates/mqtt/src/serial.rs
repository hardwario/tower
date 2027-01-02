//! The gateway's serial thread: owns the dongle's port (sole reader AND writer;
//! serial handles don't share), decodes target→host frames into owned
//! [`SerialMsg`]s for the engine, and drains the engine's outbound frame queue between
//! reads (≤10 ms latency at [`READ_TIMEOUT`]). The first open already happened in `bridge.rs`
//! (startup verification), so this thread never invents the "first open is fatal"
//! policy: it inherits an open, verified link, which finds the dongle again when its cable was out
//! (`tower_host::link`).
//!
//! A console may listen in ([`Tap`]): the port has one owner, so whoever wants the dongle's own shell and
//! log while its gateway runs gets them through here.

use std::io::Write;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};

use tower_protocol::{Error, FrameDecoder, Msg, decode_msg};

use crate::engine::{Input, SerialMsg, Uplink};
use tower_host::link::{Link, Reopen};
use tower_host::session::{Mismatch, read_some};

/// What the engine hands the serial thread.
#[derive(Debug)]
pub enum Outbound {
    /// Write one pre-encoded frame to the dongle.
    Frame(Vec<u8>),
    /// Pulse the dongle's reset line (the modem lines, as `tower reset` does): a hardware reboot.
    Reset,
    /// Let a console listen in, beside those that do.
    Tap(Tap),
}

/// The serial thread's end of a console on the running gateway's dongle: it gets every frame the dongle
/// sends, and its own frames go out between the engine's. Either end may hang up; the gateway does not
/// notice.
#[derive(Debug)]
pub struct Tap {
    pub heard: Sender<Heard>,
    pub frames: Receiver<Vec<u8>>,
}

/// The console's end of a [`Tap`].
#[derive(Debug)]
pub struct Tapped {
    /// Whether the link is up comes first. It hangs up when the gateway stops.
    pub heard: Receiver<Heard>,
    /// Encoded frames for the dongle. One sent while the link is down is dropped.
    pub frames: Sender<Vec<u8>>,
}

/// What a console on the gateway's dongle hears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    /// A frame from the dongle, its COBS framing taken off.
    Frame(Vec<u8>),
    /// The link is up, on this port.
    Up(String),
    Down,
}

/// Both ends of a console's line.
pub fn tap() -> (Tap, Tapped) {
    let (heard_tx, heard) = channel();
    let (frames, frames_rx) = channel();
    let tap = Tap {
        heard: heard_tx,
        frames: frames_rx,
    };
    (tap, Tapped { heard, frames })
}

/// The consoles that listen in: each is gone at the first sign that its other end is.
#[derive(Default)]
struct Listeners(Vec<Tap>);

impl Listeners {
    fn tell(&mut self, heard: &Heard) {
        self.0.retain(|tap| tap.heard.send(heard.clone()).is_ok());
    }

    /// The next frame one of them has for the dongle.
    fn frame(&mut self) -> Option<Vec<u8>> {
        let mut next = None;
        self.0.retain(|tap| {
            if next.is_some() {
                return true;
            }
            let frame = tap.frames.try_recv();
            let gone = matches!(frame, Err(TryRecvError::Disconnected));
            next = frame.ok();
            !gone
        });
        next
    }

    fn up(&mut self, port: &str) {
        // What they sent while the link was down is late.
        while self.frame().is_some() {}
        self.tell(&Heard::Up(port.to_string()));
    }

    /// Take one in: it hears first how the link is, which the others know.
    fn add(&mut self, tap: Tap, link: Heard) {
        // What it sent before it knew is as late.
        while tap.frames.try_recv().is_ok() {}
        if tap.heard.send(link).is_ok() {
            self.0.push(tap);
        }
    }
}

/// Decode one inner frame into an owned engine message (`None` = not engine-relevant).
pub fn to_serial_msg(inner: &[u8]) -> Option<SerialMsg> {
    let msg = match decode_msg(inner) {
        Ok((_seq, msg)) => msg,
        // Should be impossible after startup verification, but a mid-session reflash to a
        // firmware built from another checkout surfaces exactly here: every one of its frames
        // carries another schema tag and is refused before its payload is read. Reported as
        // `Foreign` (rate-limited by [`schema_gate`]); its Hello names the firmware.
        Err(Error::SchemaMismatch { got }) => {
            return Some(SerialMsg::Foreign(Mismatch::from_frame(got, inner)));
        }
        Err(_) => return None,
    };
    Some(match msg {
        Msg::Hello(h) => SerialMsg::Hello {
            firmware_name: h.firmware_name.to_string(),
            firmware_version: h.firmware_version.to_string(),
            session_id: h.session_id,
        },
        Msg::Log(l) => SerialMsg::Log {
            line: format!(
                "[{:5}.{:03}] {} {}: {}",
                l.uptime_us / 1_000_000,
                (l.uptime_us % 1_000_000) / 1000,
                level_tag(l.level),
                l.module,
                l.message
            ),
        },
        Msg::Print(p) => SerialMsg::Log {
            line: p.text.trim_end().to_string(),
        },
        Msg::Uplink(u) => SerialMsg::Uplink(Uplink {
            node_addr: u.node_addr,
            counter: u.counter,
            rssi: u.rssi,
            lqi: u.lqi,
            data: u.data.to_vec(),
        }),
        Msg::MgmtResponse(m) => SerialMsg::Mgmt {
            req_id: m.req_id,
            chunk: m.chunk,
            end: m.end,
            data: m.data.to_vec(),
        },
        Msg::GatewayEvent(event) => SerialMsg::Gateway(event),
        Msg::Dropped(d) => SerialMsg::Dropped(d.count),
        // Shell/completions traffic belongs to a console ([`Tap`]), not the gateway; the
        // host→target types never arrive here.
        _ => return None,
    })
}

/// The mid-session lockstep gate in front of the engine. A device built from another checkout
/// sends nothing but [`SerialMsg::Foreign`]s (each of its frames is refused for its tag, never
/// decoded): forward the first one, and later only those that name the firmware (its `Hello`,
/// e.g. after a reboot), so the engine reports the mismatch instead of a line per frame. A
/// matching `Hello` (reflashed from this checkout) re-arms it. `foreign` is the serial loop's
/// state, kept across reconnects.
pub fn schema_gate(foreign: &mut bool, msg: SerialMsg) -> Option<SerialMsg> {
    match msg {
        SerialMsg::Foreign(ref m) => {
            let first = !*foreign;
            *foreign = true;
            (first || m.device.is_some()).then_some(msg)
        }
        SerialMsg::Hello { .. } => {
            *foreign = false;
            Some(msg)
        }
        _ => Some(msg),
    }
}

fn level_tag(l: tower_protocol::msg::Level) -> &'static str {
    use tower_protocol::msg::Level;
    match l {
        Level::Error => "ERROR",
        Level::Warn => "WARN ",
        Level::Info => "INFO ",
        Level::Debug => "DEBUG",
        Level::Trace => "TRACE",
    }
}

/// How long a read waits for the dongle before the engine's frames get their turn.
pub const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(10);

/// Run the serial loop over the open, verified `link` until either end of the engine hangs up.
pub fn run(mut link: Link, input: Sender<Input>, frames: Receiver<Outbound>) {
    let mut dec = FrameDecoder::new();
    let mut buf = [0u8; 512];
    let mut foreign = false;
    let mut listeners = Listeners::default();
    let down = |error: String, listeners: &mut Listeners| {
        listeners.tell(&Heard::Down);
        input.send(Input::SerialDown { error }).is_ok()
    };
    loop {
        // Outbound first: mgmt requests are latency-sensitive (the TUI is waiting). While the link is
        // down there is nothing to read, and the time until the next try passes here.
        loop {
            let next = if link.is_up() {
                frames.try_recv().or_else(|e| match e {
                    TryRecvError::Empty => listeners.frame().map(Outbound::Frame).ok_or(e),
                    TryRecvError::Disconnected => Err(e),
                })
            } else {
                frames.recv_timeout(link.retry_in()).map_err(|e| match e {
                    RecvTimeoutError::Timeout => TryRecvError::Empty,
                    RecvTimeoutError::Disconnected => TryRecvError::Disconnected,
                })
            };
            let done = match next {
                Ok(Outbound::Tap(tap)) => {
                    let now = match link.is_up() {
                        true => Heard::Up(link.port().to_string()),
                        false => Heard::Down,
                    };
                    listeners.add(tap, now);
                    continue;
                }
                // A frame issued while down is dropped (the engine's op timeout and its
                // resync-on-reconnect own the recovery story), and so is a reset: the reconnect finds
                // the dongle as it is.
                Ok(_) if !link.is_up() => continue,
                Ok(Outbound::Frame(frame)) => link
                    .write_all(&frame)
                    .and_then(|()| link.flush())
                    .map_err(|e| format!("write failed: {e}")),
                Ok(Outbound::Reset) => {
                    dec.reset();
                    link.reset().map_err(|e| format!("reset failed: {e}"))
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return, // engine gone: shut down
            };
            if let Err(error) = done {
                // Half a frame may have gone out: whatever failed, start over on a new handle.
                link.close();
                dec.reset();
                if !down(error, &mut listeners) {
                    return;
                }
            }
        }

        if !link.is_up() {
            if let Reopen::Up { moved } = link.reopen() {
                dec.reset();
                let port = link.port().to_string();
                if (moved && input.send(Input::SerialMoved { port }).is_err())
                    || input.send(Input::SerialUp).is_err()
                {
                    return;
                }
                listeners.up(link.port());
            }
            continue;
        }

        match read_some(&mut link, &mut buf) {
            Ok(n) => {
                for &b in &buf[..n] {
                    let Some(inner) = dec.push(b) else { continue };
                    listeners.tell(&Heard::Frame(inner.to_vec()));
                    if let Some(msg) = to_serial_msg(inner)
                        && let Some(msg) = schema_gate(&mut foreign, msg)
                        && input.send(Input::SerialFrame(msg)).is_err()
                    {
                        break; // engine gone: its last frames are still to be written, above
                    }
                }
            }
            Err(e) => {
                dec.reset();
                if !down(e.to_string(), &mut listeners) {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_host::mock::MockPort;

    use tower_protocol::mgmt::{MgmtResult, TxOutcome};
    use tower_protocol::msg::{
        self, Dropped, GatewayEvent, Hello, Level, Log, MgmtResponse, Print, ShellResponse, ShellResult,
    };
    use tower_protocol::{MAX_WIRE, MsgType, encode_frame};

    /// Encode a real wire frame with `encode_frame`, then deframe it back to the inner bytes
    /// `to_serial_msg` consumes (what `FrameDecoder::push` yields in the serial loop).
    fn inner_of<T: serde::Serialize>(mt: MsgType, payload: &T) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame(mt, 0, payload, &mut buf).unwrap();
        let mut dec = FrameDecoder::new();
        buf[..n]
            .iter()
            .find_map(|&b| dec.push(b).map(|s| s.to_vec()))
            .expect("one complete frame")
    }

    #[test]
    fn uplink_frame_maps_to_uplink() {
        let inner = inner_of(
            MsgType::Uplink,
            &msg::Uplink {
                node_addr: 0xAB12,
                counter: 42,
                rssi: -67,
                lqi: 30,
                data: &[1, 2, 3],
            },
        );
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Uplink(super::Uplink {
                node_addr,
                counter,
                rssi,
                lqi,
                data,
            }) => {
                assert_eq!((node_addr, counter, rssi, lqi), (0xAB12, 42, -67, 30));
                assert_eq!(data, vec![1, 2, 3]);
            }
            other => panic!("expected Uplink, got {other:?}"),
        }
    }

    #[test]
    fn mgmt_response_frame_maps_to_mgmt() {
        let inner = inner_of(
            MsgType::MgmtResponse,
            &MgmtResponse {
                req_id: 7,
                chunk: 1,
                end: Some(MgmtResult::Ok),
                data: &[9, 9],
            },
        );
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Mgmt {
                req_id,
                chunk,
                end,
                data,
            } => {
                assert_eq!((req_id, chunk, end), (7, 1, Some(MgmtResult::Ok)));
                assert_eq!(data, vec![9, 9]);
            }
            other => panic!("expected Mgmt, got {other:?}"),
        }
    }

    #[test]
    fn gateway_events_map_as_they_are() {
        for event in [
            GatewayEvent::Downlink {
                node_addr: 0xAB12,
                item: 5,
                outcome: TxOutcome::Delivered,
                ack_rssi: Some(-40),
            },
            GatewayEvent::ChannelRssi {
                channel: 2,
                rssi: -98,
            },
        ] {
            let inner = inner_of(MsgType::GatewayEvent, &event);
            match to_serial_msg(&inner).expect("engine-relevant") {
                SerialMsg::Gateway(got) => assert_eq!(got, event),
                other => panic!("expected Gateway, got {other:?}"),
            }
        }
    }

    #[test]
    fn print_frame_maps_to_trimmed_log() {
        let inner = inner_of(
            MsgType::Print,
            &Print {
                text: "hello world\n  ",
            },
        );
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Log { line } => assert_eq!(line, "hello world"),
            other => panic!("expected Log, got {other:?}"),
        }
    }

    #[test]
    fn log_frame_maps_to_formatted_log() {
        let inner = inner_of(
            MsgType::Log,
            &Log {
                level: Level::Info,
                uptime_us: 1_234_567,
                module: "radio",
                message: "up",
            },
        );
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Log { line } => {
                assert!(line.contains("INFO"), "{line}");
                assert!(line.ends_with("radio: up"), "{line}");
            }
            other => panic!("expected Log, got {other:?}"),
        }
    }

    #[test]
    fn hello_and_dropped_frames_map() {
        let inner = inner_of(
            MsgType::Hello,
            &Hello {
                firmware_name: "radio_gateway",
                firmware_version: "v0.1.0",
                session_id: 9,
            },
        );
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Hello {
                firmware_name,
                firmware_version,
                session_id,
            } => assert_eq!(
                (firmware_name.as_str(), firmware_version.as_str(), session_id),
                ("radio_gateway", "v0.1.0", 9)
            ),
            other => panic!("expected Hello, got {other:?}"),
        }
        let inner = inner_of(MsgType::Dropped, &Dropped { count: 4 });
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Dropped(n) => assert_eq!(n, 4),
            other => panic!("expected Dropped, got {other:?}"),
        }
    }

    /// A frame carrying schema `tag` instead of ours, deframed.
    fn tagged_inner_of<T: serde::Serialize>(tag: u16, mt: MsgType, payload: &T) -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = tower_protocol::encode_frame_with_tag(tag, mt, 0, payload, &mut buf).unwrap();
        let mut dec = FrameDecoder::new();
        buf[..n]
            .iter()
            .find_map(|&b| dec.push(b).map(|s| s.to_vec()))
            .expect("one complete frame")
    }

    #[test]
    fn a_dongle_from_another_checkout_is_reported_once_per_identity() {
        // A mid-session reflash to a firmware built from another checkout: every frame of it
        // maps to `Foreign` (never decoded). The gate forwards the first one and those that name
        // the firmware (its Hello), not one per frame; a Hello with our tag re-arms it.
        let foreign_tag = tower_protocol::CONSOLE_TAG ^ 0x0100;
        let hello = Hello {
            firmware_name: "radio_gateway",
            firmware_version: "v0.1.0",
            session_id: 10,
        };
        let foreign_hello = to_serial_msg(&tagged_inner_of(foreign_tag, MsgType::Hello, &hello)).unwrap();
        match &foreign_hello {
            SerialMsg::Foreign(m) => {
                assert_eq!(m.tag, foreign_tag);
                assert_eq!(m.device.as_deref(), Some("radio_gateway v0.1.0"));
            }
            other => panic!("expected Foreign, got {other:?}"),
        }
        let foreign_log = || {
            to_serial_msg(&tagged_inner_of(
                foreign_tag,
                MsgType::Dropped,
                &Dropped { count: 1 },
            ))
            .unwrap()
        };
        assert!(matches!(foreign_log(), SerialMsg::Foreign(ref m) if m.device.is_none()));

        let mut gate = false;
        assert!(
            schema_gate(&mut gate, foreign_log()).is_some(),
            "the first one is reported"
        );
        assert!(
            schema_gate(&mut gate, foreign_log()).is_none(),
            "then not per frame"
        );
        assert!(
            schema_gate(&mut gate, foreign_hello).is_some(),
            "a Hello names the firmware"
        );
        let matching = to_serial_msg(&inner_of(MsgType::Hello, &hello)).unwrap();
        assert!(matches!(matching, SerialMsg::Hello { .. }));
        assert!(schema_gate(&mut gate, matching).is_some());
        assert!(!gate, "a matching Hello re-arms the gate");
        assert!(schema_gate(&mut gate, foreign_log()).is_some());
    }

    #[test]
    fn non_engine_and_corrupt_frames_are_ignored() {
        // A ShellResponse belongs to `tower shell`, not the gateway → the `_ => None` arm.
        let inner = inner_of(
            MsgType::ShellResponse,
            &ShellResponse {
                cmd_id: 1,
                chunk: 0,
                end: Some(ShellResult::Ok),
                text: "hi",
            },
        );
        assert!(to_serial_msg(&inner).is_none());
        // A CRC-corrupt frame decodes to `Err(_)` → dropped (None).
        let mut inner = inner_of(
            MsgType::Log,
            &Log {
                level: Level::Info,
                uptime_us: 0,
                module: "m",
                message: "x",
            },
        );
        inner[5] ^= 0xFF; // flip a payload byte → CRC mismatch
        assert!(to_serial_msg(&inner).is_none());
    }

    /// What the thread tells the engine about a port that hands out `mock`, until the engine hangs up.
    fn told(mock: MockPort) -> Vec<Input> {
        let (input, inputs) = std::sync::mpsc::channel();
        let (frames, outbound) = std::sync::mpsc::channel();
        let link = Link::mock("/dev/ttyTEST", mock);
        let thread = std::thread::spawn(move || run(link, input, outbound));
        let first = inputs.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        drop(frames);
        thread.join().unwrap();
        std::iter::once(first).chain(inputs).collect()
    }

    fn a_frame() -> Vec<u8> {
        let mut buf = [0u8; MAX_WIRE];
        let n = encode_frame(MsgType::Dropped, 0, &Dropped { count: 4 }, &mut buf).unwrap();
        buf[..n].to_vec()
    }

    /// A signal that cuts a read short (a resized terminal) is not a lost dongle.
    #[test]
    fn an_interrupted_read_keeps_the_link() {
        let told = told(MockPort::new(a_frame()).failing(std::io::ErrorKind::Interrupted));
        assert!(
            matches!(told[..], [Input::SerialFrame(SerialMsg::Dropped(4))]),
            "{told:?}"
        );
    }

    #[test]
    fn a_failed_read_is_a_lost_dongle() {
        let told = told(MockPort::new(a_frame()).failing(std::io::ErrorKind::BrokenPipe));
        assert!(matches!(told[0], Input::SerialDown { .. }), "{told:?}");
    }

    /// A console on the running gateway's dongle hears what the engine hears and what it does not, its
    /// frames go to the dongle, and the gateway goes on without it.
    #[test]
    fn a_console_listens_in() {
        let (input, inputs) = channel();
        let (frames, outbound) = channel();
        let answer = ShellResponse {
            cmd_id: 1,
            chunk: 0,
            end: Some(ShellResult::Ok),
            text: "hi",
        };
        let mut wire = [0u8; MAX_WIRE];
        let n = encode_frame(MsgType::ShellResponse, 0, &answer, &mut wire).unwrap();
        let port = MockPort::new([&wire[..n], &a_frame()].concat());
        let written = port.written();

        let (tap, console) = tap();
        console.frames.send(b"early".to_vec()).unwrap();
        frames.send(Outbound::Tap(tap)).unwrap();
        let thread = std::thread::spawn(move || run(Link::mock("/dev/ttyTEST", port), input, outbound));
        let soon = std::time::Duration::from_secs(5);
        let heard = || console.heard.recv_timeout(soon).unwrap();
        assert_eq!(heard(), Heard::Up("/dev/ttyTEST".into()));
        let Heard::Frame(first) = heard() else {
            panic!("a frame")
        };
        assert!(matches!(decode_msg(&first), Ok((_, Msg::ShellResponse(r))) if r.text == "hi"));
        assert!(matches!(heard(), Heard::Frame(_)));
        let engine = inputs.recv_timeout(soon).unwrap();
        assert!(matches!(engine, Input::SerialFrame(SerialMsg::Dropped(4))));

        console.frames.send(b"from the console".to_vec()).unwrap();
        while written.lock().unwrap().is_empty() {
            std::thread::yield_now();
        }
        drop(console);
        frames
            .send(Outbound::Frame(b", from the engine".to_vec()))
            .unwrap();
        drop(frames);
        thread.join().unwrap();
        // What the console sent before the link was known to be up is not among it.
        assert_eq!(*written.lock().unwrap(), b"from the console, from the engine");
    }

    /// One more console does not cut off the one before it.
    #[test]
    fn two_consoles_listen_in() {
        let (input, _inputs) = channel();
        let (frames, outbound) = channel();
        let port = MockPort::new(a_frame());
        let written = port.written();
        let (first, one) = tap();
        let (second, two) = tap();
        frames.send(Outbound::Tap(first)).unwrap();
        frames.send(Outbound::Tap(second)).unwrap();
        let thread = std::thread::spawn(move || run(Link::mock("/dev/ttyTEST", port), input, outbound));
        for console in [&one, &two] {
            assert_eq!(console.heard.recv().unwrap(), Heard::Up("/dev/ttyTEST".into()));
            assert!(matches!(console.heard.recv().unwrap(), Heard::Frame(_)));
        }
        drop(one);
        two.frames.send(b"still here".to_vec()).unwrap();
        while written.lock().unwrap().is_empty() {
            std::thread::yield_now();
        }
        drop(frames);
        thread.join().unwrap();
        assert_eq!(*written.lock().unwrap(), b"still here");
    }

    #[test]
    fn a_console_hears_that_the_dongle_is_lost() {
        let (input, _inputs) = channel();
        let (frames, outbound) = channel();
        let (tap, console) = tap();
        frames.send(Outbound::Tap(tap)).unwrap();
        let port = MockPort::new(a_frame()).failing(std::io::ErrorKind::BrokenPipe);
        let thread = std::thread::spawn(move || run(Link::mock("/dev/ttyTEST", port), input, outbound));
        assert!(matches!(console.heard.recv().unwrap(), Heard::Up(_)));
        assert_eq!(console.heard.recv().unwrap(), Heard::Down);
        drop(frames);
        thread.join().unwrap();
        assert!(console.heard.recv().is_err(), "it hangs up with the gateway");
    }
}
