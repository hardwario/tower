//! `tower protect` and `tower unprotect`: the board's readout protection.
//!
//! Opt-in production lock (tower-flasher's `rdp` module has the protocol and the ST citations).
//! Dev boards stay open; `protect` is a deliberate provisioning step after flash, verify and
//! pairing, and `unprotect` is the only way back, at the cost of a mass erase of the flash AND
//! the data EEPROM. Both ask first: `protect` for "yes", `unprotect` for the word "erase", so a
//! reflexive Enter or "y" can't wipe a node's keys. A script must say `--yes`; without it a
//! non-terminal stdin is refused before any I/O, instead of reading an answer from a pipe.

use std::io::{IsTerminal as _, Write as _};

use anyhow::{Context as _, Result, bail};
use tower_host::port;

use super::chip::readout_line;
use crate::args::Device;
use crate::devices::pick_port;

/// What `tower protect` shows before asking. Ends with the prompt (no newline).
fn protect_notice(port: &str) -> String {
    format!(
        "tower protect: enable readout protection (RDP level 1) on {port}\n\
         \n\
         What it does:\n  \
           The chip's option bytes are set to RDP level 1. From then on neither the UART\n  \
           bootloader nor a debugger (SWD) can read, write or erase the flash (the firmware)\n  \
           or the data EEPROM (radio keys, pairing, settings, TX counters). The application\n  \
           keeps running from flash. `tower flash` and `tower erase` refuse the board.\n  \
           Level 2 (permanent, no way back) is never set by this tool.\n\
         \n\
         What undoing it costs:\n  \
           `tower unprotect` is the only way back, and it mass-erases the whole flash AND\n  \
           the data EEPROM: the node loses its firmware, radio keys, pairing, settings and\n  \
           TX counters, and must be re-flashed and re-paired.\n\
         \n\
         Afterwards, power-cycle the board once (unplug USB) so the application starts.\n\
         \n\
         Type \"yes\" to protect this board: "
    )
}

/// What `tower unprotect` shows before asking. Ends with the prompt (no newline).
fn unprotect_notice(port: &str) -> String {
    format!(
        "tower unprotect: remove readout protection (RDP level 1 to 0) on {port}\n\
         \n\
         WARNING: this ERASES the board. Leaving RDP level 1 makes the chip mass-erase the\n\
         whole flash (the firmware) AND the data EEPROM: radio keys, pairing, settings and\n\
         TX counters are lost for good. Nothing can be read out first.\n\
         \n\
         Afterwards the node must be re-flashed (`tower flash <bin>`) and re-paired with its\n\
         gateway (`tower nodes add`).\n\
         \n\
         Type \"erase\" to erase and unprotect this board: "
    )
}

/// `tower protect` / `unprotect` run over the UART bootloader only: a Core Module r1 USB console
/// leads to the USB DFU bootloader, over which the protection is never changed.
fn refuse_native_usb(port: &str) -> Result<()> {
    if port::is_native_usb_console(port)? {
        bail!(
            "{port} is a Core Module r1 (USB console, no UART bridge): readout protection is set and removed \
             over the UART bootloader only, never over USB DFU"
        );
    }
    Ok(())
}

/// Refuse a protection change that cannot be confirmed: without `--yes`, stdin must be a
/// terminal (the answer is read from it). Runs before any port I/O.
fn confirmation_gate(yes: bool, stdin_is_tty: bool, action: &str) -> Result<()> {
    if yes || stdin_is_tty {
        return Ok(());
    }
    bail!(
        "refusing to {action} without confirmation: stdin is not a terminal; pass --yes to confirm \
         non-interactively"
    )
}

/// Read one line of `input`; whether it is exactly `word` (surrounding whitespace ignored).
/// End of input is a "no".
fn read_confirmation(input: &mut impl std::io::BufRead, word: &str) -> Result<bool> {
    let mut line = String::new();
    input.read_line(&mut line).context("reading the confirmation")?;
    Ok(line.trim() == word)
}

/// Show `notice` (which ends with the prompt) on stderr and require `word` on stdin.
fn confirm(notice: &str, word: &str) -> Result<()> {
    eprint!("{notice}");
    let _ = std::io::stderr().flush();
    if !read_confirmation(&mut std::io::stdin().lock(), word)? {
        bail!("aborted (the answer was not \"{word}\"): nothing was changed");
    }
    Ok(())
}

/// A progress sink for `protect` / `unprotect`: one line per step (the chip id, each probe, the
/// accepted command); `--verbose` dumps the raw events instead.
fn rdp_progress(verbose: bool) -> impl FnMut(tower_flasher::flash::Progress) {
    use tower_flasher::flash::Progress;
    move |p| {
        if verbose {
            eprintln!("[tower] {p:?}");
            return;
        }
        match p {
            Progress::ChipIdentified { id } => eprintln!("[tower] chip 0x{id:03x}"),
            Progress::ReadoutProbed { readout_protected } => eprintln!(
                "[tower] readout protection: {}",
                if readout_protected {
                    "active (RDP level 1)"
                } else {
                    "not active"
                }
            ),
            Progress::ReadoutChanging { protect: true } => {
                eprintln!("[tower] Readout Protect accepted: writing the option bytes, then the chip resets")
            }
            Progress::ReadoutChanging { protect: false } => eprintln!(
                "[tower] Readout Unprotect accepted: mass-erasing flash and data EEPROM, then the chip resets"
            ),
            _ => {}
        }
    }
}

