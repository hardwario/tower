//! `tower flash` and `tower erase`: the board's firmware, through the STM32 system bootloader: its UART
//! protocol behind the board's USB-UART bridge (toggling NRST/BOOT0 over the bridge's RTS/DTR), or its
//! USB DFU protocol on a Core Module r1.x, which has no bridge (`target` picks which, and reboots a
//! running r1 into DFU). The whole bootloader engine is the `tower-flasher` crate; here it gets its
//! target, its progress a bar and its errors a way out. So do its siblings `chip`, `protect` and `reset`.

use std::path::Path;
use std::time::Instant;

use anyhow::{Result, anyhow, bail};
use tower_flasher::flash::FlashOptions;
use tower_host::term::sanitize_line;

use crate::args::Device;
use crate::target::{self, Target};

pub(crate) fn run(device: Device, file: &Path, opts: &FlashOptions, verbose: bool) -> Result<()> {
    let fw = tower_flasher::firmware::load(file)?;
    if fw.len() as u32 > tower_flasher::target::MAX_FLASH_SIZE {
        bail!(
            "firmware is {} bytes, exceeding the {} KiB maximum for any STM32L0 device",
            fw.len(),
            tower_flasher::target::MAX_FLASH_SIZE / 1024
        );
    }
    let target = target::pick(device.device, target::Entry::Erasing)?;
    eprintln!(
        "[tower] flashing {} ({} bytes) to {}",
        file.display(),
        fw.len(),
        target.label()
    );
    let mut report = flash_progress(verbose);
    let start = Instant::now();
    match &target {
        Target::Serial(port) => {
            let mut sp = tower_flasher::port::Port::open(port)?;
            tower_flasher::flash::flash(&mut sp, &fw, opts, &mut report)
                .map_err(|e| boot_err(e, "flashing firmware"))?;
        }
        Target::Dfu { device } => {
            let mut dfu = target::open_dfu(device)?;
            if let Err(e) = tower_flasher::dfu::flash(&mut dfu, &fw, opts, &mut report) {
                return Err(dfu_err(e, "flashing firmware"));
            }
            if !opts.run {
                eprintln!(
                    "[tower] the board stays in its DFU bootloader (`tower reset` starts the application)"
                );
            }
        }
    }
    // A ~45 s flash prints only live progress above; without a terminal line the caller
    // can't tell success from a hang, so always confirm completion.
    eprintln!(
        "[tower] done: {} bytes in {:.1}s",
        fw.len(),
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

pub(crate) fn erase(device: Device, verbose: bool) -> Result<()> {
    let target = target::pick(device.device, target::Entry::Erasing)?;
    eprintln!("[tower] erasing {}", target.label());
    let mut report = flash_progress(verbose);
    match &target {
        Target::Serial(port) => {
            let mut sp = tower_flasher::port::Port::open(port)?;
            let pages = tower_flasher::flash::erase(&mut sp, &mut report)
                .map_err(|e| boot_err(e, "erasing flash"))?;
            eprintln!("[tower] erased {pages} page(s), reset into application");
        }
        Target::Dfu { device } => {
            let mut dfu = target::open_dfu(device)?;
            let pages = match tower_flasher::dfu::erase(&mut dfu, &mut report) {
                Ok(pages) => pages,
                Err(e) => return Err(dfu_err(e, "erasing flash")),
            };
            eprintln!(
                "[tower] erased {pages} page(s); the board stays in its DFU bootloader, ready for `tower flash`"
            );
        }
    }
    Ok(())
}

/// A tower-flasher DFU error of `flash` / `erase` as [`boot_err`] words it. The board stays in
/// its DFU bootloader, where a re-run finds it at once.
fn dfu_err(e: tower_flasher::error::Error, context: &'static str) -> anyhow::Error {
    if matches!(e, tower_flasher::error::Error::ReadoutProtected { .. }) {
        return anyhow!(DFU_READOUT_PROTECTED_HINT);
    }
    eprintln!("[tower] the board is left in its DFU bootloader; re-run the command to retry");
    boot_err(e, context)
}

/// [`READOUT_PROTECTED_HINT`] for a board reached over USB DFU, where `tower unprotect` (UART
/// only) cannot go.
const DFU_READOUT_PROTECTED_HINT: &str = "this board is readout-protected; removing the protection \
     erases it (flash + EEPROM) and is done over the UART bootloader (`tower unprotect`), which is not \
     available over USB DFU";

/// What `tower flash` / `tower erase` say about a readout-protected board, instead of the
/// library's generic description: the board can be opened again, but only by erasing it.
const READOUT_PROTECTED_HINT: &str = "this board is readout-protected; `tower unprotect` erases it \
     (flash + EEPROM) so it can be re-flashed; it must then be re-paired";

/// Map a tower-flasher error of `flash` / `erase` to the CLI's: a readout-protected board gets the
/// actionable [`READOUT_PROTECTED_HINT`] (still exit 1, the tool-error code), anything else keeps
/// the library message under `context`.
fn boot_err(e: tower_flasher::error::Error, context: &'static str) -> anyhow::Error {
    match e {
        tower_flasher::error::Error::ReadoutProtected { .. } => anyhow!(READOUT_PROTECTED_HINT),
        e => anyhow::Error::new(e).context(context),
    }
}

/// A tower-flasher flash/erase progress sink. tower-flasher is UI-free (it emits `Progress` events);
/// we render them with `indicatif` progress bars, so a ~45 s flash shows live
/// erase/write/verify progress instead of looking hung. `indicatif` auto-detects the terminal,
/// so a redirected stderr (a log, a pipe) stays clean. `--verbose` dumps the raw events instead.
fn flash_progress(verbose: bool) -> impl FnMut(tower_flasher::flash::Progress) {
    use indicatif::{ProgressBar, ProgressStyle};
    use tower_flasher::flash::Progress;

    fn pages_bar(total: usize, msg: &'static str) -> ProgressBar {
        let bar = ProgressBar::new(total as u64);
        bar.set_style(
            ProgressStyle::with_template("[tower] {msg:>9} [{bar:28.cyan/blue}] {pos:>4}/{len} pages")
                .unwrap()
                .progress_chars("=>-"),
        );
        bar.set_message(msg);
        bar
    }
    fn bytes_bar(total: u64, msg: &'static str) -> ProgressBar {
        let bar = ProgressBar::new(total);
        bar.set_style(
            ProgressStyle::with_template(
                "[tower] {msg:>9} [{bar:28.cyan/blue}] {bytes:>8}/{total_bytes:<8} {percent:>3}%",
            )
            .unwrap()
            .progress_chars("=>-"),
        );
        bar.set_message(msg);
        bar
    }

    // tower-flasher writes the image's first block (the vector table) after verifying the rest,
    // so with verify on a phase resumes after another (write, verify, write, verify). Entering
    // another phase drops the active bar if it is unfinished; the finished bars stay on screen.
    fn enter(bar: &mut Option<ProgressBar>, active: &mut &'static str, phase: &'static str) {
        if *active != phase {
            if let Some(b) = bar.take() {
                b.finish_and_clear();
            }
            *active = phase;
        }
    }

    // The single bar for the active phase; swapped as erase → write → verify advance.
    let mut bar: Option<ProgressBar> = None;
    let mut phase: &'static str = "";
    move |p| {
        if verbose {
            eprintln!("[tower] {p:?}");
            return;
        }
        match p {
            Progress::ChipIdentified { id } => eprintln!("[tower] chip 0x{id:03x}"),
            Progress::DfuLayout { name, flash_size } => {
                eprintln!("[tower] DFU: {}, {} KiB", sanitize_line(&name), flash_size / 1024)
            }
            Progress::Erase {
                pages_done,
                pages_total,
            } => {
                enter(&mut bar, &mut phase, "erasing");
                let b = bar.get_or_insert_with(|| pages_bar(pages_total, "erasing"));
                b.set_length(pages_total as u64);
                b.set_position(pages_done as u64);
                if pages_done == pages_total
                    && let Some(b) = bar.take()
                {
                    b.finish_with_message("erased");
                }
            }
            Progress::Write {
                bytes_done,
                bytes_total,
            } => {
                enter(&mut bar, &mut phase, "writing");
                let b = bar.get_or_insert_with(|| bytes_bar(bytes_total as u64, "writing"));
                b.set_position(bytes_done as u64);
                if bytes_done == bytes_total
                    && let Some(b) = bar.take()
                {
                    b.finish_with_message("written");
                }
            }
            Progress::Verify {
                bytes_done,
                bytes_total,
            } => {
                enter(&mut bar, &mut phase, "verifying");
                let b = bar.get_or_insert_with(|| bytes_bar(bytes_total as u64, "verifying"));
                b.set_position(bytes_done as u64);
                if bytes_done == bytes_total
                    && let Some(b) = bar.take()
                {
                    b.finish_with_message("verified");
                }
            }
            // Finish any lingering bar (e.g. verify disabled) so it doesn't outlive the flash.
            Progress::Starting => {
                if let Some(b) = bar.take() {
                    b.finish_and_clear();
                }
            }
            // Connecting / ConnectError (and any future variant): quiet unless --verbose.
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `flash` / `erase` on a protected board: the actionable message replaces the library's,
    /// with no extra context; any other error keeps its context.
    #[test]
    fn boot_err_names_the_way_out_of_readout_protection() {
        use tower_flasher::error::Error;
        let msg = format!(
            "{:#}",
            boot_err(
                Error::ReadoutProtected {
                    operation: "flashing"
                },
                "flashing firmware"
            )
        );
        assert_eq!(msg, READOUT_PROTECTED_HINT);
        for needle in [
            "readout-protected",
            "`tower unprotect`",
            "flash + EEPROM",
            "re-flashed",
            "re-paired",
        ] {
            assert!(msg.contains(needle), "{needle}: {msg}");
        }
        let other = format!(
            "{:#}",
            boot_err(Error::BootloaderInit { attempts: 5 }, "erasing flash")
        );
        assert!(
            other.starts_with("erasing flash: could not enter the bootloader"),
            "{other}"
        );
    }
}
