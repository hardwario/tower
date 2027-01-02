//! `tower reset`: the board restarted, into its application or its bootloader.

use anyhow::{Context as _, Result};
use tower_host::dfu;

use crate::args::Device;
use crate::target::{self, Target};

pub(crate) fn run(device: Device, bootloader: bool) -> Result<()> {
    // A DFU bootloader has no reset line: "reset into the application" is leaving DFU, and it
    // is already the bootloader. A Core Module r1 USB console takes the line pulses below (its
    // firmware mirrors the r2 reset circuit), so it stays a serial target here.
    let port = match target::pick(device.device, target::Entry::Console)? {
        Target::Serial(port) => port,
        Target::Dfu { device } => {
            let location = device.location();
            if bootloader {
                eprintln!("[tower] dfu:{location} is the bootloader already");
            } else {
                target::open_dfu(&device)?
                    .leave()
                    .context("leaving DFU into the application")?;
                eprintln!("[tower] dfu:{location} left DFU into the application");
            }
            return Ok(());
        }
    };
    if bootloader && let Some(console) = dfu::Console::on(&port)? {
        let dfu = target::enter_dfu(&console)?;
        eprintln!(
            "[tower] {port} reset into its USB DFU bootloader, dfu:{}; the start of its application was \
             erased on the way (a Core Module r1 enters it from the application no other way), so it \
             starts again only once flashed (`tower flash`)",
            dfu.location()
        );
        return Ok(());
    }
    let mut sp = tower_flasher::port::Port::open(&port)?;
    if bootloader {
        sp.reset_into_bootloader().context("resetting into bootloader")?;
        eprintln!("[tower] {port} reset into bootloader");
    } else {
        sp.reset_into_app().context("resetting into application")?;
        eprintln!("[tower] {port} reset into application");
    }
    Ok(())
}
