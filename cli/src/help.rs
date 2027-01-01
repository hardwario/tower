//! The command line's help: the commands of `tower --help` in groups, by what a person wants to
//! do, with examples; one line each, what a command does. The details of a command are in its own
//! help (`tower <command> --help`).

use std::fmt::Write;

use clap::builder::styling::{AnsiColor, Styles};
use clap::{Command, CommandFactory, FromArgMatches};
use clap_complete::Shell;

use crate::args::Cli;

/// Every command, under what it is for. A test holds this complete.
const GROUPS: &[(&str, &[&str])] = &[
    (
        "One board, on its USB cable",
        &["console", "logs", "events", "shell", "exec", "devices"],
    ),
    (
        "Its firmware",
        &["flash", "erase", "reset", "chip", "protect", "unprotect"],
    ),
    ("The radio network, through a Radio Dongle", &["gateway", "nodes"]),
    ("Looking under the hood", &["monitor", "complete", "completion"]),
];

const EXAMPLES: &[(&str, &str)] = &[
    ("tower", "the console of the connected board"),
    ("tower flash radio_climate.bin", "load firmware into it"),
    ("tower gateway", "run the radio network and its MQTT bridge"),
    (
        "tower gateway --simulate",
        "the same without any hardware, to look around",
    ),
    ("tower nodes add", "pair a node with the running gateway"),
    ("tower nodes watch", "follow what the nodes report"),
];

pub(crate) const STYLES: Styles = Styles::styled()
    .header(AnsiColor::Blue.on_default().bold())
    .usage(AnsiColor::Blue.on_default().bold())
    .literal(AnsiColor::Cyan.on_default())
    .placeholder(AnsiColor::Yellow.on_default());

/// The command with its grouped help.
fn command() -> Command {
    let cmd = Cli::command();
    let (head, lit) = (STYLES.get_header(), STYLES.get_literal());
    let mut groups = String::new();
    for (title, names) in GROUPS {
        let _ = writeln!(groups, "{head}{title}:{head:#}");
        for name in *names {
            let about = cmd
                .find_subcommand(name)
                .and_then(Command::get_about)
                .map(ToString::to_string)
                .unwrap_or_default();
            let _ = writeln!(groups, "  {lit}{name:<10}{lit:#} {about}");
        }
        groups.push('\n');
    }
    let mut examples = format!("{head}Examples:{head:#}\n");
    for (line, what) in EXAMPLES {
        let _ = writeln!(examples, "  {lit}{line:<30}{lit:#} {what}");
    }
    let _ = write!(
        examples,
        "\n{lit}tower <command> --help{lit:#} says more about a command. New to TOWER? Start here:\n\
         https://github.com/hardwario/tower/blob/main/docs/getting-started.md"
    );
    let template = format!(
        "{{about-with-newline}}\n{{usage-heading}} {{usage}}\n\n{{before-help}}{head}Options:{head:#}\n\
         {{options}}{{after-help}}\n"
    );
    // By this name on every system: clap would take the file's, `tower.exe` on Windows.
    cmd.bin_name("tower")
        .before_help(groups.trim_end().to_string())
        .after_help(examples)
        .help_template(template)
}

/// The script that teaches `shell` to complete `tower`'s commands and options.
pub(crate) fn completion(shell: Shell) -> Vec<u8> {
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut command(), "tower", &mut script);
    script
}

/// Parse the command line; help, a version and a usage error end the program here.
pub(crate) fn parse() -> Cli {
    let matches = command().get_matches();
    Cli::from_arg_matches(&matches).unwrap_or_else(|e| e.exit())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_is_in_one_group_and_says_itself_in_a_line() {
        command().debug_assert();
        let cmd = Cli::command();
        let mut listed: Vec<&str> = GROUPS
            .iter()
            .flat_map(|(_, names)| names.iter().copied())
            .collect();
        let mut names: Vec<&str> = cmd.get_subcommands().map(Command::get_name).collect();
        listed.sort_unstable();
        names.sort_unstable();
        assert_eq!(listed, names);
        for c in cmd.get_subcommands() {
            let about = c.get_about().expect("a command says what it does").to_string();
            assert!(about.len() <= 66, "{}: {about}", c.get_name());
        }
    }

    #[test]
    fn the_help_fits_80_columns() {
        let help = command().render_help().to_string();
        for line in help.lines() {
            assert!(line.chars().count() <= 80, "{line}");
        }
        assert!(help.contains("Its firmware:") && help.contains("Examples:") && help.contains("--device"));
    }
}
