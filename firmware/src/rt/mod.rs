//! What an app runs on and does not see: the start of the board, the main loop with its sleep in STOP,
//! the time, and what is left of a crash.
//!
//! - [`boot`]: from the reset to the app's `run`; [`bootguard`]: resets in a row (a boot loop);
//!   [`sysboot`]: the ROM bootloader, into it and out of it.
//! - [`executor`]: the main loop every app runs on, with the sleep in STOP between its wakes;
//!   [`power`]: when it may (never while a console is attached).
//! - [`timebase`]: embassy's time on the LSE crystal, awake and in STOP; [`clock`]: the RTC's.
//! - [`stack`]: how deep the stack was; [`outlined`]: a future polled from a stack frame of its own;
//!   [`crashlog`]: the record a panic, a fault or the watchdog leaves for the next boot.

pub mod boot;
pub mod bootguard;
pub mod clock;
pub mod crashlog;
pub mod executor;
pub mod outlined;
pub mod power;
pub mod stack;
pub mod sysboot;
pub mod timebase;
