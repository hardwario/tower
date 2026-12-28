//! The gateway's serial thread: owns the dongle's port (sole reader AND writer;
//! serial handles don't share), decodes target→host frames into owned
//! [`SerialMsg`]s for the engine, drains the engine's outbound frame queue between
//! reads (≤10 ms latency at the responsive read timeout), and reconnects with the
//! console commands' 800 ms throttle. The first open already happened in `mod.rs`
//! (startup verification), so this thread never invents the "first open is fatal"
//! policy: it inherits an open, verified handle.
//!
//! A reconnect follows the dongle, not its port name: a name follows the USB socket (macOS
//! names `/dev/cu.usbserial-<location>`), so a dongle plugged back into another socket comes
//! back under another name, and another device can come back under the old one. The thread
//! reopens the port that has the dongle's USB serial number, and never another device.

use std::io::{Read, Write};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::Duration;

use tower_protocol::msg::{Hello, Log, MgmtResponse, Print, RadioStat, Uplink};
use tower_protocol::{Error, FrameDecoder, MsgType, decode_frame};

use super::engine::{Input, SerialMsg, Waiting};
use tower_host::port::{Port, carriers, dongle_among, enumerate, open_console_responsive, same_port};
use tower_host::session::Mismatch;

/// What the engine hands the serial thread.
#[derive(Debug)]
pub enum Outbound {
    /// Write one pre-encoded frame to the dongle.
    Frame(Vec<u8>),
    /// Pulse the dongle's reset line (the modem lines, as `tower reset` does): a hardware reboot.
    Reset,
}

/// Decode one inner frame into an owned engine message (`None` = not engine-relevant).
pub fn to_serial_msg(inner: &[u8]) -> Option<SerialMsg> {
    let (mt, _seq, payload) = match decode_frame(inner) {
        Ok(t) => t,
        // Should be impossible after startup verification, but a mid-session reflash to a
        // firmware built from another checkout surfaces exactly here: every one of its frames
        // carries another schema tag and is refused before its payload is read. Reported as
        // `Foreign` (rate-limited by [`schema_gate`]); its Hello names the firmware.
        Err(Error::SchemaMismatch { got }) => {
            return Some(SerialMsg::Foreign(Mismatch::from_frame(got, inner)));
        }
        Err(_) => return None,
    };
    match mt {
        MsgType::Hello => postcard::from_bytes::<Hello>(payload)
            .ok()
            .map(|h| SerialMsg::Hello {
                firmware_name: h.firmware_name.to_string(),
                firmware_version: h.firmware_version.to_string(),
                session_id: h.session_id,
            }),
        MsgType::Log => postcard::from_bytes::<Log>(payload).ok().map(|l| SerialMsg::Log {
            line: format!(
                "[{:5}.{:03}] {} {}: {}",
                l.uptime_us / 1_000_000,
                (l.uptime_us % 1_000_000) / 1000,
                level_tag(l.level),
                l.module,
                l.message
            ),
        }),
        MsgType::Print => postcard::from_bytes::<Print>(payload)
            .ok()
            .map(|p| SerialMsg::Log {
                line: p.text.trim_end().to_string(),
            }),
        MsgType::Uplink => postcard::from_bytes::<Uplink>(payload)
            .ok()
            .map(|u| SerialMsg::Uplink {
                src: u.src,
                counter: u.counter,
                rssi: u.rssi,
                lqi: u.lqi,
                data: u.data.to_vec(),
            }),
        MsgType::MgmtResponse => {
            postcard::from_bytes::<MgmtResponse>(payload)
                .ok()
                .map(|m| SerialMsg::Mgmt {
                    req_id: m.req_id,
                    result: m.result,
                    chunk: m.chunk,
                    last: m.last,
                    data: m.data.to_vec(),
                })
        }
        MsgType::RadioStat => postcard::from_bytes::<RadioStat>(payload)
            .ok()
            .map(SerialMsg::Stat),
        MsgType::Dropped => postcard::from_bytes::<tower_protocol::msg::Dropped>(payload)
            .ok()
            .map(|d| SerialMsg::Dropped(d.count)),
        // Shell/completions traffic belongs to `tower shell`, not the gateway; the
        // host→target types never arrive here.
        _ => None,
    }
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

/// What a reconnect does now (pure, [`reopen`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Reopen {
    /// Open this port: the dongle's.
    At(String),
    /// No port is the dongle's yet; what it waits for when it can say more than that the dongle
    /// is away ([`Waiting`]).
    Wait(Option<Waiting>),
}

