//! `tower devices`: the listing of serial ports and STM32 ROM DFU bootloaders, and the question
//! which of several boards a command is for. The ports come from `tower_host::port`; the lines
//! are the CLI's.

use std::io::{IsTerminal, Write};

use anyhow::{Result, bail};
use tower_host::port::{self, Board, Port, enumerate};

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
    for (i, p) in ports.iter().enumerate() {
        eprintln!("  {}  {}", i + 1, device_line(p, width));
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
/// path comes first (`awk '{print $1}'` keeps working); a USB port adds what it is (a TOWER
/// board, by its USB serial number) and that serial number. It deliberately lists *all* ports,
/// not just the USB ones auto-detect picks from, the boards first ([`rank`]). STM32 ROM DFU
/// bootloaders come after the boards as `dfu:<location>` (what `-d` takes to pick one), with their
/// serial number.
pub(crate) fn devices() -> Result<()> {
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
    for p in boards {
        println!("{}", device_line(p, width));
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
        Some(sn) => format!("{line}  {sn}"),
        None => line.trim_end().to_string(),
    }
}

fn device_line(p: &Port, width: usize) -> String {
    if !p.usb {
        return p.name.clone();
    }
    let what = p.board_name().unwrap_or("USB serial");
    let line = format!("{:width$}  {what:<14}", p.name);
    match &p.usb_serial {
        Some(sn) => format!("{line}  {sn}"),
        None => line.trim_end().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::{device_line, dfu_line, rank};
    use tower_host::port::{NATIVE_USB_CONSOLE, Port};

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
        assert_eq!(device_line(&builtin, 40), "/dev/cu.Bluetooth-Incoming-Port");
        assert_eq!(
            dfu_line("dfu:1-2", Some("206E3A6B5048"), 7),
            "dfu:1-2  STM32 DFU       206E3A6B5048"
        );
        assert_eq!(dfu_line("dfu:1-2", None, 7), "dfu:1-2  STM32 DFU");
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
