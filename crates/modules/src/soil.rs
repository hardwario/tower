//! The Soil Sensor: a ZSSC3123, which measures the capacitance of the probe in the soil, and a TMP112 in
//! its head above it, both behind a [`ds28e17`](crate::ds28e17), which is to be put to
//! [`sleep`](crate::ds28e17::sleep) after each of the steps here.

use crate::ds28e17::{read, read_register, write};
use crate::onewire::{Error, Rom, Wire};
use crate::{Invalid, tmp112};

pub use crate::ds28e17::FAMILY;

/// From the power-up to the first transfer, in milliseconds.
pub const POWER_UP_MS: u32 = 750;
/// A measurement of both parts, in milliseconds: the ZSSC3123's slowest setting takes 163.
pub const MEASURE_MS: u32 = 200;
/// The largest moisture reading.
pub const MAX_RAW: u16 = 0x3FFF;

/// The ZSSC3123's state in the top two bits of its value: read already since it was measured.
const READ_BEFORE: u16 = 0x4000;

const TMP112: u8 = 0x48;
const ZSSC3123: u8 = 0x28;

/// One measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Reading {
    /// Of the sensor's head, in hundredths of a degree Celsius.
    pub temperature: i16,
    /// The probe's capacitance, in no unit: about 6500 in the air and 13000 in water, different from
    /// sensor to sensor ([`percent`]).
    pub moisture: u16,
}

/// Put the thermometer to rest between the measurements (it starts on its own after a power-up).
pub fn set_up(wire: &mut impl Wire, rom: &Rom) -> Result<(), Error> {
    write(wire, rom, TMP112, &[0x01, 0x01, 0x80])
}

/// Start a measurement; [`finish`] it after [`MEASURE_MS`].
pub fn start(wire: &mut impl Wire, rom: &Rom) -> Result<(), Error> {
    // The ZSSC3123 starts with any byte.
    write(wire, rom, ZSSC3123, &[0])?;
    write(wire, rom, TMP112, &[0x01, 0x81])
}

/// The measurement's results.
pub fn finish(wire: &mut impl Wire, rom: &Rom) -> Result<Reading, Error> {
    let mut config = [0; 1];
    read_register(wire, rom, TMP112, 0x01, &mut config)?;
    // Each twice, as the bridge has no CRC for them.
    let (mut temperature, mut moisture) = ([[0; 2]; 2], [[0; 2]; 2]);
    for (temperature, moisture) in temperature.iter_mut().zip(&mut moisture) {
        read_register(wire, rom, TMP112, 0x00, temperature)?;
        read(wire, rom, ZSSC3123, moisture)?;
    }
    let [raw, again] = moisture.map(u16::from_be_bytes);
    // The thermometer says that it is done, and the other one, in its top two bits, that this is a new
    // value, and the second time that it is the same again (the other two states are faults).
    let done = config[0] & 0x81 == 0x81 && raw <= MAX_RAW;
    if !done || again != raw | READ_BEFORE || temperature[0] != temperature[1] {
        return Err(Error::Data(Invalid::Unexpected));
    }
    Ok(Reading {
        temperature: tmp112::temperature_centi(temperature[0]),
        moisture: raw,
    })
}

/// The moisture in tenths of a percent, between what the sensor reads `dry` and what it reads `wet`.
/// `None` when those two cannot be right.
pub fn percent(raw: u16, dry: i32, wet: i32) -> Option<i32> {
    (wet > dry).then(|| ((i32::from(raw) - dry) * 1000 / (wet - dry)).clamp(0, 1000))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_scale_runs_from_dry_to_wet() {
        assert_eq!(percent(6500, 6500, 13000), Some(0));
        assert_eq!(percent(9750, 6500, 13000), Some(500));
        assert_eq!(percent(13000, 6500, 13000), Some(1000));
        // Drier than the air it was set in, wetter than the water.
        assert_eq!(percent(0, 6500, 13000), Some(0));
        assert_eq!(percent(MAX_RAW, 6500, 13000), Some(1000));
        assert_eq!(percent(MAX_RAW, 0, 1), Some(1000));
        // Never set, or the wrong way round.
        assert_eq!(percent(9000, 7000, 7000), None);
        assert_eq!(percent(9000, 13000, 6500), None);
    }
}
