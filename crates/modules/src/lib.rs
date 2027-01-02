//! Hardware-free cores of the TOWER module drivers.
//!
//! The firmware drivers (in the SDK: `tower::drivers::sht20`, `tower::drivers::sht30`,
//! `tower::drivers::opt3001`, `tower::drivers::mpl3115a2`, `tower::drivers::sgpc3`, `tower::modules::co2`,
//! `tower::modules::relay`, `tower::modules::sensor`) do the bus traffic and the timing; what they compute
//! lives here, unit-tested on the host against datasheet vectors:
//!
//! - [`sht20`], [`sht30`]: the humidity sensors of the Climate Module (first and second
//!   revision): the CRC and the conversions.
//! - [`opt3001`]: the ambient light sensor: its configuration words and the lux conversion.
//! - [`mpl3115a2`]: the barometer: the pressure and temperature conversions.
//! - [`tmp112`]: the thermometer: its conversion.
//! - [`lp8`]: the CO2 Module's Senseair LP8: the Modbus-like frames of one measurement, the
//!   reply's values and what its status bits mean for the reading.
//! - [`sgpc3`]: the VOC-LP Tag's gas sensor: its words with their CRC, and the absolute humidity its
//!   compensation takes.
//! - [`relay`]: the Relay Module's latching relay: the expander pin patterns of its H-bridge.
//! - [`onewire`]: the Sensor Module's 1-Wire bus: its checksums and the search for what is on it, over the
//!   bits that a driver moves; with it [`ds18b20`], the thermometer, [`ds28e17`], the bridge to I²C, and
//!   [`soil`], the Soil Sensor behind one.
//! - [`pulse`]: the Sensor Module's pulse counter: pulses out of a line's edges, the bouncing left out.
//!
//! Integer only (the Cortex-M0+ has no FPU), in the units of the property tables in
//! `tower_protocol::props`: humidity in tenths of a percent, illuminance in tenths of a lux,
//! pressure in tenths of a hectopascal, temperature in hundredths of a degree Celsius.

#![no_std]

pub mod crc;
pub mod ds18b20;
pub mod ds28e17;
pub mod lp8;
pub mod mpl3115a2;
pub mod onewire;
pub mod opt3001;
pub mod pulse;
pub mod relay;
pub mod sgpc3;
pub mod sht20;
pub mod sht30;
pub mod soil;
pub mod tmp112;
pub mod vibration;

/// Data read from a part that cannot be what the part sends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Invalid {
    /// The checksum does not match.
    Crc,
    /// Well-formed, but not the answer that was asked for.
    Unexpected,
    /// Fewer bytes than the answer has.
    Short,
}

impl core::fmt::Display for Invalid {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(match self {
            Invalid::Crc => "CRC mismatch",
            Invalid::Unexpected => "unexpected data",
            Invalid::Short => "short data",
        })
    }
}

#[cfg(test)]
mod tests {
    use super::Invalid;

    /// The texts a driver's error ends in (a node logs `CO2 not measured: LP8 frame: CRC
    /// mismatch`).
    #[test]
    fn invalid_data_says_what_is_wrong() {
        extern crate std;
        use std::string::ToString;
        assert_eq!(Invalid::Crc.to_string(), "CRC mismatch");
        assert_eq!(Invalid::Unexpected.to_string(), "unexpected data");
        assert_eq!(Invalid::Short.to_string(), "short data");
    }
}
