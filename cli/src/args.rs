//! The command line: every command with its options. What a command does is in `commands`, `client`
//! (the ones that talk to a running gateway) and `gateway`; how the help reads, in `help`.

use std::path::PathBuf;
use std::time::Duration;

use clap::{Args, Parser, Subcommand};

use crate::render::ColorMode;
use crate::{client, duration, gateway, help};

/// Default per-command response timeout (`--timeout`).
///
/// Sized above the firmware's worst-case EEPROM compaction stall (~5.2 s with the whole
/// chip frozen; see docs/firmware/storage.md): any command that writes EEPROM
/// (`settings set`, …) can land on the append that fills the KV half and pay for the whole
/// compaction before it can respond. With the old 1.5 s default such a command *executed*
/// but the CLI reported "no response (timeout)": a phantom failure (2026-07-05). It is an
/// *idle* timeout, so healthy commands still return in milliseconds; only a genuinely mute
/// link waits the full 7 s.
const TIMEOUT: &str = "7s";
/// [`TIMEOUT`] for the console, which has no such option.
pub(crate) const REPLY_WAIT: Duration = Duration::from_secs(7);

/// `--version`: the package version and the wire schema tags this binary speaks. Firmware built
/// from other sources carries other tags, and its frames are refused (exit 125).
fn version_text() -> &'static str {
    static TEXT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    TEXT.get_or_init(|| {
        format!(
            "{} (wire: console 0x{:04x}, radio 0x{:04x})",
            env!("CARGO_PKG_VERSION"),
            tower_protocol::CONSOLE_TAG,
            tower_protocol::radio::RADIO_TAG
        )
    })
}

#[derive(Parser)]
#[command(
    name = "tower",
    version = version_text(),
    about = "HARDWARIO TOWER: the console of a board, its firmware, and the radio network",
    styles = help::STYLES,
    args_conflicts_with_subcommands = true
)]
pub(crate) struct Cli {
    /// Of the bare `tower`: every command that opens a port has its own.
    #[command(flatten)]
    pub(crate) device: Device,
    /// No subcommand opens the console TUI (the documented bare-`tower` UX).
    #[command(subcommand)]
    pub(crate) cmd: Option<Cmd>,
}

/// The board a command is for. Only the commands that open a port take it: on the others it would be
/// accepted and mean nothing.
#[derive(Args, Debug, Clone, Default)]
pub(crate) struct Device {
    /// The board's serial port; tower finds it, or asks.
    #[arg(short = 'd', long = "device", value_name = "DEVICE")]
    pub(crate) device: Option<String>,
}

