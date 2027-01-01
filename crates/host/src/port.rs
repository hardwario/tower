//! Serial-port selection, and attaching to a TOWER device's framed console: pick the USB serial
//! port, open it at the console baud, and drive the modem lines (NRST/BOOT0 over RTS/DTR) to a
//! known state, so that merely opening the port can't leave the MCU held in reset. The reset pulse
//! and the reading of a failed open are the flasher's (`tower_flasher::port`). A console that has to
//! survive a cable pulled out is a [`link::Link`](crate::link::Link) over these.

use std::time::{Duration, Instant};

use serialport::{ClearBuffer, SerialPort};
use tower_flasher::port::set_run_state;
pub use tower_flasher::port::{OpenError, OpenErrorKind, pulse_reset_into_app};

// ---- port selection -------------------------------------------------------

/// A TOWER board, recognised by its USB bridge's serial number (the FTDI iSerial the factory
/// programs: `hio-core-module-<id>` on a Core Module, `bc-usb-dongle-<rev>-<id>` on a Radio
/// Dongle; older boards carry a `bc-` prefix instead of `hio-`). A Core Module r1.x has no
/// bridge: its firmware's own USB CDC console carries `hio-core-module-r1-<uid>` (see
/// [`NATIVE_USB_CONSOLE`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Board {
    CoreModule,
    RadioDongle,
}

impl Board {
    /// In any case: Windows takes the serial number out of a device id, and those it may give in
    /// capitals.
    pub fn from_usb_serial(serial: &str) -> Option<Self> {
        let serial = serial.to_ascii_lowercase();
        if serial.contains("core-module") {
            Some(Self::CoreModule)
        } else if serial.contains("usb-dongle") {
            Some(Self::RadioDongle)
        } else {
            None
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::CoreModule => "Core Module",
            Self::RadioDongle => "Radio Dongle",
        }
    }
}

/// USB vendor / product id of the USB CDC console of TOWER firmware built for the Core Module
/// r1.x (the SDK's `core-module-r1` feature; the ids the legacy r1 SDK used). That console
/// mirrors the r2 auto-reset circuit on its control lines, so the reset pulses work on it, and
/// the reset into the bootloader brings up the ROM's USB DFU bootloader (see `target`).
pub const NATIVE_USB_CONSOLE: (u16, u16) = (0x0483, 0x5740);

/// One serial port as the OS enumerates it (cached USB descriptors; nothing is opened).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Port {
    pub name: String,
    pub usb: bool,
    pub usb_serial: Option<String>,
    /// USB vendor / product id, for a USB port.
    pub usb_id: Option<(u16, u16)>,
}

impl Port {
    pub fn board(&self) -> Option<Board> {
        self.usb_serial.as_deref().and_then(Board::from_usb_serial)
    }

    /// The USB CDC console of a Core Module r1.x (no USB-UART bridge).
    pub fn native_usb(&self) -> bool {
        self.usb_id == Some(NATIVE_USB_CONSOLE) && self.board() == Some(Board::CoreModule)
    }

    /// The kinds of port a TOWER board presents across platforms.
    pub fn usb_like(&self) -> bool {
        self.usb
            || ["usbserial", "ttyUSB", "ttyACM"]
                .iter()
                .any(|k| self.name.contains(k))
    }

    /// The board as its USB serial number tells it: `Core Module`, `Core Module r1`, `Radio
    /// Dongle`; `None` for anything else.
    pub fn board_name(&self) -> Option<&'static str> {
        if self.native_usb() {
            return Some("Core Module r1");
        }
        self.board().map(Board::name)
    }

    /// What tells this board from another of its kind: the end of its USB serial number (the
    /// `2416969388` of `hio-core-module-2416969388`).
    pub fn unit(&self) -> Option<&str> {
        self.board()?;
        self.usb_serial.as_deref()?.rsplit('-').next()
    }

    /// `/dev/cu.usbserial-2110 (Core Module)`, for a choice the user has to make.
    pub fn label(&self) -> String {
        match self.board_name() {
            Some(board) => format!("{} ({board})", self.name),
            None => self.name.clone(),
        }
    }
}

