//! Serial-port selection and the console line-control pulse (NRST/BOOT0 over RTS/DTR).
//!
//! This is the host side of attaching to a TOWER device's framed console: pick the USB
//! serial port, open it at the console baud, and drive the modem lines to a known state so
//! merely opening the port can't leave the MCU held in reset. The reset pulse mirrors tower-flasher.

#[cfg(any(windows, test))]
use std::collections::HashMap;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};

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
    fn from_usb_serial(serial: &str) -> Option<Self> {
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

/// Every serial port, macOS's dial-in twins folded away (see [`prefer_callout`]). On Windows a USB
/// serial number comes in lower case, an FTDI board's from its USB device (`windows_usb_serial`).
pub fn enumerate(what: &str) -> Result<Vec<Port>> {
    let ports: Vec<Port> = serialport::available_ports()
        .context(what.to_string())?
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
    #[cfg(windows)]
    let ports = with_windows_serials(ports, &crate::windows::ftdi_parents());
    let keep = prefer_callout(ports.iter().map(|p| p.name.clone()).collect());
    Ok(ports.into_iter().filter(|p| keep.contains(&p.name)).collect())
}

/// The USB ports with their serial numbers as [`windows_usb_serial`] reads them (pure); `parents`
/// is the USB device behind each FTDI port, by the port's name.
#[cfg(any(windows, test))]
fn with_windows_serials(ports: Vec<Port>, parents: &HashMap<String, String>) -> Vec<Port> {
    ports
        .into_iter()
        .map(|p| {
            let parent = parents.get(&p.name).map(String::as_str);
            let usb_serial = p
                .usb
                .then(|| windows_usb_serial(p.usb_serial.as_deref(), parent))
                .flatten();
            Port { usb_serial, ..p }
        })
        .collect()
}

/// The USB serial number of a Windows port (pure): the last part of `parent`, the device id of the
/// USB device behind the port, else what `serialport` `reported`. In lower case, as the boards
/// carry it: Windows shows a Core Module's in capitals. An empty number is none, and neither is an
/// id Windows made up from the USB socket for a device without a number (it contains a `&`).
#[cfg(any(windows, test))]
fn windows_usb_serial(reported: Option<&str>, parent: Option<&str>) -> Option<String> {
    let number = |s: &str| (!s.is_empty() && !s.contains('&')).then(|| s.to_ascii_lowercase());
    parent
        .and_then(|id| id.rsplit_once('\\'))
        .and_then(|(_, last)| number(last))
        .or_else(|| reported.and_then(number))
}

/// USB serial ports, filtered to the kinds a TOWER board presents across platforms.
/// Propagates the enumeration error (as `tower devices` does) rather than swallowing it into an
/// empty list, so `pick_port` can tell "no ports attached" apart from "couldn't enumerate"
/// (e.g. no udev in a container) and report the real cause.
pub fn usb_ports() -> Result<Vec<String>> {
    Ok(usb_port_list()?.into_iter().map(|p| p.name).collect())
}

/// [`usb_ports`] with what the OS says of each.
pub fn usb_port_list() -> Result<Vec<Port>> {
    Ok(enumerate("enumerating serial ports")?
        .into_iter()
        .filter(Port::usb_like)
        .collect())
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

/// Resolve the serial-port path to use: the explicit `--device`, else the sole USB serial
/// device. Ambiguity (zero or several) is an error telling the user to pass `--device`; a
/// failed enumeration surfaces its own cause (not a misleading "no device found").
pub fn pick_port(explicit: Option<String>) -> Result<String> {
    pick_port_for(explicit, None)
}

/// [`pick_port`], except that among several USB serial devices the one `board` is chosen when
/// it is the only one of its kind (`tower gateway` takes the Radio Dongle next to a Core Module
/// that is being flashed or watched).
pub fn pick_port_for(explicit: Option<String>, board: Option<Board>) -> Result<String> {
    if let Some(p) = explicit {
        return Ok(p);
    }
    let (name, preferred) = choose(usb_port_list()?, board)?;
    if preferred && let Some(b) = board {
        tracing::info!(
            "using the {} on {name} (pass -d/--device to pick another)",
            b.name()
        );
    }
    Ok(name)
}

/// The ports the user has to choose from: several, and `board` does not settle it. Empty when
/// [`pick_port_for`] needs no answer, or fails with a reason of its own (nothing connected, the
/// ports cannot be listed).
pub fn undecided(board: Option<Board>) -> Vec<Port> {
    let ports = usb_port_list().unwrap_or_default();
    if ports.is_empty() || choose(ports.clone(), board).is_ok() {
        return Vec::new();
    }
    ports
}

/// The decision of [`pick_port_for`] (pure): the port, and whether `board` broke a tie.
fn choose(ports: Vec<Port>, board: Option<Board>) -> Result<(String, bool)> {
    if ports.len() == 1 {
        return Ok((ports.into_iter().next().unwrap().name, false));
    }
    if ports.is_empty() {
        bail!(
            "no USB serial device found: plug in the board (with a data cable) or pass -d/--device \
             (`tower devices` lists every port)"
        );
    }
    if let Some(b) = board {
        let mut of_kind = ports.iter().filter(|p| p.board() == Some(b));
        if let (Some(only), None) = (of_kind.next(), of_kind.next()) {
            return Ok((only.name.clone(), true));
        }
    }
    let labels: Vec<String> = ports.iter().map(Port::label).collect();
    bail!(
        "multiple USB serial devices; pass -d/--device (one of: {})",
        labels.join(", ")
    )
}

/// `port` as the OS lists it: a link (`/dev/serial/by-id/...`) followed, and macOS's dial-in name
/// for a port turned into the call-out one ([`prefer_callout`]). Never opens the port.
fn listed_name(port: &str) -> String {
    if !port.starts_with("/dev/") {
        return port.to_string(); // Windows: COM ports have one name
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

/// Whether `name` is the USB CDC console of a Core Module r1.x (looked up among the ports the OS
/// lists now; a port that is not there is not one).
pub fn is_native_usb_console(name: &str) -> Result<bool> {
    let name = listed_name(name);
    Ok(enumerate("enumerating serial ports")?
        .iter()
        .any(|p| p.name == name && p.native_usb()))
}

/// Open the console port at 115200 baud with a short read timeout (so read loops can poll).
pub fn open(port: &str) -> Result<Box<dyn serialport::SerialPort>> {
    serialport::new(port, 115_200)
        .timeout(Duration::from_millis(200))
        .open()
        .with_context(|| format!("opening {port}"))
}

// ---- console line control (NRST/BOOT0 over RTS/DTR) -----------------------
//
// The AUTHORITATIVE copy of this sequence lives in tower-flasher (crates/flasher/src/port.rs:
// `open_with` / `reset_into_app`). We keep a minimal local pulse so a console
// command can reset on the *same* handle it streams from and thus capture boot
// output from the very first byte; reopening the port would drop the `Hello` +
// early logs and re-undefine the line state. RTS->NRST, DTR->BOOT0; (true,true)
// is the safe "run" baseline.
//
// The tuned *delays* are not copied: they come straight from tower-flasher's public
// constants below, so the two cannot drift apart (a rename there becomes a compile
// error here). The line polarity/ordering is basic,
// stable bridge wiring.
//
// Convergence opportunity:
// `tower_flasher::port::Port::from_handle(sp)` + `reset_into_app_no_settle()` implement the same run-baseline + pulse over a
// borrowed handle. We don't call it here for one reason: our console pulse clears
// the input buffer *while the chip is held in reset* (dropping pre-reset garbage so
// the boot `Hello` isn't preceded by junk), and `reset_into_app_no_settle` has no
// mid-reset clear hook; clearing after release would race the boot bytes we want.
// If tower-flasher grows a mid-reset-clear variant, drop this fork for `from_handle`.

/// Drive RTS/DTR to the run baseline so merely opening the port can't leave the
/// MCU held in reset by whatever level the USB bridge asserts on open. Mirrors
/// tower-flasher's `open_with` (and reuses its tuned `RUN_SETTLE`).
///
/// DTR goes first: Windows opens a port with both lines off, and RTS alone is the RESET pulse. The
/// board would reboot at every open and miss what it is asked first. DTR alone only raises BOOT0,
/// which the chip reads at a reset.
pub fn set_run_baseline(sp: &mut dyn serialport::SerialPort) -> Result<()> {
    sp.write_data_terminal_ready(true)?;
    sp.write_request_to_send(true)?;
    std::thread::sleep(tower_flasher::port::RUN_SETTLE);
    Ok(())
}

/// Pulse NRST to reboot into the application (BOOT0 low) so the caller can capture
/// boot output from byte 0. Mirrors tower-flasher's `reset_into_app` (reusing its tuned
/// `RESET_PULSE`) minus the post-boot settle (we want the boot logs), plus a
/// mid-reset input-buffer clear tower-flasher's no-settle variant doesn't offer.
pub fn pulse_reset_into_app(sp: &mut dyn serialport::SerialPort) -> Result<()> {
    sp.write_request_to_send(true)?; // RTS asserted
    sp.write_data_terminal_ready(false)?; // BOOT0 low -> RESET asserted
    std::thread::sleep(tower_flasher::port::RESET_PULSE);
    let _ = sp.clear(serialport::ClearBuffer::Input); // drop pre-reset bytes while held in reset
    sp.write_request_to_send(false)?; // RESET released -> boot the app
    Ok(())
}

/// An open console port. Closing it (the drop) leaves the board running: RTS goes off before DTR.
/// Windows, left to close the port itself, switches DTR off first, and RTS alone is the RESET pulse:
/// the board rebooted at every close (measured on a Core Module). A process that ends without
/// dropping the port still closes it that way.
pub struct Console(pub Box<dyn serialport::SerialPort>);

impl std::ops::Deref for Console {
    type Target = dyn serialport::SerialPort;

    fn deref(&self) -> &Self::Target {
        &*self.0
    }
}

impl std::ops::DerefMut for Console {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut *self.0
    }
}

impl Read for Console {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for Console {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl Drop for Console {
    fn drop(&mut self) {
        // The board may be unplugged by now: there is nothing left to do then.
        let _ = self.0.write_request_to_send(false);
        let _ = self.0.write_data_terminal_ready(false);
    }
}

/// How long a Core Module r1 may take to leave the bus after its reset, and to come back.
const NATIVE_USB_GONE: Duration = Duration::from_secs(2);
const NATIVE_USB_BACK: Duration = Duration::from_secs(8);
const REATTACH_POLL: Duration = Duration::from_millis(50);

/// Reset the board behind `sp` into its application and hand back a console on it. A bridge (FTDI)
/// stays on the bus, and so does `sp`. A Core Module r1 is its own USB device: the reset takes the
/// port away, `sp` is dead, and the board comes back as a new device a moment later. `open` opens
/// it again; its firmware keeps the first lines of the boot (the `Hello` among them) for that.
fn reset_and_reattach(
    port: &str,
    mut sp: Console,
    open: impl Fn() -> Result<Box<dyn serialport::SerialPort>>,
) -> Result<Console> {
    // Asked before the reset: after it, the port is not there to be asked about.
    let native = is_native_usb_console(port).unwrap_or(false);
    let listed = listed_name(port);
    pulse_reset_into_app(&mut *sp)?;
    tracing::info!("reset into application");
    if !native {
        return Ok(sp);
    }
    drop(sp);
    let there = || usb_ports().is_ok_and(|ports| ports.contains(&listed));
    let begin = Instant::now();
    while there() && begin.elapsed() < NATIVE_USB_GONE {
        std::thread::sleep(REATTACH_POLL);
    }
    loop {
        // Both can fail while the device is still settling.
        let attached = open().map(Console).and_then(|mut sp| {
            set_run_baseline(&mut *sp)?;
            Ok(sp)
        });
        match attached {
            Ok(sp) => return Ok(sp),
            Err(e) if begin.elapsed() >= NATIVE_USB_BACK => {
                return Err(e.context(format!("{port} did not come back after the reset")));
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
pub fn open_console(port: &str, reset: bool) -> Result<Console> {
    attach(port, reset, || open(port))
}

fn attach(
    port: &str,
    reset: bool,
    open: impl Fn() -> Result<Box<dyn serialport::SerialPort>>,
) -> Result<Console> {
    let mut sp = Console(open()?);
    set_run_baseline(&mut *sp)?;
    if reset {
        return reset_and_reattach(port, sp, open);
    }
    let _ = sp.clear(serialport::ClearBuffer::Input);
    Ok(sp)
}

/// Like [`open_console`] but with a short read timeout so the TUI's drain loop stays snappy
/// (it polls the keyboard between reads and can't afford to block on a quiet link). Same
/// line-state / reset / stale-input handling as [`open_console`]. Kept fallible so the
/// console's *first* open is fatal: a bad `--device` exits 1 instead of spinning in the
/// reconnect loop (the contract the streaming commands already honour).
pub fn open_console_responsive(port: &str, reset: bool) -> Result<Console> {
    attach(port, reset, || {
        serialport::new(port, 115_200)
            .timeout(Duration::from_millis(10))
            .open()
            .with_context(|| format!("opening {port}"))
    })
}

#[cfg(test)]
mod tests {
    use super::{
        Board, HashMap, NATIVE_USB_CONSOLE, Port, choose, prefer_callout, windows_usb_serial,
        with_windows_serials,
    };

    fn port(name: &str, usb_serial: Option<&str>) -> Port {
        Port {
            name: name.into(),
            usb: true,
            usb_serial: usb_serial.map(String::from),
            usb_id: Some((0x0403, 0x6015)),
        }
    }

    /// One port is taken as is; among several, a wanted board kind breaks the tie only when it
    /// is the one port of that kind; otherwise the error names every port with its kind.
    #[test]
    fn choosing_a_port() {
        let core = port("/dev/ttyUSB0", Some("hio-core-module-2416969388"));
        let dongle = port("/dev/ttyUSB1", Some("bc-usb-dongle-r1.0-6435252593b5"));
        let other = port("/dev/ttyUSB2", Some("A50285BI"));
        assert_eq!(
            choose(vec![core.clone()], Some(Board::RadioDongle)).unwrap(),
            ("/dev/ttyUSB0".into(), false)
        );
        let pair = vec![core.clone(), dongle.clone()];
        assert_eq!(
            choose(pair.clone(), Some(Board::RadioDongle)).unwrap(),
            ("/dev/ttyUSB1".into(), true)
        );
        assert_eq!(
            choose(pair.clone(), Some(Board::CoreModule)).unwrap(),
            ("/dev/ttyUSB0".into(), true)
        );
        let e = format!("{:#}", choose(pair, None).unwrap_err());
        assert!(
            e.contains("/dev/ttyUSB0 (Core Module), /dev/ttyUSB1 (Radio Dongle)"),
            "{e}"
        );
        let two_dongles = vec![
            dongle.clone(),
            port("/dev/ttyUSB3", Some("bc-usb-dongle-r1.0-1")),
            other,
        ];
        assert!(choose(two_dongles, Some(Board::RadioDongle)).is_err());
        assert!(choose(Vec::new(), None).is_err());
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

    /// The device ids as Windows shows them, measured on hardware (2026-12-30).
    #[test]
    fn a_windows_serial_number_comes_from_the_usb_device() {
        let dongle = Some("bc-usb-dongle-r1.0-8cf56936bcb1".to_string());
        // The dongle's port has no number, its parent has it, in either case.
        for parent in [
            r"USB\VID_0403&PID_6015\bc-usb-dongle-r1.0-8cf56936bcb1",
            r"USB\VID_0403&PID_6015\BC-USB-DONGLE-R1.0-8CF56936BCB1",
        ] {
            for reported in [None, Some(""), Some("6"), Some("6&17CD4C6&0&0000")] {
                assert_eq!(windows_usb_serial(reported, Some(parent)), dongle, "{reported:?}");
            }
        }
        // A Core Module's port has it in capitals: recognised with and without the parent.
        let reported = Some("HIO-CORE-MODULE-2416970253");
        let core = windows_usb_serial(reported, None);
        assert_eq!(core.as_deref(), Some("hio-core-module-2416970253"));
        let parent = r"USB\VID_0403&PID_6015\HIO-CORE-MODULE-2416970253";
        assert_eq!(windows_usb_serial(reported, Some(parent)), core);
        assert_eq!(
            port("COM3", core.as_deref()).board(),
            Some(Board::CoreModule),
            "in capitals it was not recognised"
        );
        // An id made from the socket is no number, wherever it stands; neither is nothing.
        let socket = Some(r"USB\VID_0403&PID_6015\6&17CD4C6&0&2");
        for (reported, parent) in [
            (None, None),
            (Some(""), None),
            (Some("6&17CD4C6&0&2"), None),
            (None, socket),
            (None, Some("")),
            (None, Some(r"USB\VID_0403&PID_6015\")),
        ] {
            assert_eq!(
                windows_usb_serial(reported, parent),
                None,
                "{reported:?} {parent:?}"
            );
        }
        // A lookup that found no number keeps what serialport said.
        assert_eq!(
            windows_usb_serial(Some("A50285BI"), socket).as_deref(),
            Some("a50285bi")
        );
    }

    #[test]
    fn each_windows_port_gets_the_number_of_its_own_usb_device() {
        let parents = HashMap::from([(
            "COM4".to_string(),
            r"USB\VID_0403&PID_6015\bc-usb-dongle-r1.0-8cf56936bcb1".to_string(),
        )]);
        let ports = vec![
            port("COM3", Some("HIO-CORE-MODULE-2416970253")),
            port("COM4", None),
        ];
        let serials: Vec<_> = with_windows_serials(ports, &parents)
            .into_iter()
            .map(|p| (p.name, p.usb_serial.unwrap_or_default()))
            .collect();
        let expected = [
            ("COM3", "hio-core-module-2416970253"),
            ("COM4", "bc-usb-dongle-r1.0-8cf56936bcb1"),
        ];
        assert_eq!(
            serials,
            expected.map(|(name, serial)| (name.into(), serial.into()))
        );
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
    }

    #[test]
    fn lone_tty_and_other_platforms_are_untouched() {
        // A tty. node without its cu. twin is kept; Linux/Windows names pass through.
        let v = names(&["/dev/tty.usbmodem1", "/dev/ttyUSB0", "/dev/ttyACM0", "COM3"]);
        assert_eq!(prefer_callout(v.clone()), v);
    }
}
