//! Drivers of single chips: the Core Module's own and those on the TOWER modules ([`modules`](crate::modules)
//! puts the latter together).
//!
//! The I²C chips have one interface, as far as they can: `new(bus, address)` over any
//! [`embedded_hal::i2c::I2c`] (without the address where the chip has only one), `present` (does it
//! answer as what it is), `shutdown` (its lowest current), and for a sensor `trigger` a measurement,
//! `ready`, and `read` in the units of the property tables: temperatures in hundredths of a degree
//! Celsius, humidity in tenths of a percent, pressure in tenths of a hectopascal, light in tenths of a
//! lux. None of them waits: that is the caller's, by the times each one gives. What they compute is in
//! `crates/modules`, tested on the host.

pub mod apds9960;
pub mod atsha204a;
pub mod lis2dh12;
pub mod mpl3115a2;
pub mod opt3001;
pub mod sc16is740;
pub mod sgpc3;
pub mod sht20;
pub mod sht30;
pub mod tca9534a;
pub mod tmp112;
pub mod ws2812;