/// The system would not list its serial ports (e.g. no udev in a container): another thing than
/// none being there.
#[derive(Debug, Clone, thiserror::Error)]
#[error("listing the serial ports: {0}")]
pub struct ListError(serialport::Error);

/// Every serial port, macOS's dial-in twins folded away (see [`prefer_callout`]).
pub fn enumerate() -> Result<Vec<Port>, ListError> {
    let ports: Vec<Port> = serialport::available_ports()
        .map_err(ListError)?
        .into_iter()
        .map(|p| match p.port_type {
            serialport::SerialPortType::UsbPort(info) => Port {
                name: p.port_name,
                usb: true,
                usb_serial: info.serial_number,
                usb_id: Some((info.vid, info.pid)),
            },
            _ => Port {
                name: p.port_name,
                usb: false,
                usb_serial: None,
                usb_id: None,
            },
        })
        .collect();
    let keep = prefer_callout(ports.iter().map(|p| p.name.clone()).collect());
    Ok(ports.into_iter().filter(|p| keep.contains(&p.name)).collect())
}

/// The USB serial ports: the kinds a TOWER board presents across platforms.
pub fn usb_ports() -> Result<Vec<Port>, ListError> {
    Ok(enumerate()?.into_iter().filter(Port::usb_like).collect())
}

/// Collapse macOS's two device nodes per serial port to the one we want. macOS publishes every
/// port twice, `/dev/tty.X` (dial-in: an open waits for carrier detect) and `/dev/cu.X`
/// (call-out: what a host talking *to* a device opens), and serialport lists both, so one
/// attached board looked like two and auto-detect failed with "multiple USB serial devices".
/// Drop each `/dev/tty.X` whose `/dev/cu.X` twin is present (a lone `tty.` node is kept). No
/// other platform has `/dev/cu.*`, so this is a no-op there.
fn prefer_callout(names: Vec<String>) -> Vec<String> {
    let has_callout = |suffix: &str| names.iter().any(|n| n.strip_prefix("/dev/cu.") == Some(suffix));
    names
        .iter()
        .filter(|n| !n.strip_prefix("/dev/tty.").is_some_and(has_callout))
        .cloned()
        .collect()
}

