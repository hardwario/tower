//! `tower devices`: the listing of serial ports and STM32 ROM DFU bootloaders, and the question
//! which of several boards a command is for. The ports come from `tower_host::port`; the lines
//! are the CLI's.

use std::io::{IsTerminal, Write};
use std::time::Duration;

use anyhow::{Result, bail};
use tower_host::mgmt::{DescribeOutcome, DeviceInfoOwned, describe};
use tower_host::port::{self, Board, Port, enumerate};
use tower_host::session::{Mismatch, ReadOutcome, Transport, read_response};
use tower_host::term::sanitize_line;
use tower_mqtt::topics::node_hex;
use tower_protocol::mgmt::DeviceRole;
use tower_protocol::msg::ShellCommand;
use tower_protocol::{FrameDecoder, MAX_WIRE, MsgType, encode_frame};

/// The serial port a command is for: `--device`, else the one board connected, else the one the
/// user picks from a list ([`ask`]).
pub(crate) fn pick_port(explicit: Option<String>) -> Result<String> {
    port::pick_port(ask(explicit, None)?)
}

/// Settle on a port with the user when several boards are connected, `--device` names none and
/// `board` (the kind the command wants) does not decide it. `None` leaves the choice to
/// `tower_host::port`: nothing to ask, or nobody to ask (a script, a pipe), where several boards
/// stay the error they are.
pub(crate) fn ask(explicit: Option<String>, board: Option<Board>) -> Result<Option<String>> {
    if explicit.is_some() || !std::io::stdin().is_terminal() || !std::io::stderr().is_terminal() {
        return Ok(explicit);
    }
    let ports = port::undecided(board);
    if ports.is_empty() {
        return Ok(None);
    }
    eprintln!("Several boards are connected:");
    let width = ports.iter().map(|p| p.name.len()).max().unwrap_or(0);
    // What each runs tells them apart; a board that does not say so soon has its serial number.
    for (i, (p, says)) in ports.iter().zip(ask_all(&ports, SOON)).enumerate() {
        let line = match says {
            Says::Nothing => device_line(p, width),
            says => line(p, width, Some(&says.to_string())),
        };
        eprintln!("  {}  {line}", i + 1);
    }
    loop {
        eprint!("Which one (1 to {}, Enter to give up)? ", ports.len());
        std::io::stderr().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        match answer.trim() {
            "" | "q" => bail!("no board chosen (-d/--device names one)"),
            n => {
                if let Some(p) = n.parse::<usize>().ok().and_then(|n| ports.get(n.wrapping_sub(1))) {
                    return Ok(Some(p.name.clone()));
                }
            }
        }
    }
}

/// `tower devices`: one port per line, macOS's dial-in twins folded away (see
/// `tower_host::port::enumerate`) so the list shows the names `--device` should be given. The
/// path comes first (`awk '{print $1}'` keeps working), then what it is (a TOWER board, by its USB
/// serial number; a port that is not on USB, so that nobody takes a headset for a board) and that
/// serial number. It deliberately lists *all* ports, not just the USB ones auto-detect picks from,
/// the boards first ([`rank`]). STM32 ROM DFU bootloaders come after the boards as `dfu:<location>`
/// (what `-d` takes to pick one), with their serial number.
///
/// With `ask_them` each board says what it runs ([`identify`]) in the place of its serial number.
/// The plain listing opens no port: a program may be starting on it.
pub(crate) fn devices(ask_them: bool) -> Result<()> {
    let mut ports = enumerate("listing serial ports")?;
    ports.sort_by_key(rank);
    let boards = ports.iter().take_while(|p| rank(p) == 0).count();
    let dfu: Vec<(String, Option<String>)> = crate::target::list_or_warn()
        .iter()
        .map(|d| (format!("dfu:{}", d.location()), d.serial().map(String::from)))
        .collect();
    let width = ports
        .iter()
        .map(|p| p.name.len())
        .chain(dfu.iter().map(|(n, _)| n.len()))
        .max()
        .unwrap_or(0);
    let (boards, others) = ports.split_at(boards);
    if ask_them {
        for (p, says) in boards.iter().zip(ask_all(boards, ANSWER)) {
            println!("{}", line(p, width, Some(&says.to_string())));
        }
    } else {
        for p in boards {
            println!("{}", device_line(p, width));
        }
    }
    for (name, serial) in &dfu {
        println!("{}", dfu_line(name, serial.as_deref(), width));
    }
    for p in others {
        println!("{}", device_line(p, width));
    }
    if boards.is_empty() && dfu.is_empty() {
        eprintln!("[tower] no TOWER board connected");
    }
    Ok(())
}

