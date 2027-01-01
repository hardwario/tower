//! The commands that work on one board, on its USB cable. What they share is here: the console opened,
//! and after a reset waited for.

pub(crate) mod chip;
pub(crate) mod complete;
pub(crate) mod exec;
pub(crate) mod flash;
pub(crate) mod monitor;
pub(crate) mod protect;
pub(crate) mod reset;
pub(crate) mod shell;
pub(crate) mod stream;

use std::time::Duration;

use anyhow::Result;
use serialport::SerialPort;
use tower_host::port::{READ_TIMEOUT, open_console};
use tower_host::session::{Readiness, Transport, await_ready_with};
use tower_protocol::{FrameDecoder, MAX_PAYLOAD};

use crate::args::Device;
use crate::devices::pick_port;
use crate::exit::BoardError;

/// How many bytes one command line may have: what one frame carries, without the other fields of a
/// `ShellCommand` (a `cmd_id` varint of up to 3 bytes, the line's length varint of 2).
pub(crate) const MAX_LINE: usize = MAX_PAYLOAD - 5;

/// The console of a board, ready for a command.
struct Attached {
    port: String,
    sp: Box<dyn SerialPort>,
    /// In step with what was read of `sp` so far.
    dec: FrameDecoder,
}

/// Open the console of the board that `device` names, or the one there is. With `reset`, the board
/// restarts first, and its shell is up when this returns.
///
/// A board built from another checkout is refused then and there: every command would otherwise only
/// time out mute, which is exactly how the stale-binary lockstep incident presented. It is caught at
/// the frame header: the board's `Hello` itself carries the foreign tag.
fn attach(device: Device, reset: bool, settle: Option<Duration>) -> Result<Attached> {
    let port = pick_port(device.device)?;
    let mut sp = open_console(&port, reset, READ_TIMEOUT)?;
    let mut dec = FrameDecoder::new();
    if reset && let Readiness::Mismatch(m) = wait_for_boot(&mut *sp, &mut dec, settle, None) {
        return Err(BoardError::Mismatch(m).into());
    }
    Ok(Attached { port, sp, dec })
}

/// Wait for a board that was just reset, telling the user when it takes long.
fn wait_for_boot(
    sp: &mut (impl Transport + ?Sized),
    dec: &mut FrameDecoder,
    settle: Option<Duration>,
    transcript: Option<&mut Vec<u8>>,
) -> Readiness {
    let mut ticker = BootTicker::new();
    let readiness = await_ready_with(sp, dec, settle, |elapsed| ticker.tick(elapsed), transcript);
    ticker.finish(&readiness);
    readiness
}

/// Animated stderr feedback for the post-reset boot wait (up to `session::HELLO_WAIT` = 8 s;
/// a fallback EEPROM compaction can legitimately hold the boot ~5 s). Silent for fast boots:
/// nothing renders before 600 ms. On a TTY it redraws in place (`\r`); piped, it prints one
/// static line so scripts/CI logs aren't spammed with animation frames.
struct BootTicker {
    shown: bool,
    is_tty: bool,
    last: Duration,
}

impl BootTicker {
    fn new() -> Self {
        use std::io::IsTerminal;
        Self {
            shown: false,
            is_tty: std::io::stderr().is_terminal(),
            last: Duration::ZERO,
        }
    }

    fn tick(&mut self, el: Duration) {
        if el < Duration::from_millis(600) || (el - self.last) < Duration::from_millis(200) {
            return;
        }
        self.last = el;
        if self.is_tty {
            eprint!(
                "\r[tower] waiting for the device to boot… {:.1}s ",
                el.as_secs_f32()
            );
            self.shown = true;
        } else if !self.shown {
            eprintln!("[tower] waiting for the device to boot (a compaction can take ~5 s)…");
            self.shown = true;
        }
    }

    /// Close out the ticker line: report the boot time on success, or clear the line so a
    /// following warning/diagnostic starts clean. No-op if nothing was ever drawn.
    fn finish(&mut self, readiness: &Readiness) {
        if !(self.shown && self.is_tty) {
            return;
        }
        match readiness {
            Readiness::Hello => {
                eprintln!(
                    "\r[tower] device booted in {:.1}s                    ",
                    self.last.as_secs_f32()
                )
            }
            // Clear the in-place line; the caller's own warning/mismatch output follows.
            _ => eprint!("\r\u{1b}[2K"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower_protocol::msg::ShellCommand;
    use tower_protocol::{MAX_WIRE, MsgType, encode_frame};

    /// The line that a shell refuses by itself is the one that would not be sent: the prompt says how
    /// long one may be, instead of a session that ends with an encoding error.
    #[test]
    fn the_longest_line_fits_one_frame() {
        let encoded = |len: usize| {
            let line = &"x".repeat(len);
            let command = ShellCommand {
                cmd_id: u16::MAX,
                line,
            };
            encode_frame(MsgType::ShellCommand, 0, &command, &mut [0; MAX_WIRE])
        };
        assert!(encoded(MAX_LINE).is_ok());
        assert!(encoded(MAX_LINE + 1).is_err());
    }
}
