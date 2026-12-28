//! Serial-port selection and the console line-control pulse (NRST/BOOT0 over RTS/DTR).
//!
//! This is the host side of attaching to a TOWER device's framed console: pick the USB
//! serial port, open it at the console baud, and drive the modem lines to a known state so
//! merely opening the port can't leave the MCU held in reset. The reset pulse mirrors tower-flasher.

use std::time::Duration;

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

    /// `/dev/cu.usbserial-2110 (Core Module)`, for a choice the user has to make.
    pub fn label(&self) -> String {
        match self.board() {
            Some(_) if self.native_usb() => format!("{} (Core Module r1)", self.name),
            Some(b) => format!("{} ({})", self.name, b.name()),
            None => self.name.clone(),
        }
    }
}

/// Every serial port, macOS's dial-in twins folded away (see [`prefer_callout`]).
pub fn enumerate(what: &str) -> Result<Vec<Port>> {
    let ports: Vec<Port> = serialport::available_ports()
        .context(what.to_string())?
        .into_iter()
        .map(|p| match p.port_type {
            serialport::SerialPortType::UsbPort(info) => Port {
                name: p.port_name,
                usb: true,
                // A bridge that reports an empty one has none (an unprogrammed EEPROM).
                usb_serial: info.serial_number.filter(|s| !s.trim().is_empty()),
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

/// USB serial ports, filtered to the kinds a TOWER board presents across platforms.
/// Propagates the enumeration error (as `tower devices` does) rather than swallowing it into an
/// empty list, so `pick_port` can tell "no ports attached" apart from "couldn't enumerate"
/// (e.g. no udev in a container) and report the real cause.
pub fn usb_ports() -> Result<Vec<String>> {
    Ok(usb_port_list()?.into_iter().map(|p| p.name).collect())
}

fn usb_port_list() -> Result<Vec<Port>> {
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

/// One name per serial device, for telling whether two names are the same port: a link resolved
/// (Linux's `/dev/serial/by-id/...`), and macOS's dial-in twin `/dev/tty.X` taken as its
/// `/dev/cu.X`, which the ports are listed by.
pub fn port_key(port: &str) -> String {
    let resolved = std::fs::canonicalize(port)
        .ok()
        .and_then(|p| p.to_str().map(str::to_string))
        .unwrap_or_else(|| port.to_string());
    match resolved.strip_prefix("/dev/tty.") {
        Some(rest) => format!("/dev/cu.{rest}"),
        None => resolved,
    }
}

/// Whether `a` and `b` name the same serial device.
pub fn same_port(a: &str, b: &str) -> bool {
    a == b || port_key(a) == port_key(b)
}

/// Where the dongle with the USB serial number `serial`, last on the port `old`, is among `ports`
/// (the one rule of the bridge's reconnect and of the hub's "the gateway's port"): the one port
/// that carries the number, in whatever socket; when several do (bridges whose serial numbers
/// were never programmed apart), the one of them named `old`; none while no port carries it, so
/// another device put into the old socket is never taken for the dongle.
pub fn dongle_port<'a>(serial: &str, old: &str, ports: &'a [Port]) -> Option<&'a Port> {
    dongle_among(&carriers(serial, ports), old)
}

/// The ports among `ports` that carry the USB serial number `serial`, in their order: one for a
/// dongle, several for twins (bridges whose serial numbers were never programmed apart).
pub fn carriers<'a>(serial: &str, ports: &'a [Port]) -> Vec<&'a Port> {
    ports
        .iter()
        .filter(|p| p.usb_serial.as_deref() == Some(serial))
        .collect()
}

/// [`dongle_port`] among the ports that carry its serial number ([`carriers`]): the only one,
/// else the one of them named `old`.
pub fn dongle_among<'a>(carriers: &[&'a Port], old: &str) -> Option<&'a Port> {
    match carriers {
        [only] => Some(only),
        _ => carriers.iter().copied().find(|p| same_port(&p.name, old)),
    }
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

// ---- the gateway's Radio Dongle (TOWER Playground) -------------------------

/// How [`pick_dongle`] chose the gateway's port.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Chosen {
    /// The settings name the port.
    Configured,
    /// The Radio Dongle used last, found by its USB serial number in whatever socket.
    Remembered,
    /// The one Radio Dongle plugged in, taken while the one used last is absent.
    Substitute,
    /// The one Radio Dongle plugged in, none used before.
    Only,
}

