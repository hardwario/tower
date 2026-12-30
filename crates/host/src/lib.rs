//! The host side of a TOWER device's framed console, shared by the `tower` CLI and TOWER
//! Playground: picking and opening the serial port with its reset pulses (`port`), the console
//! session over it (`session`: the boot `Hello`, shell responses, completions, the schema-tag
//! gate), the management channel (`mgmt`), terminal-safe text (`term`) and the data folder
//! (`paths`).
//!
//! A library never prints: what the CLI used to write to stderr here is a `tracing` event (the
//! CLI shows it as `[tower] <message>`, the app logs it).

pub mod mgmt;
pub mod paths;
pub mod port;
pub mod session;
pub mod term;
#[cfg(windows)]
mod windows;
