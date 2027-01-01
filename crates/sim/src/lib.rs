//! The TOWER firmware's radio node and gateway on simulated hardware.
//!
//! The program `sim-device` is the firmware's own source (`firmware/src`, `firmware/apps`) compiled for
//! the computer. What it runs on is this crate: a [`World`](world::World) holds the time, the air and the
//! EEPROMs, and starts a process for every board, so a reset loses a board's RAM (its statics) and
//! nothing else, as on the module.
//!
//! - [`world`]: the test's side: the boards, the virtual time, the frames in the air, the hosts at the
//!   boards' cables, and the rules every run keeps (no nonce used twice, ...).
//! - [`chip`]: the SPIRIT1 behind its SPI bus: registers, states, FIFOs and the interrupt line.
//! - [`device`]: the board's side: the link to the world, the time driver and the executor's loop.
//! - [`hal`]: what the firmware uses of `embassy_stm32` and `cortex_m`, under the same names; the
//!   program imports this crate as both.
//!
//! What a run does follows from its number alone: only one process runs at a time, up to its next wait or
//! access to the hardware, and always the one that is behind the others. Simulated time costs nothing, so
//! minutes pass in a moment. docs/firmware/simulation.md says what is and what is not simulated.

pub mod chip;
pub mod device;
pub mod hal;
pub mod link;
pub mod radio;
pub mod world;

pub use hal::*;
