//! Hardware-in-the-loop harness library for the TOWER firmware SDK. Bench inventory,
//! cabling, and setup: `docs/hil/bench.md`; the test catalogue is
//! `docs/firmware/test-plan.md`.
//!
//! The bench (see `hil.toml`):
//!
//! - a **TOWER Core Module** on a fixed FTDI port, wired to a **SEGGER J-Link** (SWD flash via
//!   `probe-rs`) and a **Nordic PPK2** (scriptable current supply/measure via the
//!   `ppk2d.py` sidecar), for the power tests; and
//! - a **TOWER Radio Dongle** on a second FTDI port, USB-powered, flashed over the UART
//!   bootloader with `tower flash`, for the smoke + radio-peer tests.
//!
//! Each slot is identity-checked against the live roster (the board-type tag in the FTDI's USB
//! serial number, or a pinned `usb_serial`) before anything is flashed (see [`Bench::resolve`]).
//! A bench without a Radio Dongle runs the radio groups on two Core Modules
//! ([`Board::core_module`]).
//!
//! The images under test are built from the firmware workspace located by
//! [`firmware_dir`] (default `../firmware`, the sibling directory in the monorepo; override
//! with `TOWER_FIRMWARE_DIR`).
//!
//! The framed console is decoded **natively** with `tower-protocol`, not grepped for strings: a test
//! asserts on typed [`Frame::Log`] / [`Frame::Event`] payloads and on **sequence gaps** (dropped or
//! duplicated frames a byte-grep can't see), against the exact same schema the firmware ships.
//!
//! Nothing here runs against hardware unless a test explicitly opens a port; the integration
//! tests that need the bench are `#[ignore]`d so `cargo test` compiles them on any machine.

pub mod replies;

mod bench;
mod console;
mod firmware;
mod ppk2;

pub use bench::{
    Bench, Board, Module, Ppk2Config, Role, bench_or_fail, bench_or_fail_core, bench_or_fail_power,
};
pub use console::{Console, Frame, frame_text};
pub use firmware::{build_image, firmware_dir};
pub use ppk2::{PPK2_SANE_MAX_UA, Ppk2, Ppk2Reading};