/// The gateway's port, as [`pick_dongle`] chose it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picked {
    pub port: String,
    /// The port's USB serial number: `None` for a port without one, or a configured port the OS
    /// does not list now.
    pub usb_serial: Option<String>,
    pub chosen: Chosen,
}

/// Why [`pick_dongle`] chose no port. Its `Display` is the reason, in the app's words (the
/// settings to change); it names only Radio Dongles, never a Core Module, which is a node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoDongle {
    /// No Radio Dongle, nor a lone USB serial port of no known board.
    Absent { core_modules: usize },
    /// Several Radio Dongles, none of them the one used last (`remembered`, if any).
    Several {
        remembered: Option<String>,
        dongles: Vec<Port>,
    },
    /// The USB serial number of the dongle used last is on more than one port (bridges whose
    /// serial numbers were never programmed apart): only a port can tell them apart.
    Duplicate { serial: String, ports: Vec<Port> },
    /// The ports could not be listed.
    Enumerate(String),
}

impl NoDongle {
    /// The ports the settings can choose between (empty when there is no choice).
    pub fn candidates(&self) -> &[Port] {
        match self {
            Self::Several { dongles: ports, .. } | Self::Duplicate { ports, .. } => ports,
            Self::Absent { .. } | Self::Enumerate(_) => &[],
        }
    }
}

impl std::fmt::Display for NoDongle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let by_serial = |dongles: &[Port]| {
            dongles
                .iter()
                .map(|p| format!("{} ({})", p.usb_serial.as_deref().unwrap_or("?"), p.name))
                .collect::<Vec<_>>()
                .join(", ")
        };
        match self {
            Self::Absent { core_modules: 0 } => write!(f, "no Radio Dongle on USB: plug one in"),
            Self::Absent { core_modules: 1 } => write!(
                f,
                "no Radio Dongle on USB (only 1 Core Module, which is a node): plug one in"
            ),
            Self::Absent { core_modules: n } => write!(
                f,
                "no Radio Dongle on USB (only {n} Core Modules, which are each a node): plug one in"
            ),
            Self::Several {
                remembered: None,
                dongles,
            } => write!(
                f,
                "{} Radio Dongles on USB and none used before: set gateway.dongle to one of them: {}",
                dongles.len(),
                by_serial(dongles)
            ),
            Self::Several {
                remembered: Some(serial),
                dongles,
            } => write!(
                f,
                "{} Radio Dongles on USB, but not the one chosen for the gateway ({serial}): plug it in, or set \
                 gateway.dongle to one of them: {}",
                dongles.len(),
                by_serial(dongles)
            ),
            Self::Duplicate { serial, ports } => write!(
                f,
                "the Radio Dongle chosen for the gateway ({serial}) is on {} ports, which carry the same USB serial \
                 number: set gateway.port to one of them: {}",
                ports.len(),
                ports
                    .iter()
                    .map(|p| p.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Self::Enumerate(e) => write!(f, "{e}"),
        }
    }
}

/// The gateway's port among the ports the OS lists now: the one `explicit` names (the settings'
/// `gateway.port`), else the dongle whose USB serial number is `remembered` (the one used last),
/// else the one Radio Dongle plugged in. See [`choose_dongle`].
pub fn pick_dongle(explicit: Option<&str>, remembered: Option<&str>) -> Result<Picked, NoDongle> {
    match enumerate("listing serial ports") {
        Ok(ports) => choose_dongle(&ports, explicit, remembered),
        // A configured port is tried even so (its serial number unknown).
        Err(e) if explicit.is_some() => {
            tracing::debug!("{e:#}: the configured port's USB serial number is unknown");
            choose_dongle(&[], explicit, remembered)
        }
        Err(e) => Err(NoDongle::Enumerate(format!("{e:#}"))),
    }
}