/// `tower protect`: RDP level 1 through [`tower_flasher::rdp::protect`], then the state read back in
/// a new bootloader session is printed (`Readout : ...` on stdout).
pub(crate) fn protect(device: Device, yes: bool, verbose: bool) -> Result<()> {
    confirmation_gate(yes, std::io::stdin().is_terminal(), "enable readout protection")?;
    let port = pick_port(device.device)?;
    refuse_native_usb(&port)?;
    if !yes {
        confirm(&protect_notice(&port), "yes")?;
    }
    eprintln!("[tower] enabling readout protection (RDP level 1) on {port}");
    let mut sp = tower_flasher::port::Port::open(&port)?;
    let change = tower_flasher::rdp::protect(&mut sp, &mut rdp_progress(verbose)).context(
        "enabling readout protection (`tower chip` reads the current state; power-cycle the board first \
         if the bootloader does not answer)",
    )?;
    print!("{}", readout_line(change.readout_protected));
    if change.changed() {
        eprintln!(
            "[tower] {port} is readout-protected (read back in a new bootloader session). Power-cycle the \
             board once (unplug USB) so the application starts: after RDP level 1 is set through the \
             bootloader, the STM32L0 runs user code only after a power-down (RM0367 3.4.1)."
        );
    } else {
        eprintln!("[tower] {port} was already readout-protected; nothing was changed");
    }
    Ok(())
}

/// `tower unprotect`: RDP level 1 back to 0 through [`tower_flasher::rdp::unprotect`] (a mass erase
/// of flash + data EEPROM), then the state read back is printed. A board that is not protected
/// is left alone (nothing is erased).
pub(crate) fn unprotect(device: Device, yes: bool, verbose: bool) -> Result<()> {
    confirmation_gate(
        yes,
        std::io::stdin().is_terminal(),
        "remove readout protection (which erases the board)",
    )?;
    let port = pick_port(device.device)?;
    refuse_native_usb(&port)?;
    if !yes {
        confirm(&unprotect_notice(&port), "erase")?;
    }
    eprintln!("[tower] removing readout protection on {port} (erases flash + data EEPROM)");
    let mut sp = tower_flasher::port::Port::open(&port)?;
    let change = tower_flasher::rdp::unprotect(&mut sp, &mut rdp_progress(verbose)).context(
        "removing readout protection (`tower chip` reads the current state; power-cycle the board first \
         if the bootloader does not answer)",
    )?;
    print!("{}", readout_line(change.readout_protected));
    if change.changed() {
        eprintln!(
            "[tower] {port}: flash and data EEPROM erased, readout protection removed. Re-flash it \
             (`tower flash <bin>`) and re-pair it (`tower nodes add`)."
        );
    } else {
        eprintln!("[tower] {port} is not readout-protected; nothing was erased or changed");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without `--yes`, a non-terminal stdin is refused (before any I/O); `--yes` or a terminal
    /// passes.
    #[test]
    fn confirmation_gate_needs_a_terminal_or_yes() {
        let err = confirmation_gate(false, false, "enable readout protection").unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("not a terminal") && msg.contains("--yes"), "{msg}");
        assert!(confirmation_gate(true, false, "x").is_ok());
        assert!(confirmation_gate(false, true, "x").is_ok());
        assert!(confirmation_gate(true, true, "x").is_ok());
    }

    /// Only the exact word confirms (whitespace around it ignored); "y", another word, an empty
    /// line and end of input are all a "no".
    #[test]
    fn read_confirmation_wants_the_exact_word() {
        let answer = |input: &str, word: &str| read_confirmation(&mut input.as_bytes(), word).unwrap();
        assert!(answer("yes\n", "yes"));
        assert!(answer("  erase \r\n", "erase"));
        assert!(!answer("y\n", "yes"));
        assert!(!answer("YES\n", "yes"));
        assert!(!answer("yes\n", "erase"), "unprotect wants `erase`, not `yes`");
        assert!(!answer("\n", "erase"));
        assert!(!answer("", "erase"), "end of input");
    }

    /// The notices say what the step does and what it costs, and end with the prompt that names
    /// the word to type.
    #[test]
    fn protection_notices_explain_the_cost() {
        let p = protect_notice("/dev/ttyUSB0");
        for needle in [
            "/dev/ttyUSB0",
            "RDP level 1",
            "data EEPROM",
            "`tower unprotect`",
            "mass-erases",
            "re-flashed and re-paired",
            "Level 2",
            "power-cycle",
        ] {
            assert!(p.contains(needle), "protect notice lacks {needle:?}");
        }
        assert!(p.ends_with("Type \"yes\" to protect this board: "), "{p}");

        let u = unprotect_notice("/dev/ttyUSB0");
        for needle in [
            "/dev/ttyUSB0",
            "ERASES",
            "data EEPROM",
            "radio keys, pairing, settings",
            "TX counters",
            "re-flashed",
            "re-paired",
        ] {
            assert!(u.contains(needle), "unprotect notice lacks {needle:?}");
        }
        assert!(
            u.ends_with("Type \"erase\" to erase and unprotect this board: "),
            "{u}"
        );
    }
}
