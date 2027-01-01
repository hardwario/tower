//! The SDK's `tower::rt`: its start, over a board that has neither STOP nor a memory of a crash. The
//! executor and the time are the simulation's.

pub mod bootguard;
pub mod clock;
pub mod crashlog;
pub mod stack;

#[path = "../../../../../../firmware/src/rt/boot.rs"]
#[allow(dead_code, unused_imports)]
pub mod boot;
#[path = "../../../../../../firmware/src/rt/outlined.rs"]
pub mod outlined;