/// The decision of [`pick_dongle`] over listed `ports` (nothing is opened; a configured port's
/// name is resolved as [`same_port`] does). In order:
///
/// 1. `explicit`: that port, whatever is there (`Configured`);
/// 2. `remembered` on one port: that port (`Remembered`), also when it runs other firmware (the
///    gateway refuses it then; there is no fall-through to another dongle); on several ports:
///    [`NoDongle::Duplicate`];
/// 3. one Radio Dongle: that one (`Substitute` when another is remembered, `Only` otherwise);
///    several: [`NoDongle::Several`];
/// 4. no Radio Dongle but one USB serial port of no known board (a dongle whose bridge predates
///    the serial numbers): that port, as in 3;
/// 5. else [`NoDongle::Absent`]. A Core Module is never chosen: it is a node.
///
/// An empty `remembered` is none.
pub fn choose_dongle(
    ports: &[Port],
    explicit: Option<&str>,
    remembered: Option<&str>,
) -> Result<Picked, NoDongle> {
    let picked = |p: &Port, chosen| Picked {
        port: p.name.clone(),
        usb_serial: p.usb_serial.clone(),
        chosen,
    };
    if let Some(port) = explicit {
        return Ok(Picked {
            port: port.to_string(),
            usb_serial: ports
                .iter()
                .find(|p| same_port(&p.name, port))
                .and_then(|p| p.usb_serial.clone()),
            chosen: Chosen::Configured,
        });
    }
    let remembered = remembered.filter(|r| !r.is_empty());
    if let Some(serial) = remembered {
        let at = carriers(serial, ports);
        match at[..] {
            [] => {}
            [port] => return Ok(picked(port, Chosen::Remembered)),
            _ => {
                return Err(NoDongle::Duplicate {
                    serial: serial.to_string(),
                    ports: at.into_iter().cloned().collect(),
                });
            }
        }
    }
    let lone = if remembered.is_some() {
        Chosen::Substitute
    } else {
        Chosen::Only
    };
    let dongles: Vec<&Port> = ports
        .iter()
        .filter(|p| p.board() == Some(Board::RadioDongle))
        .collect();
    match dongles[..] {
        [only] => return Ok(picked(only, lone)),
        [] => {}
        _ => {
            return Err(NoDongle::Several {
                remembered: remembered.map(str::to_string),
                dongles: dongles.into_iter().cloned().collect(),
            });
        }
    }
    let unknown: Vec<&Port> = ports
        .iter()
        .filter(|p| p.usb_like() && p.board().is_none())
        .collect();
    if let [only] = unknown[..] {
        return Ok(picked(only, lone));
    }
    Err(NoDongle::Absent {
        core_modules: ports
            .iter()
            .filter(|p| p.board() == Some(Board::CoreModule))
            .count(),
    })
}

