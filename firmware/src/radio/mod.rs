//! SPIRIT1 sub-GHz radio stack for the TOWER Core Module.
//!
//! Built on the SPIRIT1 transceiver (in the SPSGRF module) wired to the
//! STM32L083CZ. The stack is layered (the guide is `docs/firmware/radio.md`):
//!
//! - **Radio layer**: [`regs`] (register map), [`spi`] ([`Spirit1Spi`]
//!   transport, software CS), [`device`] ([`Spirit1`] chip handle: power states,
//!   device-ID check, CSMA, and the nIRQ-driven async [`tx`](device::Spirit1::tx)/
//!   [`rx`](device::Spirit1::rx)), [`config`] (RF register derivation).
//! - **Crypto + wire**: [`aes`] (L0 hardware AES), [`ccm`] (AES-128-CCM on it),
//!   [`frame`] (the frame codec, from `crates/radio`), [`duty`] (EU duty governor).
//! - **Network layer** ([`net`]): addressing + per-peer keys, confirmed delivery,
//!   replay protection + counter persistence, bulk transfer, and OTA pairing.
//!
//! See `docs/firmware/radio.md` for the user-facing guide and `examples/net_*.rs` /
//! `examples/radio_fhss.rs` for runnable demos. Pins and parameters come from the
//! board (PB7 SDN, PA15 CS, SPI1 on PB3/PB5/PB4, PA7 nIRQ); see
//! [`board::Board`](crate::board::Board).

pub mod aes;
pub mod ccm;
pub mod config;
pub mod device;
pub mod duty;
pub mod net;
pub mod regs;
pub mod spi;

pub use config::{Band, RfConfig, SignalQuality, rssi_to_dbm};
pub use device::{DeviceId, RadioError, RadioPins, Spirit1};
pub use spi::Spirit1Spi;
pub use tower_radio::frame;

// The application's messages are laid out for exactly what a frame carries.
const _: () = assert!(tower_protocol::radio::MAX_RADIO_PAYLOAD == frame::MAX_PAYLOAD);
