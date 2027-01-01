//! `firmware/src/radio` with another SPI transport and another AES block under it.

pub use tower_sim::radio::{aes, regs};

#[path = "../../../../../../firmware/src/radio/ccm.rs"]
pub mod ccm;
#[path = "../../../../../../firmware/src/radio/config.rs"]
pub mod config;
#[path = "../../../../../../firmware/src/radio/device.rs"]
pub mod device;
#[path = "../../../../../../firmware/src/radio/duty.rs"]
pub mod duty;
#[path = "../../../../../../firmware/src/radio/frame.rs"]
pub mod frame;
#[path = "../../../../../../firmware/src/radio/net/mod.rs"]
pub mod net;
pub mod spi;

pub use device::{RadioError, Spirit1};