/// Where to reopen the dongle (`usb_serial`, last on `old`) among `ports`: the port that has its
/// USB serial number now, wherever it was plugged back in (`tower_host::port::dongle_port`, the
/// rule the hub marks the gateway's port by: between twins, the one under the old name). None
/// while none has it, even when the old name exists again (another device swapped into the socket
/// would be driven as this dongle, with the other's registry and keys): then it waits, for twins
/// none of which has the old name, or while another device sits under it (no word while the old
/// name is simply gone). A dongle whose USB bridge reports no serial number is reopened by its
/// name.
pub(crate) fn reopen(old: &str, usb_serial: Option<&str>, ports: &[Port]) -> Reopen {
    let Some(serial) = usb_serial else {
        return Reopen::At(old.to_string());
    };
    let carriers = carriers(serial, ports);
    if let Some(at) = dongle_among(&carriers, old) {
        return Reopen::At(at.name.clone());
    }
    if carriers.len() > 1 {
        return Reopen::Wait(Some(Waiting::Ambiguous {
            port: old.to_string(),
            usb_serial: serial.to_string(),
            ports: carriers.iter().map(|p| p.name.clone()).collect(),
        }));
    }
    // No port carries it: whatever sits under the old name is another device.
    Reopen::Wait(
        ports
            .iter()
            .find(|p| same_port(&p.name, old))
            .map(|there| Waiting::OtherDevice {
                port: old.to_string(),
                usb_serial: serial.to_string(),
                there: there.usb_serial.clone(),
            }),
    )
}

/// `now`, when it differs from `last`: what is reported once per change.
fn changed<'a, T: PartialEq>(now: &'a Option<T>, last: &Option<T>) -> Option<&'a T> {
    now.as_ref().filter(|_| now != last)
}

