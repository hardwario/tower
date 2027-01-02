//! The host side of a TOWER device's framed console, shared by the `tower` CLI and TOWER
//! Playground: picking and opening the serial port with its reset pulse (`port`), the USB bootloader of a
//! Core Module r1 (`dfu`), the link that finds its board again (`link`), what the commands of `tower` share
//! over it (`session`: the boot `Hello`, shell responses, completions, the schema-tag gate), a whole console
//! without its screen (`console`), the management channel (`mgmt`), terminal-safe text
//! (`term`) and the data folder (`paths`).
//!
//! A library never prints: what the CLI used to write to stderr here is a `tracing` event (the
//! CLI shows it as `[tower] <message>`, the app logs it).

pub mod console;
pub mod dfu;
pub mod link;
pub mod mgmt;
#[cfg(any(test, feature = "test-util"))]
pub mod mock;
pub mod paths;
pub mod port;
pub mod session;
pub mod term;
#[cfg(windows)]
mod windows;