#[derive(Subcommand)]
pub(crate) enum Cmd {
    /// List the connected boards and serial ports.
    #[command(alias = "ports")]
    Devices {
        /// Ask each board which firmware it runs, and which node or gateway it is.
        #[arg(long)]
        ask: bool,
        /// Print them as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Print the board's log as it comes.
    Logs {
        #[command(flatten)]
        device: Device,
        /// When to colorize output.
        #[arg(long, value_enum, default_value_t = ColorMode::Auto)]
        color: ColorMode,
        /// Emit one JSON object per line (NDJSON) instead of formatted text.
        #[arg(long)]
        json: bool,
        /// Send this text to the device once on connect (RX probe / quick poke).
        #[arg(long)]
        send: Option<String>,
        /// Reboot the application on connect (NRST pulse) so you see it come up from the start.
        #[arg(long)]
        reset: bool,
        /// With --reset and --send: time to settle after the boot (500ms; the default is enough for the SDK's
        /// own firmware).
        #[arg(long, value_name = duration::NAME, value_parser = duration::parse, requires = "reset")]
        delay: Option<Duration>,
        /// Exit when the link drops instead of reconnecting. (The first open is always fatal.)
        #[arg(long)]
        no_reconnect: bool,
    },
    /// Print the board's events (name, key=value) as they come.
    Events {
        #[command(flatten)]
        device: Device,
        /// When to colorize output.
        #[arg(long, value_enum, default_value_t = ColorMode::Auto)]
        color: ColorMode,
        /// Emit one JSON object per line (NDJSON) instead of formatted text.
        #[arg(long)]
        json: bool,
        /// Reboot the application on connect (NRST pulse) so you see it come up from the start.
        #[arg(long)]
        reset: bool,
        /// Exit when the link drops instead of reconnecting. (The first open is always fatal.)
        #[arg(long)]
        no_reconnect: bool,
    },
    /// Talk to the board line by line; Tab completes.
    Shell {
        #[command(flatten)]
        device: Device,
        /// Reboot the application before the shell opens, waiting for it to come up.
        #[arg(long)]
        reset: bool,
        /// With --reset: time to settle after the boot (500ms; the default is enough for the SDK's own
        /// firmware).
        #[arg(long, value_name = duration::NAME, value_parser = duration::parse, requires = "reset")]
        delay: Option<Duration>,
        /// How long the board may be silent before a command counts as unanswered (30s, 2min).
        #[arg(long, value_name = duration::NAME, value_parser = duration::parse, default_value = TIMEOUT)]
        timeout: Duration,
    },
    /// Run one command on the board and print its reply, for scripts.
    Exec {
        #[command(flatten)]
        device: Device,
        /// The command line, e.g. "system status".
        line: String,
        /// Reboot the application first, waiting for it to come up before sending (clean CI state).
        #[arg(long)]
        reset: bool,
        /// With --reset: time to settle after the boot (500ms; the default is enough for the SDK's own
        /// firmware).
        #[arg(long, value_name = duration::NAME, value_parser = duration::parse, requires = "reset")]
        delay: Option<Duration>,
        /// How long the board may be silent before the command counts as unanswered (30s, 2min).
        #[arg(long, value_name = duration::NAME, value_parser = duration::parse, default_value = TIMEOUT)]
        timeout: Duration,
    },
    /// Its log, events and shell on one screen; also plain `tower`.
    Console {
        #[command(flatten)]
        device: Device,
        /// Reboot the application on connect (NRST pulse) so you see it come up from the start.
        #[arg(long)]
        reset: bool,
    },
    /// Complete a partial command, as Tab does in the shell.
    Complete {
        #[command(flatten)]
        device: Device,
        /// The partial line (cursor is taken at its end).
        line: String,
    },
    /// Print the script that completes tower's commands in your terminal.
    #[command(
        long_about = "Print the script that completes tower's commands, options and file names with Tab \
                      in your terminal's own shell.\n\n\
                      zsh: put `eval \"$(tower completion zsh)\"` in ~/.zshrc, after compinit\n\
                      bash: put `eval \"$(tower completion bash)\"` in ~/.bashrc\n\
                      fish: tower completion fish > ~/.config/fish/completions/tower.fish\n\
                      PowerShell: tower completion powershell | Out-String | Invoke-Expression"
    )]
    Completion {
        /// The shell; without one, your login shell ($SHELL).
        shell: Option<clap_complete::Shell>,
    },
    /// Print the frames of the serial link, or with --hex its bytes.
    Monitor {
        #[command(flatten)]
        device: Device,
        /// Dump raw received bytes as hex instead of decoded frames.
        #[arg(long)]
        hex: bool,
        /// Reboot the application on connect (NRST pulse) so you capture its startup bytes.
        #[arg(long)]
        reset: bool,
    },
    /// Load firmware (a `.bin` file) into the board.
    #[command(
        after_help = "It goes through the STM32's own bootloader: over the board's serial port, or over USB DFU on \
                      a Core Module r1."
    )]
    Flash {
        #[command(flatten)]
        device: Device,
        /// Path to the raw firmware `.bin`.
        file: PathBuf,
        /// Skip erasing before writing.
        #[arg(long)]
        no_erase: bool,
        /// Skip read-back verification.
        #[arg(long)]
        no_verify: bool,
        /// Do not reset/jump into the application after flashing.
        #[arg(long)]
        no_run: bool,
        /// Use the bootloader Go command instead of a hardware reset to start the app (USB DFU
        /// always starts it that way).
        #[arg(long)]
        go: bool,
        /// Print bootloader connect diagnostics.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Erase the whole flash of the board.
    Erase {
        #[command(flatten)]
        device: Device,
        /// Print bootloader connect diagnostics.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Say which chip it is and whether it is protected.
    #[command(
        after_help = "It only reads: the chip id, the bootloader's version and commands, the readout protection. \
                      Then the application starts again."
    )]
    Chip {
        #[command(flatten)]
        device: Device,
        /// Print bootloader connect diagnostics.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Lock the board for production: its keys can't be read out.
    #[command(
        after_help = "Turns on the STM32's readout protection (RDP level 1): the firmware and the data EEPROM (radio \
                      keys, pairing) can no longer be read out. Undoing it erases the board."
    )]
    Protect {
        #[command(flatten)]
        device: Device,
        /// Don't ask for confirmation (required when stdin is not a terminal).
        #[arg(long)]
        yes: bool,
        /// Print bootloader connect diagnostics.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Remove that lock. ERASES the board, its pairing too.
    #[command(
        after_help = "ERASES the flash and the data EEPROM (radio keys, pairing, settings, counters): the board \
                      then needs its firmware again and has to be paired again."
    )]
    Unprotect {
        #[command(flatten)]
        device: Device,
        /// Don't ask for confirmation (required when stdin is not a terminal).
        #[arg(long)]
        yes: bool,
        /// Print bootloader connect diagnostics.
        #[arg(short, long)]
        verbose: bool,
    },
    /// Restart the board, or with --bootloader into its bootloader.
    Reset {
        #[command(flatten)]
        device: Device,
        /// Reset into the system bootloader instead of the application.
        #[arg(long)]
        bootloader: bool,
    },
    /// Run the network: its screen, and the bridge to MQTT.
    #[command(args_conflicts_with_subcommands = true)]
    Gateway {
        #[command(flatten)]
        opts: gateway::GatewayOpts,
        /// Without one: run the bridge.
        #[command(subcommand)]
        cmd: Option<client::gateway::GatewayCmd>,
    },
    /// List and pair the nodes of a running gateway, read and set them.
    Nodes {
        #[command(subcommand)]
        cmd: client::nodes::NodesCmd,
        #[command(flatten)]
        mqtt: client::MqttOpts,
    },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_waits_as_long_as_the_commands_do() {
        assert_eq!(duration::parse(TIMEOUT), Ok(REPLY_WAIT));
    }
}