/// Run the serial loop until the input channel's receiver hangs up. `sp` is the
/// already-open, already-verified handle from startup on `port`; `usb_serial` is the dongle's
/// USB serial number there, which a reconnect looks for (`None`: the name is reopened).
pub fn run(
    mut sp: Box<dyn serialport::SerialPort>,
    mut port: String,
    usb_serial: Option<String>,
    input: Sender<Input>,
    frames: Receiver<Outbound>,
) {
    let mut dec = FrameDecoder::new();
    let mut buf = [0u8; 512];
    let mut up = true;
    let mut foreign = false;
    // What the reconnect last waited for, so it is reported once per change.
    let mut waiting: Option<Waiting> = None;
    loop {
        // Outbound first: mgmt requests are latency-sensitive (the TUI is waiting).
        loop {
            match frames.try_recv() {
                Ok(Outbound::Reset) => {
                    // Ignored while down: the reconnect finds the dongle as it is.
                    if up {
                        dec.reset();
                        if tower_host::port::pulse_reset_into_app(&mut *sp).is_err() {
                            up = false;
                            let _ = input.send(Input::SerialDown {
                                error: "reset failed".into(),
                            });
                        }
                    }
                }
                Ok(Outbound::Frame(frame)) => {
                    if up && (sp.write_all(&frame).is_err() || sp.flush().is_err()) {
                        up = false;
                        dec.reset();
                        let _ = input.send(Input::SerialDown {
                            error: "write failed".into(),
                        });
                    }
                    // A frame issued while down is dropped; the engine's op timeout
                    // + resync-on-reconnect own the recovery story.
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return, // engine gone: shut down
            }
        }

        if !up {
            std::thread::sleep(Duration::from_millis(800));
            let ports = match usb_serial {
                // A listing that failed says nothing about the dongle: the next one does.
                Some(_) => match enumerate("listing serial ports") {
                    Ok(ports) => ports,
                    Err(_) => continue,
                },
                None => Vec::new(),
            };
            let at = match reopen(&port, usb_serial.as_deref(), &ports) {
                Reopen::At(at) => at,
                Reopen::Wait(now) => {
                    if let Some(w) = changed(&now, &waiting)
                        && input.send(Input::SerialWaiting(w.clone())).is_err()
                    {
                        return;
                    }
                    waiting = now;
                    continue;
                }
            };
            match open_console_responsive(&at, false) {
                Ok(reopened) => {
                    sp = reopened;
                    waiting = None;
                    dec.reset();
                    up = true;
                    if at != port {
                        port = at;
                        if input.send(Input::SerialMoved { port: port.clone() }).is_err() {
                            return;
                        }
                    }
                    if input.send(Input::SerialUp).is_err() {
                        return;
                    }
                }
                Err(_) => continue,
            }
            continue;
        }

        match sp.read(&mut buf) {
            Ok(n) => {
                for &b in &buf[..n] {
                    if let Some(inner) = dec.push(b)
                        && let Some(msg) = to_serial_msg(inner)
                        && let Some(msg) = schema_gate(&mut foreign, msg)
                        && input.send(Input::SerialFrame(msg)).is_err()
                    {
                        return;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {}
            Err(e) => {
                up = false;
                dec.reset();
                if input.send(Input::SerialDown { error: e.to_string() }).is_err() {
                    return;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn port(name: &str, usb_serial: Option<&str>) -> Port {
        Port {
            name: name.into(),
            usb: true,
            usb_serial: usb_serial.map(Into::into),
            usb_id: None,
        }
    }

    #[test]
    fn a_reconnect_follows_the_dongle_not_its_port_name() {
        let ours = Some("bc-usb-dongle-r1.0-0e4951c19b97");
        let other = Some("bc-usb-dongle-r1.0-8cf56936bcb1");
        let old = "/dev/cu.usbserial-14310";
        let at = |name: &str| Reopen::At(name.into());
        // Back in the same socket, or in another one: wherever it is.
        assert_eq!(reopen(old, ours, &[port(old, ours)]), at(old));
        let moved = [
            port("/dev/cu.usbserial-14130", Some("hio-core-module-1")),
            port("/dev/cu.usbserial-14320", ours),
        ];
        assert_eq!(reopen(old, ours, &moved), at("/dev/cu.usbserial-14320"));
        // Twins: the one under the old name.
        let twins = [port("/dev/cu.usbserial-14320", ours), port(old, ours)];
        assert_eq!(reopen(old, ours, &twins), at(old));
        // Another dongle under the old name is not ours, and neither is nothing.
        assert!(matches!(reopen(old, ours, &[port(old, other)]), Reopen::Wait(_)));
        assert_eq!(reopen(old, ours, &[]), Reopen::Wait(None));
        // A bridge without a serial number: by its name, as before.
        assert_eq!(reopen(old, None, &[]), at(old));
    }

    #[test]
    fn a_reconnect_waits_for_the_dongle_while_another_device_sits_in_its_socket() {
        let ours = Some("bc-usb-dongle-r1.0-0e4951c19b97");
        let other = "bc-usb-dongle-r1.0-8cf56936bcb1";
        let old = "/dev/cu.usbserial-14310";
        let waiting = |there: Option<&str>| Waiting::OtherDevice {
            port: old.into(),
            usb_serial: "bc-usb-dongle-r1.0-0e4951c19b97".into(),
            there: there.map(String::from),
        };
        assert_eq!(
            reopen(old, ours, &[port(old, Some(other))]),
            Reopen::Wait(Some(waiting(Some(other))))
        );
        assert_eq!(
            reopen(old, ours, &[port(old, None)]),
            Reopen::Wait(Some(waiting(None)))
        );
        // Nothing to say: the old name gone.
        assert_eq!(reopen(old, ours, &[]), Reopen::Wait(None));
        // Twins, neither under the old name: which one is the dongle cannot be told.
        let twins = [
            port("/dev/cu.usbserial-14320", ours),
            port("/dev/cu.usbserial-14330", ours),
        ];
        assert_eq!(
            reopen(old, ours, &twins),
            Reopen::Wait(Some(Waiting::Ambiguous {
                port: old.into(),
                usb_serial: "bc-usb-dongle-r1.0-0e4951c19b97".into(),
                ports: vec!["/dev/cu.usbserial-14320".into(), "/dev/cu.usbserial-14330".into()],
            }))
        );
        // Once per change: the same again is not reported, nor the end of it.
        let now = Some(waiting(Some(other)));
        assert_eq!(changed(&now, &None), now.as_ref());
        assert_eq!(changed(&now, &now.clone()), None);
        assert_eq!(changed(&Some(waiting(None)), &now), Some(&waiting(None)));
        assert_eq!(changed::<Waiting>(&None, &now), None);
    }

    use tower_protocol::mgmt::MGMT_OK;
    use tower_protocol::msg::{Dropped, Level, ShellResponse};
    use tower_protocol::{MAX_WIRE, encode_frame};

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
            &Uplink {
                src: 0xAB12,
                counter: 42,
                rssi: -67,
                lqi: 30,
                data: &[1, 2, 3],
            },
        );
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Uplink {
                src,
                counter,
                rssi,
                lqi,
                data,
            } => {
                assert_eq!((src, counter, rssi, lqi), (0xAB12, 42, -67, 30));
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
                result: MGMT_OK,
                chunk: 1,
                last: true,
                data: &[9, 9],
            },
        );
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Mgmt {
                req_id,
                result,
                chunk,
                last,
                data,
            } => {
                assert_eq!((req_id, result, chunk, last), (7, MGMT_OK, 1, true));
                assert_eq!(data, vec![9, 9]);
            }
            other => panic!("expected Mgmt, got {other:?}"),
        }
    }

    #[test]
    fn radio_stat_frames_map_to_stat() {
        let inner = inner_of(
            MsgType::RadioStat,
            &RadioStat::Tx {
                dest: 0xAB12,
                item: 5,
                outcome: 0,
                ack_rssi: Some(-40),
            },
        );
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Stat(RadioStat::Tx {
                dest,
                item,
                outcome,
                ack_rssi,
            }) => assert_eq!((dest, item, outcome, ack_rssi), (0xAB12, 5, 0, Some(-40))),
            other => panic!("expected Stat(Tx), got {other:?}"),
        }
        let inner = inner_of(
            MsgType::RadioStat,
            &RadioStat::Channel {
                channel: 3,
                rssi: -98,
            },
        );
        match to_serial_msg(&inner).expect("engine-relevant") {
            SerialMsg::Stat(RadioStat::Channel { channel, rssi }) => {
                assert_eq!((channel, rssi), (3, -98))
            }
            other => panic!("expected Stat(Channel), got {other:?}"),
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
                result: 0,
                chunk: 0,
                last: true,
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
}