/// Why no port was picked. What a user can do about it (name one, and how) is the front end's to say.
#[derive(Debug, Clone, thiserror::Error)]
pub enum PickError {
    #[error("no USB serial device found: plug in the board (with a data cable)")]
    None,
    /// Several, and nothing tells which one is meant.
    #[error("several USB serial devices are connected: {}", labels(.0))]
    Several(Vec<Port>),
    #[error(transparent)]
    List(#[from] ListError),
}

fn labels(ports: &[Port]) -> String {
    let labels: Vec<String> = ports.iter().map(Port::label).collect();
    labels.join(", ")
}

/// The one USB serial port; among several, the one board of the kind `board`, when it is the only
/// one of its kind (`tower gateway` takes the Radio Dongle next to a Core Module that is being
/// flashed or watched).
pub fn pick(board: Option<Board>) -> Result<String, PickError> {
    choose(usb_ports()?, board)
}

/// The decision of [`pick`] (pure).
fn choose(ports: Vec<Port>, board: Option<Board>) -> Result<String, PickError> {
    match &ports[..] {
        [] => return Err(PickError::None),
        [only] => return Ok(only.name.clone()),
        _ => {}
    }
    if let Some(b) = board {
        let mut of_kind = ports.iter().filter(|p| p.board() == Some(b));
        if let (Some(only), None) = (of_kind.next(), of_kind.next()) {
            tracing::info!("using the {} on {}", b.name(), only.name);
            return Ok(only.name.clone());
        }
    }
    Err(PickError::Several(ports))
}

/// `port` as the OS lists it, however it was spelled: a link (`/dev/serial/by-id/...`) or a relative
/// path followed, macOS's dial-in name for a port turned into the call-out one ([`prefer_callout`]),
/// Windows's `com5` and `\\.\COM5` as `COM5`. Never opens the port.
///
/// Every spelling that opens the port must end up as the listed name: a Core Module r1 that is not
/// recognised gets the reset sequence of a USB bridge, and its firmware answers that one by erasing
/// the start of the application ([`is_native_usb_console`]'s callers keep `tower chip` from it).
pub fn listed_name(port: &str) -> String {
    if cfg!(windows) {
        return windows_name(port);
    }
    let real = std::fs::canonicalize(port)
        .ok()
        .and_then(|path| path.into_os_string().into_string().ok())
        .unwrap_or_else(|| port.to_string());
    match real.strip_prefix("/dev/tty.") {
        Some(name) => format!("/dev/cu.{name}"),
        None => real,
    }
}

/// [`listed_name`] on Windows, where port names have no case and a prefix for the numbers past 9.
fn windows_name(port: &str) -> String {
    port.strip_prefix(r"\\.\")
        .or_else(|| port.strip_prefix("//./"))
        .unwrap_or(port)
        .to_ascii_uppercase()
}

/// Whether `name` is the USB CDC console of a Core Module r1.x (looked up among the ports the OS
/// lists now; a port that is not there is not one).
pub fn is_native_usb_console(name: &str) -> Result<bool, ListError> {
    let name = listed_name(name);
    Ok(enumerate()?.iter().any(|p| p.name == name && p.native_usb()))
}

// ---- attaching to the console ---------------------------------------------

/// The framed console's rate.
pub const CONSOLE_BAUD: u32 = 115_200;
/// The read timeout of a console whose reader waits for an answer.
pub const READ_TIMEOUT: Duration = Duration::from_millis(200);

/// Open the console port with its lines in the run state.
fn open(port: &str, read_timeout: Duration) -> Result<Box<dyn SerialPort>, OpenError> {
    let attach = || {
        let mut sp = serialport::new(port, CONSOLE_BAUD).timeout(read_timeout).open()?;
        set_run_state(&mut *sp)?;
        Ok(sp)
    };
    attach().map_err(|e: serialport::Error| OpenError::new(port, &e))
}

/// How long a Core Module r1 may take to leave the bus after its reset, and to come back.
const NATIVE_USB_GONE: Duration = Duration::from_secs(2);
const NATIVE_USB_BACK: Duration = Duration::from_secs(8);
const REATTACH_POLL: Duration = Duration::from_millis(50);

/// Reset the board behind `sp` into its application and hand back a console on it. A bridge (FTDI)
/// stays on the bus, and so does `sp`. A Core Module r1 is its own USB device: the reset takes the
/// port away, `sp` is dead, and the board comes back as a new device a moment later. It is opened
/// again; its firmware keeps the first lines of the boot (the `Hello` among them) for that.
fn reset_and_reattach(
    port: &str,
    mut sp: Box<dyn SerialPort>,
    read_timeout: Duration,
) -> Result<Box<dyn SerialPort>, OpenError> {
    // Asked before the reset: after it, the port is not there to be asked about.
    let native = is_native_usb_console(port).unwrap_or(false);
    let listed = listed_name(port);
    pulse_reset_into_app(&mut *sp).map_err(|e| OpenError::new(port, &e))?;
    tracing::info!("reset into application");
    if !native {
        return Ok(sp);
    }
    drop(sp);
    let there = || usb_ports().is_ok_and(|ports| ports.iter().any(|p| p.name == listed));
    let begin = Instant::now();
    while there() && begin.elapsed() < NATIVE_USB_GONE {
        std::thread::sleep(REATTACH_POLL);
    }
    loop {
        // Fails while the device is still settling.
        match open(port, read_timeout) {
            Ok(sp) => return Ok(sp),
            Err(mut e) if begin.elapsed() >= NATIVE_USB_BACK => {
                e.reason = format!("the board did not come back after the reset ({})", e.reason);
                return Err(e);
            }
            Err(_) => std::thread::sleep(REATTACH_POLL),
        }
    }
}

/// Open a console port with the lines in a known state. With `reset`, reboot the
/// application first so the caller observes it coming up from the start.
///
/// On a non-reset open we clear the input buffer: a late frame buffered from a *previous*
/// run (e.g. a trailing `ShellResponse` from an earlier `tower exec`, still using the same
/// `cmd_id`) must not satisfy this run's wait. The reset path deliberately keeps the buffer:
/// `pulse_reset_into_app` already drops pre-reset bytes while the chip is held in reset,
/// and we want the boot `Hello` + early logs that arrive after release.
pub fn open_console(
    port: &str,
    reset: bool,
    read_timeout: Duration,
) -> Result<Box<dyn SerialPort>, OpenError> {
    let sp = open(port, read_timeout)?;
    if reset {
        return reset_and_reattach(port, sp, read_timeout);
    }
    let _ = sp.clear(ClearBuffer::Input);
    Ok(sp)
}

#[cfg(test)]
mod tests {
    use super::{Board, NATIVE_USB_CONSOLE, PickError, Port, choose, prefer_callout};

    fn port(name: &str, usb_serial: Option<&str>) -> Port {
        Port {
            name: name.into(),
            usb: true,
            usb_serial: usb_serial.map(String::from),
            usb_id: Some((0x0403, 0x6015)),
        }
    }

    /// One port is taken as is; among several, a wanted board kind breaks the tie only when it
    /// is the one port of that kind; otherwise the error holds every port, and names them with
    /// their kinds.
    #[test]
    fn choosing_a_port() {
        let core = port("/dev/ttyUSB0", Some("hio-core-module-2416969388"));
        let dongle = port("/dev/ttyUSB1", Some("bc-usb-dongle-r1.0-6435252593b5"));
        let other = port("/dev/ttyUSB2", Some("A50285BI"));
        let pick = |ports: &[Port], board| choose(ports.to_vec(), board);
        assert_eq!(
            pick(std::slice::from_ref(&core), Some(Board::RadioDongle)).unwrap(),
            "/dev/ttyUSB0"
        );
        let pair = [core.clone(), dongle.clone()];
        assert_eq!(pick(&pair, Some(Board::RadioDongle)).unwrap(), "/dev/ttyUSB1");
        assert_eq!(pick(&pair, Some(Board::CoreModule)).unwrap(), "/dev/ttyUSB0");
        let e = pick(&pair, None).unwrap_err();
        assert_eq!(
            e.to_string(),
            "several USB serial devices are connected: /dev/ttyUSB0 (Core Module), /dev/ttyUSB1 \
             (Radio Dongle)"
        );
        assert!(matches!(e, PickError::Several(ports) if ports == pair));
        let two_dongles = [
            dongle.clone(),
            port("/dev/ttyUSB3", Some("bc-usb-dongle-r1.0-1")),
            other,
        ];
        assert!(matches!(
            pick(&two_dongles, Some(Board::RadioDongle)),
            Err(PickError::Several(_))
        ));
        assert!(matches!(pick(&[], None), Err(PickError::None)));
    }

    /// The r1 USB CDC console is told apart from an r2 FTDI port by its USB id, and named so.
    #[test]
    fn a_core_module_r1_console_is_recognised() {
        let r1 = Port {
            usb_id: Some(NATIVE_USB_CONSOLE),
            ..port(
                "/dev/ttyACM0",
                Some("hio-core-module-r1-0123456789ABCDEF01234567"),
            )
        };
        assert!(r1.native_usb());
        assert_eq!(r1.board(), Some(Board::CoreModule));
        assert_eq!(r1.label(), "/dev/ttyACM0 (Core Module r1)");
        assert_eq!(r1.unit(), Some("0123456789ABCDEF01234567"));
        assert_eq!(
            port("/dev/ttyUSB2", Some("A50285BI-1")).unit(),
            None,
            "not a board"
        );
        // An r2 board (FTDI) and some other ST virtual COM port are not.
        assert!(!port("/dev/ttyUSB0", Some("hio-core-module-1")).native_usb());
        let st_vcp = Port {
            usb_id: Some(NATIVE_USB_CONSOLE),
            ..port("/dev/ttyACM1", Some("00000000001A"))
        };
        assert!(!st_vcp.native_usb());
    }

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn macos_dial_in_twin_is_dropped() {
        // One board on macOS: serialport lists both nodes; auto-detect must see exactly one.
        let got = prefer_callout(names(&["/dev/cu.usbserial-2110", "/dev/tty.usbserial-2110"]));
        assert_eq!(got, names(&["/dev/cu.usbserial-2110"]));
        // Order doesn't matter, and two real boards stay two.
        let got = prefer_callout(names(&[
            "/dev/tty.usbserial-A",
            "/dev/cu.usbserial-A",
            "/dev/cu.usbserial-B",
            "/dev/tty.usbserial-B",
        ]));
        assert_eq!(got, names(&["/dev/cu.usbserial-A", "/dev/cu.usbserial-B"]));
    }

    #[cfg(unix)]
    #[test]
    fn a_port_is_known_by_its_other_names() {
        assert_eq!(super::listed_name("COM3"), "COM3");
        // Not there (unplugged): as it was given, macOS's twin aside.
        assert_eq!(super::listed_name("/dev/cu.gone-tower"), "/dev/cu.gone-tower");
        assert_eq!(super::listed_name("/dev/tty.gone-tower"), "/dev/cu.gone-tower");
        // A link that every Unix has.
        let stdin = std::fs::canonicalize("/dev/stdin");
        if let Ok(real) = stdin {
            assert_eq!(super::listed_name("/dev/stdin"), real.to_str().unwrap());
        }
        // A link and a relative path outside `/dev`: both open the port, so both are its names.
        let dir = std::env::temp_dir().join(format!("tower-port-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("board");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/dev/null", &link).unwrap();
        assert_eq!(super::listed_name(link.to_str().unwrap()), "/dev/null");
        std::fs::remove_dir_all(&dir).unwrap();
        let cwd = std::env::current_dir().unwrap();
        let up = "../".repeat(cwd.components().count() - 1);
        assert_eq!(super::listed_name(&format!("{up}dev/null")), "/dev/null");
    }

    #[test]
    fn a_windows_port_has_one_name() {
        for name in ["COM5", "com5", r"\\.\COM5", r"\\.\com5", "//./COM5"] {
            assert_eq!(super::windows_name(name), "COM5", "{name}");
        }
        assert_eq!(super::windows_name("COM12"), "COM12");
    }

    #[test]
    fn a_board_is_known_whatever_the_case_of_its_serial_number() {
        let board = |s: &str| port("COM5", Some(s)).board();
        assert_eq!(board("HIO-CORE-MODULE-2416969388"), Some(Board::CoreModule));
        assert_eq!(board("BC-USB-DONGLE-R1.0-6435252593B5"), Some(Board::RadioDongle));
        assert_eq!(board("A50285BI"), None);
    }

    #[test]
    fn lone_tty_and_other_platforms_are_untouched() {
        // A tty. node without its cu. twin is kept; Linux/Windows names pass through.
        let v = names(&["/dev/tty.usbmodem1", "/dev/ttyUSB0", "/dev/ttyACM0", "COM3"]);
        assert_eq!(prefer_callout(v.clone()), v);
    }
}