/// Where a port stands in the listing: the boards, the other USB ports, the rest (a computer's own
/// ports, a headset).
fn rank(p: &Port) -> u8 {
    match (p.board_name(), p.usb) {
        (Some(_), _) => 0,
        (None, true) => 1,
        (None, false) => 2,
    }
}

fn dfu_line(name: &str, serial: Option<&str>, width: usize) -> String {
    let line = format!("{name:width$}  {:<14}", "STM32 DFU");
    match serial {
        Some(sn) => format!("{line}  {}", sanitize_line(sn)),
        None => line.trim_end().to_string(),
    }
}

fn device_line(p: &Port, width: usize) -> String {
    line(p, width, p.usb_serial.as_deref())
}

/// A port, what it is, and `more` about it: a serial number, or what the board says. Both come
/// from the device.
fn line(p: &Port, width: usize, more: Option<&str>) -> String {
    let what = match p.board_name() {
        Some(board) => board,
        None if p.usb => "USB serial",
        None => "Not USB",
    };
    let line = format!("{:width$}  {what:<14}", p.name);
    match more {
        Some(more) => format!("{line}  {}", sanitize_line(more)),
        None => line.trim_end().to_string(),
    }
}

/// How long a board may take to answer. A node answers between two frames of its radio.
const ANSWER: Duration = Duration::from_secs(2);
/// How long it may take while somebody waits for a question.
const SOON: Duration = Duration::from_millis(500);

/// What each of `ports` says of itself, all asked at once. Only the TOWER boards are: opening the
/// port of another device can restart it.
fn ask_all(ports: &[Port], timeout: Duration) -> Vec<Says> {
    std::thread::scope(|scope| {
        let asked: Vec<_> = ports
            .iter()
            .map(|p| {
                p.board_name().map(|_| {
                    scope.spawn(move || match port::open_console(&p.name, false) {
                        Ok(mut sp) => identify(&mut *sp, timeout),
                        Err(e) => Says::NotAsked(not_opened(&format!("{e:#}"))),
                    })
                })
            })
            .collect();
        let says = asked.into_iter().map(|t| t.and_then(|t| t.join().ok()));
        says.map(|s| s.unwrap_or(Says::Nothing)).collect()
    })
}

/// Why a board could not be asked. Another program holding the port is the usual reason, and each
/// system has its own words for it.
fn not_opened(error: &str) -> String {
    let low = error.to_lowercase();
    if low.contains("busy") || low.contains("access is denied") {
        "in use by another program (a running gateway, a console)".into()
    } else {
        sanitize_line(error).into_owned()
    }
}

/// What a board says of itself.
enum Says {
    /// The radio firmware: what the management channel describes.
    Radio(DeviceInfoOwned),
    /// Any other firmware of the SDK, by its shell: name and version.
    Firmware(String),
    /// A firmware of another checkout.
    Foreign(Mismatch),
    /// Its port did not open, and why.
    NotAsked(String),
    Nothing,
}

impl std::fmt::Display for Says {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Says::Radio(d) => {
                let (name, version) = (&d.firmware_name, &d.firmware_version);
                write!(f, "{} {}", sanitize_line(name), sanitize_line(version))?;
                match d.role {
                    DeviceRole::Gateway => {
                        let nodes = d.node_count;
                        let s = if nodes == 1 { "" } else { "s" };
                        write!(f, ", gateway {} of {nodes} node{s}", node_hex(d.addr))
                    }
                    DeviceRole::Node if d.provisioned => {
                        write!(
                            f,
                            ", node {} of gateway {}",
                            node_hex(d.addr),
                            node_hex(d.gw_addr)
                        )
                    }
                    DeviceRole::Node => write!(f, ", node {}, not paired", node_hex(d.addr)),
                    DeviceRole::Other => Ok(()),
                }
            }
            Says::Firmware(name) => write!(f, "{}", sanitize_line(name)),
            Says::Foreign(m) => {
                let name = m.device.as_deref().unwrap_or("a TOWER firmware");
                write!(f, "{name}, of another version than this `tower`: flash it again")
            }
            Says::NotAsked(why) => write!(f, "{why}"),
            Says::Nothing => write!(f, "no answer (no TOWER firmware, or it is not running)"),
        }
    }
}