/// Whether `name` is the USB CDC console of a Core Module r1.x (looked up among the ports the OS
/// lists now; a port that is not there is not one).
pub fn is_native_usb_console(name: &str) -> Result<bool> {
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
pub fn set_run_baseline(sp: &mut dyn serialport::SerialPort) -> Result<()> {
    sp.write_request_to_send(true)?;
    sp.write_data_terminal_ready(true)?;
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

/// Open a console port with the lines in a known state. With `reset`, reboot the
/// application first so the caller observes it coming up from the start.
///
/// On a non-reset open we clear the input buffer: a late frame buffered from a *previous*
/// run (e.g. a trailing `ShellResponse` from an earlier `tower exec`, still using the same
/// `cmd_id`) must not satisfy this run's wait. The reset path deliberately keeps the buffer:
/// `pulse_reset_into_app` already drops pre-reset bytes while the chip is held in reset,
/// and we want the boot `Hello` + early logs that arrive after release.
pub fn open_console(port: &str, reset: bool) -> Result<Box<dyn serialport::SerialPort>> {
    let mut sp = open(port)?;
    set_run_baseline(&mut *sp)?;
    if reset {
        pulse_reset_into_app(&mut *sp)?;
        tracing::info!("reset into application");
    } else {
        let _ = sp.clear(serialport::ClearBuffer::Input);
    }
    Ok(sp)
}

/// Like [`open_console`] but with a short read timeout so the TUI's drain loop stays snappy
/// (it polls the keyboard between reads and can't afford to block on a quiet link). Same
/// line-state / reset / stale-input handling as [`open_console`]. Kept fallible so the
/// console's *first* open is fatal: a bad `--device` exits 1 instead of spinning in the
/// reconnect loop (the contract the streaming commands already honour).
pub fn open_console_responsive(port: &str, reset: bool) -> Result<Box<dyn serialport::SerialPort>> {
    let mut sp = serialport::new(port, 115_200)
        .timeout(Duration::from_millis(10))
        .open()
        .with_context(|| format!("opening {port}"))?;
    set_run_baseline(&mut *sp)?;
    if reset {
        pulse_reset_into_app(&mut *sp)?;
        tracing::info!("reset into application");
    } else {
        let _ = sp.clear(serialport::ClearBuffer::Input);
    }
    Ok(sp)
}

#[cfg(test)]
mod tests {
    use super::{
        Board, Chosen, NATIVE_USB_CONSOLE, NoDongle, Picked, Port, choose, choose_dongle, dongle_port,
        port_key, prefer_callout, same_port,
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

    /// The gateway's dongle, row by row of T54's table: the configured port, the one used last
    /// (in any socket, whatever it runs), the one dongle (a substitute when another is
    /// remembered), a lone port of no known board, else a reason that names only dongles.
    #[test]
    fn choosing_the_gateways_dongle() {
        const A: &str = "bc-usb-dongle-r1.0-8cf56936bcb1";
        const B: &str = "bc-usb-dongle-r1.0-0e4951c19b97";
        let a = port("/dev/cu.usbserial-14330", Some(A));
        let b = port("/dev/cu.usbserial-14120", Some(B));
        let core = port("/dev/cu.usbserial-14130", Some("hio-core-module-2416969388"));
        let plain = port("/dev/ttyUSB0", Some("A50285BI"));
        let bare = port("/dev/ttyUSB1", None);
        let ok = |p: &Port, chosen| {
            Ok(Picked {
                port: p.name.clone(),
                usb_serial: p.usb_serial.clone(),
                chosen,
            })
        };
        let all = [core.clone(), a.clone(), b.clone()];

        // 1. A configured port, with its serial number when the OS lists it (under either of
        // macOS's names), whatever is there.
        assert_eq!(
            choose_dongle(&all, Some("/dev/cu.usbserial-14120"), Some(A)),
            ok(&b, Chosen::Configured)
        );
        assert_eq!(
            choose_dongle(&all, Some("/dev/tty.usbserial-14120"), Some(A))
                .unwrap()
                .usb_serial
                .as_deref(),
            Some(B)
        );
        assert_eq!(
            choose_dongle(&[], Some("/dev/ttyS9"), None),
            Ok(Picked {
                port: "/dev/ttyS9".into(),
                usb_serial: None,
                chosen: Chosen::Configured
            })
        );
        // 2. The one used last, alone or among others, in any socket; also a Core Module's
        // serial (the gateway refuses it then: no fall-through to the other dongle).
        assert_eq!(choose_dongle(&all, None, Some(A)), ok(&a, Chosen::Remembered));
        assert_eq!(
            choose_dongle(std::slice::from_ref(&a), None, Some(A)),
            ok(&a, Chosen::Remembered)
        );
        let moved = port("/dev/cu.usbserial-99999", Some(A));
        assert_eq!(
            choose_dongle(&[b.clone(), moved.clone()], None, Some(A)),
            ok(&moved, Chosen::Remembered)
        );
        assert_eq!(
            choose_dongle(&all, None, core.usb_serial.as_deref()),
            ok(&core, Chosen::Remembered)
        );
        // 3. Its serial number on two ports: only a port can choose.
        let twin = port("/dev/cu.usbserial-14110", Some(A));
        let e = choose_dongle(&[a.clone(), twin.clone(), b.clone()], None, Some(A)).unwrap_err();
        assert_eq!(e.candidates(), [a.clone(), twin]);
        assert_eq!(
            e.to_string(),
            "the Radio Dongle chosen for the gateway (bc-usb-dongle-r1.0-8cf56936bcb1) is on 2 ports, which carry \
             the same USB serial number: set gateway.port to one of them: /dev/cu.usbserial-14330, \
             /dev/cu.usbserial-14110"
        );
        // 4. None used before, or not plugged in: the one dongle, beside a Core Module and other
        // ports.
        let one = [core.clone(), b.clone(), plain.clone()];
        assert_eq!(choose_dongle(&one, None, None), ok(&b, Chosen::Only));
        assert_eq!(
            choose_dongle(&one, None, Some("")),
            ok(&b, Chosen::Only),
            "empty is none"
        );
        assert_eq!(choose_dongle(&one, None, Some(A)), ok(&b, Chosen::Substitute));
        // 5. Several dongles and none of them remembered: the reason lists the dongles alone.
        let e = choose_dongle(&all, None, None).unwrap_err();
        assert_eq!(e.candidates(), [a.clone(), b.clone()]);
        assert_eq!(
            e.to_string(),
            "2 Radio Dongles on USB and none used before: set gateway.dongle to one of them: \
             bc-usb-dongle-r1.0-8cf56936bcb1 (/dev/cu.usbserial-14330), \
             bc-usb-dongle-r1.0-0e4951c19b97 (/dev/cu.usbserial-14120)"
        );
        let c = port("/dev/cu.usbserial-14100", Some("bc-usb-dongle-r1.0-1"));
        let e = choose_dongle(&[core.clone(), b.clone(), c.clone()], None, Some(A)).unwrap_err();
        assert_eq!(e.candidates(), [b.clone(), c]);
        assert_eq!(
            e.to_string(),
            "2 Radio Dongles on USB, but not the one chosen for the gateway (bc-usb-dongle-r1.0-8cf56936bcb1): \
             plug it in, or set gateway.dongle to one of them: bc-usb-dongle-r1.0-0e4951c19b97 \
             (/dev/cu.usbserial-14120), bc-usb-dongle-r1.0-1 (/dev/cu.usbserial-14100)"
        );
        assert!(!e.to_string().contains("Core Module"));
        // 6. No dongle known, but one port of no known board (a serial number or none): tried.
        assert_eq!(
            choose_dongle(&[plain.clone(), core.clone()], None, None),
            ok(&plain, Chosen::Only)
        );
        assert_eq!(
            choose_dongle(std::slice::from_ref(&bare), None, Some(A)),
            ok(&bare, Chosen::Substitute)
        );
        // 7. Nothing to try: a Core Module alone is not the gateway; two unknown ports are no
        // choice either.
        let e = choose_dongle(std::slice::from_ref(&core), None, None).unwrap_err();
        assert_eq!(e, NoDongle::Absent { core_modules: 1 });
        assert_eq!(
            e.to_string(),
            "no Radio Dongle on USB (only 1 Core Module, which is a node): plug one in"
        );
        assert!(e.candidates().is_empty());
        let e = choose_dongle(&[plain, bare], None, Some(A)).unwrap_err();
        assert_eq!(e.to_string(), "no Radio Dongle on USB: plug one in");
        assert_eq!(
            choose_dongle(&[], None, None),
            Err(NoDongle::Absent { core_modules: 0 })
        );
        let two_cores = [core.clone(), port("/dev/ttyUSB5", Some("hio-core-module-1"))];
        assert_eq!(
            choose_dongle(&two_cores, None, None).unwrap_err().to_string(),
            "no Radio Dongle on USB (only 2 Core Modules, which are each a node): plug one in"
        );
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
    fn a_dongle_is_found_by_its_serial_number_and_twins_by_their_name() {
        const OURS: &str = "bc-usb-dongle-r1.0-8cf56936bcb1";
        let old = "/dev/cu.usbserial-14330";
        let found = |ports: &[Port]| dongle_port(OURS, old, ports).map(|p| p.name.clone());
        let here = port(old, Some(OURS));
        let moved = port("/dev/cu.usbserial-14120", Some(OURS));
        let core = port("/dev/cu.usbserial-14130", Some("hio-core-module-1"));
        assert_eq!(found(&[core.clone(), here.clone()]).as_deref(), Some(old));
        assert_eq!(
            found(&[core.clone(), moved.clone()]).as_deref(),
            Some("/dev/cu.usbserial-14120")
        );
        // Another device in the old socket, or nothing: none.
        assert_eq!(
            found(&[port(old, Some("bc-usb-dongle-r1.0-0e4951c19b97")), core]),
            None
        );
        assert_eq!(found(&[]), None);
        // Twins: the one under the old name (either of macOS's names), else none.
        assert_eq!(found(&[moved.clone(), here]).as_deref(), Some(old));
        assert_eq!(
            dongle_port(
                OURS,
                "/dev/tty.usbserial-14330",
                &[moved.clone(), port(old, Some(OURS))]
            )
            .map(|p| p.name.as_str()),
            Some(old)
        );
        assert_eq!(found(&[moved, port("/dev/cu.usbserial-14110", Some(OURS))]), None);
    }

    #[test]
    fn a_port_is_known_by_either_name() {
        assert!(same_port("/dev/tty.usbserial-14330", "/dev/cu.usbserial-14330"));
        assert!(!same_port("/dev/cu.usbserial-14330", "/dev/cu.usbserial-14120"));
        assert_eq!(port_key("/dev/ttyUSB0"), "/dev/ttyUSB0");
        assert_eq!(port_key("COM3"), "COM3");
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

    #[test]
    fn lone_tty_and_other_platforms_are_untouched() {
        // A tty. node without its cu. twin is kept; Linux/Windows names pass through.
        let v = names(&["/dev/tty.usbmodem1", "/dev/ttyUSB0", "/dev/ttyACM0", "COM3"]);
        assert_eq!(prefer_callout(v.clone()), v);
    }
}
