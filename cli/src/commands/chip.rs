//! `tower chip`: which chip it is and whether it is protected, read only.

use anyhow::{Context as _, Result};
use tower_host::term::sanitize_line;

use crate::args::Device;
use crate::target::{self, Target};

/// `tower chip`: what the STM32 ROM bootloader reports about the attached part, including the
/// readout-protection state. Read-only:
/// [`tower_flasher::chip::info`] enters the bootloader, reads `Get ID` + `Get`, probes the
/// protection with one Read Memory, and resets back into the application on every path. The
/// data goes to stdout (one `Label   : value` line each, script-friendly); status lines go to
/// stderr.
pub(crate) fn run(device: Device, verbose: bool) -> Result<()> {
    let port = match target::pick(device.device, target::Entry::Refuse)? {
        Target::Serial(port) => port,
        Target::Dfu { device } => return dfu_chip(&device, verbose),
    };
    eprintln!("[tower] reading chip info on {port} (enters the bootloader, then restores the app)");
    let mut sp = tower_flasher::port::Port::open(&port)?;
    // Connect diagnostics only with --verbose; the id is printed from the result below.
    let mut report = |p: tower_flasher::flash::Progress| {
        if verbose {
            eprintln!("[tower] {p:?}");
        }
    };
    let info = tower_flasher::chip::info(&mut sp, &mut report).context("reading chip info")?;
    print!("{}", chip_report(&port, &info));
    if !info.is_known() {
        eprintln!(
            "[tower] warning: 0x{:03X} is not a recognized STM32L0 family id",
            info.id
        );
    }
    eprintln!("[tower] {port} reset into application");
    if info.readout_protected {
        // RM0367 3.4.1: at level 1 the flash is locked while the system memory is connected,
        // and after level 1 was set through the bootloader user code needs a power-down. Say
        // so rather than let a silent board look broken.
        eprintln!(
            "[tower] readout-protected: `tower flash` / `tower erase` refuse this board; `tower unprotect` \
             erases it (flash + EEPROM) to open it again. If the application does not restart, power-cycle \
             the board (unplug USB)."
        );
    }
    Ok(())
}

/// `tower chip` over USB DFU: the memory layout, the bootloader version and the protection state
/// ([`tower_flasher::dfu::info`]), read-only. DfuSe has no product id; the layout says which
/// flash the bootloader serves. The board was put into DFU by hand and stays there (`tower reset`
/// leaves it; it is usually about to be flashed).
fn dfu_chip(device: &tower_flasher::dfu::DeviceInfo, verbose: bool) -> Result<()> {
    let mut dfu = target::open_dfu(device)?;
    let mut report = |p: tower_flasher::flash::Progress| {
        if verbose {
            eprintln!("[tower] {p:?}");
        }
    };
    let info = tower_flasher::dfu::info(&mut dfu, &mut report).context("reading chip info")?;
    print!(
        "{}",
        dfu_chip_report(&format!("dfu:{}", device.location()), &info)
    );
    eprintln!("[tower] the board stays in its DFU bootloader (`tower reset` starts the application)");
    if info.readout_protected {
        eprintln!("[tower] readout-protected: `tower flash` / `tower erase` refuse this board");
    }
    Ok(())
}

/// The `tower chip` stdout block for a DFU bootloader.
fn dfu_chip_report(location: &str, info: &tower_flasher::dfu::DfuInfo) -> String {
    let pages = info
        .layout
        .segments
        .iter()
        .map(|s| format!("{} x {} B", s.pages, s.page_size))
        .collect::<Vec<_>>()
        .join(" + ");
    format!(
        "Device  : {location} (STM32 USB DFU bootloader)\nFlash   : {}, {} KiB at 0x{:08X} ({pages} pages)\n{}\
         BL ver  : {}.{} (transfer {} B)\n",
        sanitize_line(&info.layout.name),
        info.layout.size() / 1024,
        info.layout.start(),
        readout_line(info.readout_protected),
        info.bootloader_version >> 12,
        (info.bootloader_version >> 8) & 0xF,
        info.transfer_size
    )
}

/// The `Readout : ...` line of `tower chip` (and of `protect` / `unprotect`, after the
/// read-back).
pub(super) fn readout_line(readout_protected: bool) -> &'static str {
    if readout_protected {
        "Readout : protected (RDP level 1)\n"
    } else {
        "Readout : not protected\n"
    }
}

/// The `tower chip` stdout block. The bootloader lines are omitted when `Get` did not answer
/// (the id is the essential part).
fn chip_report(port: &str, info: &tower_flasher::chip::ChipInfo) -> String {
    let mut out = format!(
        "Device  : {port} @ {} baud, 8E1\nChip id : 0x{:03X} ({})\n{}",
        tower_flasher::target::BAUD,
        info.id,
        info.family,
        readout_line(info.readout_protected)
    );
    if let Some((major, minor)) = info.bootloader_version_parts() {
        let cmds: Vec<String> = info.commands.iter().map(|c| format!("0x{c:02X}")).collect();
        out.push_str(&format!(
            "BL ver  : {major}.{minor}\nCommands: {}\n",
            cmds.join(" ")
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `tower chip` prints the device line, the chip id with its family, `Readout`, and (when `Get` answered)
    /// the bootloader version and commands.
    #[test]
    fn chip_report_lines() {
        let info = tower_flasher::chip::ChipInfo {
            id: 0x447,
            family: tower_flasher::target::chip_name(0x447),
            bootloader_version: Some(0x31),
            commands: vec![0x00, 0x02, 0x31],
            readout_protected: false,
        };
        assert_eq!(
            chip_report("/dev/ttyUSB0", &info),
            "Device  : /dev/ttyUSB0 @ 115200 baud, 8E1\n\
             Chip id : 0x447 (STM32L07x/L08x (e.g. STM32L083CZ))\n\
             Readout : not protected\n\
             BL ver  : 3.1\n\
             Commands: 0x00 0x02 0x31\n"
        );
        // `Get` unanswered: the bootloader lines are omitted, the id and protection still shown.
        let bare = tower_flasher::chip::ChipInfo {
            bootloader_version: None,
            commands: Vec::new(),
            readout_protected: true,
            ..info
        };
        assert_eq!(
            chip_report("/dev/ttyUSB0", &bare),
            "Device  : /dev/ttyUSB0 @ 115200 baud, 8E1\n\
             Chip id : 0x447 (STM32L07x/L08x (e.g. STM32L083CZ))\n\
             Readout : protected (RDP level 1)\n"
        );
    }

    /// `tower chip` over USB DFU: the layout stands in for the chip id (DfuSe has none), and the
    /// bootloader version is the high byte of `bcdDevice`.
    #[test]
    fn dfu_chip_report_lines() {
        let info = tower_flasher::dfu::DfuInfo {
            layout: tower_flasher::dfu::Layout::parse("@Internal Flash  /0x08000000/1536*128 g").unwrap(),
            transfer_size: 2048,
            bootloader_version: 0x2200,
            readout_protected: false,
        };
        assert_eq!(
            dfu_chip_report("dfu:1-2", &info),
            "Device  : dfu:1-2 (STM32 USB DFU bootloader)\n\
             Flash   : Internal Flash, 192 KiB at 0x08000000 (1536 x 128 B pages)\n\
             Readout : not protected\n\
             BL ver  : 2.2 (transfer 2048 B)\n"
        );
    }

    #[test]
    fn readout_line_wording() {
        assert_eq!(readout_line(true), "Readout : protected (RDP level 1)\n");
        assert_eq!(readout_line(false), "Readout : not protected\n");
    }
}
