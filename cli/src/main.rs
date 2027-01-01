//! `tower`, the HARDWARIO TOWER host CLI: one board on its cable (`commands`, `console`), and the radio
//! network through a Radio Dongle (`gateway`, `client`). The command line is in `args`, what a command
//! exits with in `exit`.
//!
//! The firmware's UART is always framed (`tower-protocol`: COBS + CRC + postcard),
//! so a plain terminal shows binary; this tool decodes it. The same `FrameDecoder`
//! / `decode_msg` run on both ends, so the wire format can't drift.

mod advice;
mod args;
mod client;
mod commands;
mod console;
mod devices;
mod duration;
mod exit;
mod gateway;
mod help;
mod highlight;
mod history;
#[cfg(test)]
mod manuals;
mod notices;
mod props;
mod render;
#[cfg(test)]
mod snapshot;
mod target;
mod ui;

use std::io::{ErrorKind, Write as _};
use std::process::ExitCode;

use anyhow::{Result, bail};
use tower_flasher::flash::FlashOptions;

use args::{Cli, Cmd, Device};
use commands::{chip, complete, exec, flash, monitor, protect, reset, shell, stream};
use render::{OutputMode, View};

fn main() -> ExitCode {
    // Rust's runtime installs SIG_IGN for SIGPIPE, so writing to a closed downstream pipe
    // (`tower logs | head`) surfaces as an EPIPE that print!/println! unwrap into a panic
    // (exit 101, "failed printing to stdout: Broken pipe"). Restore the default disposition
    // so we die quietly on the signal like every other Unix filter. No-op on non-unix.
    #[cfg(unix)]
    #[expect(unsafe_code, reason = "std has no way to restore a signal's default action")]
    // SAFETY: the first thing the process does, before any other thread exists, and the default
    // action runs no handler of ours.
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    notices::install();

    let code = run(help::parse()).unwrap_or_else(|e| {
        report(&e);
        exit::code(&e)
    });
    ExitCode::from(code)
}

/// Say why a command failed, and what to do about it. An error's text may hold what came over the
/// broker, where anybody may have written it, so it is escaped before it reaches the terminal.
fn report(e: &anyhow::Error) {
    if let Some(m) = exit::mismatch(e) {
        render::warn_mismatch(m);
    }
    let text = tower_host::term::error_line(e);
    eprintln!("[tower] error: {}", tower_host::term::sanitize_line(&text));
    if let Some(hint) = advice::of(e) {
        eprintln!("[tower] hint: {hint}");
    }
}

/// Run a parsed command: its exit code, or why it failed (`exit::code` gives that one). A bare `tower`
/// (no subcommand) opens the console.
fn run(cli: Cli) -> Result<u8> {
    let bare = Cmd::Console {
        device: cli.device,
        reset: false,
    };
    let done = match cli.cmd.unwrap_or(bare) {
        // The commands with an exit code of their own, for a device that says no.
        Cmd::Exec {
            device,
            line,
            reset,
            delay,
            timeout,
        } => return exec::run(device, &line, reset, delay, timeout),
        Cmd::Gateway { cmd: None, opts } => return gateway::run(opts),
        Cmd::Nodes { cmd, mqtt } => return client::nodes::run(cmd, &mqtt),

        Cmd::Gateway { cmd: Some(cmd), .. } => client::gateway::run(cmd),
        Cmd::Devices { ask, json } => devices::devices(ask, json),
        Cmd::Logs {
            device,
            color,
            json,
            send,
            reset,
            delay,
            no_reconnect,
        } => {
            let options = stream::Options {
                mode: OutputMode::of(color, json),
                view: View::Logs,
                send,
                reset,
                settle: delay,
                reconnect: !no_reconnect,
            };
            stream::run(device, options)
        }
        Cmd::Events {
            device,
            color,
            json,
            reset,
            no_reconnect,
        } => {
            let options = stream::Options {
                mode: OutputMode::of(color, json),
                view: View::Events,
                send: None,
                reset,
                settle: None,
                reconnect: !no_reconnect,
            };
            stream::run(device, options)
        }
        Cmd::Shell {
            device,
            reset,
            delay,
            timeout,
        } => shell::run(device, reset, delay, timeout),
        Cmd::Console { device, reset } => console::run(&pick(device)?, reset),
        Cmd::Complete { device, line } => complete::run(device, &line),
        Cmd::Completion { shell } => completion(shell),
        Cmd::Monitor { device, hex, reset } => monitor::run(device, hex, reset),
        Cmd::Flash {
            device,
            file,
            no_erase,
            no_verify,
            no_run,
            go,
            verbose,
        } => {
            let options = FlashOptions {
                erase: !no_erase,
                verify: !no_verify,
                run: !no_run,
                go,
            };
            flash::run(device, &file, &options, verbose)
        }
        Cmd::Erase { device, verbose } => flash::erase(device, verbose),
        Cmd::Chip { device, verbose } => chip::run(device, verbose),
        Cmd::Protect { device, yes, verbose } => protect::protect(device, yes, verbose),
        Cmd::Unprotect { device, yes, verbose } => protect::unprotect(device, yes, verbose),
        Cmd::Reset { device, bootloader } => reset::run(device, bootloader),
    };
    done.map(|()| exit::OK)
}

fn pick(device: Device) -> Result<String> {
    devices::pick_port(device.device)
}

fn completion(shell: Option<clap_complete::Shell>) -> Result<()> {
    let Some(shell) = shell.or_else(clap_complete::Shell::from_env) else {
        bail!("which shell? For example `tower completion zsh`");
    };
    match std::io::stdout().write_all(&help::completion(shell)) {
        // Nobody reading on (`| head`) is no error.
        Err(e) if e.kind() != ErrorKind::BrokenPipe => Err(e.into()),
        _ => Ok(()),
    }
}