/// Ask the board on `sp` what it runs. The radio firmware describes itself; for the others, which
/// do not serve the management channel, the shell's summary names the firmware.
fn identify(sp: &mut (impl Transport + ?Sized), timeout: Duration) -> Says {
    let mut dec = FrameDecoder::new();
    match describe(sp, &mut dec, 0x7200, timeout) {
        DescribeOutcome::Info(info) => return Says::Radio(info),
        DescribeOutcome::Mismatch(m) => return Says::Foreign(m),
        DescribeOutcome::Failed(_) => return Says::Nothing,
        DescribeOutcome::Refused(_) | DescribeOutcome::Timeout => {}
    }
    let cmd_id = crate::exec_cmd_id();
    let line = "system resource print";
    let mut buf = [0u8; MAX_WIRE];
    let sent = encode_frame(MsgType::ShellCommand, 0, &ShellCommand { cmd_id, line }, &mut buf)
        .is_ok_and(|n| sp.write_all(&buf[..n]).and_then(|()| sp.flush()).is_ok());
    if !sent {
        return Says::Nothing;
    }
    match read_response(sp, &mut dec, cmd_id, timeout) {
        ReadOutcome::Response(r) => {
            let name = r.text.lines().find_map(|l| l.strip_prefix("firmware: "));
            name.map_or(Says::Nothing, |n| Says::Firmware(n.trim().to_string()))
        }
        ReadOutcome::Timeout { mismatch: Some(m) } => Says::Foreign(m),
        ReadOutcome::Timeout { mismatch: None } | ReadOutcome::Failed(_) => Says::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::io::{Read, Write};
    use std::time::Duration;

    use super::{device_line, dfu_line, identify, line, not_opened, rank};
    use tower_host::port::{NATIVE_USB_CONSOLE, Port};
    use tower_protocol::mgmt::{BAND_EU868, DeviceInfo, DeviceRole};
    use tower_protocol::msg::{MgmtRequest, MgmtResponse, ShellCommand, ShellResponse};
    use tower_protocol::{FrameDecoder, MAX_WIRE, MsgType, decode_frame, encode_frame};

    fn port(name: &str, usb_serial: Option<&str>) -> Port {
        Port {
            name: name.into(),
            usb: true,
            usb_serial: usb_serial.map(String::from),
            usb_id: Some((0x0403, 0x6015)),
        }
    }

    #[test]
    fn the_boards_are_listed_first() {
        let headset = Port {
            usb: false,
            usb_id: None,
            ..port("/dev/cu.Headset", None)
        };
        let mut ports = [
            headset,
            port("/dev/cu.usbserial-9", Some("FT123")),
            port("/dev/cu.usbserial-2", Some("hio-core-module-2416969388")),
        ];
        ports.sort_by_key(rank);
        let names: Vec<_> = ports.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(
            names,
            ["/dev/cu.usbserial-2", "/dev/cu.usbserial-9", "/dev/cu.Headset"]
        );
    }

    #[test]
    fn device_lines_start_with_the_path() {
        let core = port("/dev/cu.usbserial-2110", Some("hio-core-module-1"));
        assert_eq!(
            device_line(&core, 22),
            "/dev/cu.usbserial-2110  Core Module     hio-core-module-1"
        );
        assert_eq!(device_line(&port("COM3", None), 4), "COM3  USB serial");
        let builtin = Port {
            name: "/dev/cu.Bluetooth-Incoming-Port".into(),
            usb: false,
            usb_serial: None,
            usb_id: None,
        };
        assert_eq!(
            device_line(&builtin, 32),
            "/dev/cu.Bluetooth-Incoming-Port   Not USB"
        );
        assert_eq!(
            dfu_line("dfu:1-2", Some("206E3A6B5048"), 7),
            "dfu:1-2  STM32 DFU       206E3A6B5048"
        );
        assert_eq!(dfu_line("dfu:1-2", None, 7), "dfu:1-2  STM32 DFU");
    }

    /// A board: with a radio it describes itself, without one it only has a shell.
    #[derive(Default)]
    struct Board {
        info: Option<DeviceInfo<'static>>,
        shell: Option<&'static str>,
        dec: FrameDecoder,
        out: VecDeque<u8>,
    }

    impl Board {
        fn say<T: serde::Serialize>(&mut self, msg_type: MsgType, msg: &T) {
            let mut buf = [0u8; MAX_WIRE];
            let n = encode_frame(msg_type, 0, msg, &mut buf).unwrap();
            self.out.extend(&buf[..n]);
        }
    }

    impl Read for Board {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.out.is_empty() {
                return Err(std::io::ErrorKind::TimedOut.into());
            }
            self.out.read(buf)
        }
    }

    impl Write for Board {
        fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
            for &b in data {
                let Some(inner) = self.dec.push(b).map(<[u8]>::to_vec) else {
                    continue;
                };
                let (msg_type, _, payload) = decode_frame(&inner).unwrap();
                if msg_type == MsgType::MgmtRequest
                    && let Some(info) = self.info.clone()
                {
                    let req: MgmtRequest = postcard::from_bytes(payload).unwrap();
                    let reply = MgmtResponse {
                        req_id: req.req_id,
                        result: tower_protocol::mgmt::MGMT_OK,
                        chunk: 0,
                        last: true,
                        data: &postcard::to_stdvec(&info).unwrap(),
                    };
                    self.say(MsgType::MgmtResponse, &reply);
                } else if msg_type == MsgType::ShellCommand
                    && let Some(text) = self.shell
                {
                    let cmd: ShellCommand = postcard::from_bytes(payload).unwrap();
                    assert_eq!(cmd.line, "system resource print");
                    let reply = ShellResponse {
                        cmd_id: cmd.cmd_id,
                        result: 0,
                        chunk: 0,
                        last: true,
                        text,
                    };
                    self.say(MsgType::ShellResponse, &reply);
                }
            }
            Ok(data.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_board_says_what_it_runs() {
        let info = |role, provisioned, node_count| DeviceInfo {
            role,
            addr: 0xAB12,
            band: BAND_EU868,
            channel: 0,
            node_capacity: 16,
            node_count,
            provisioned,
            gw_addr: 0xC0DE,
            firmware_name: "radio_x",
            firmware_version: "v0.1.0",
        };
        let says = |mut board: Board| identify(&mut board, Duration::from_millis(30)).to_string();
        let radio = |info| {
            says(Board {
                info: Some(info),
                ..Board::default()
            })
        };
        assert_eq!(
            radio(info(DeviceRole::Node, true, 0)),
            "radio_x v0.1.0, node 0x0000ab12 of gateway 0x0000c0de"
        );
        assert_eq!(
            radio(info(DeviceRole::Node, false, 0)),
            "radio_x v0.1.0, node 0x0000ab12, not paired"
        );
        assert_eq!(
            radio(info(DeviceRole::Gateway, true, 1)),
            "radio_x v0.1.0, gateway 0x0000ab12 of 1 node"
        );
        assert_eq!(
            radio(info(DeviceRole::Gateway, true, 3)),
            "radio_x v0.1.0, gateway 0x0000ab12 of 3 nodes"
        );
        let shell = |text| {
            says(Board {
                shell: Some(text),
                ..Board::default()
            })
        };
        assert_eq!(
            shell("firmware: blinky v0.1.0\r\nsession: 7\r\n"),
            "blinky v0.1.0"
        );
        assert!(shell("something else\r\n").starts_with("no answer"));
        assert!(says(Board::default()).starts_with("no answer"));
    }

    #[test]
    fn a_port_that_is_taken_says_so() {
        for error in [
            "opening /dev/cu.x: Device or resource busy",
            "opening COM3: Access is denied.",
        ] {
            assert!(not_opened(error).starts_with("in use"), "{error}");
        }
        let refused = "opening /dev/ttyUSB0: Permission denied";
        assert_eq!(not_opened(refused), refused);
        let core = port("/dev/cu.usbserial-2110", Some("hio-core-module-1"));
        assert_eq!(
            line(&core, 22, Some("blinky v0.1.0")),
            "/dev/cu.usbserial-2110  Core Module     blinky v0.1.0"
        );
    }

    /// The r1 USB CDC console is named so (its recognition is tested in `tower_host::port`).
    #[test]
    fn a_core_module_r1_console_is_named() {
        let r1 = Port {
            usb_id: Some(NATIVE_USB_CONSOLE),
            ..port(
                "/dev/ttyACM0",
                Some("hio-core-module-r1-0123456789ABCDEF01234567"),
            )
        };
        assert!(device_line(&r1, 12).starts_with("/dev/ttyACM0  Core Module r1  hio-core-module-r1-"));
    }
}
