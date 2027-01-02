//! Maxim DS18B20, the thermometer on a 1-Wire cable.

use crate::Invalid;
use crate::onewire::{Error, Rom, Wire, crc8, select};

/// Its family in a device's number.
pub const FAMILY: u8 = 0x28;
/// A conversion at the full resolution, in milliseconds. It is supplied over its own wire meanwhile.
pub const CONVERSION_MS: u32 = 750;

const WRITE_SCRATCHPAD: u8 = 0x4E;
const CONVERT: u8 = 0x44;
const READ_SCRATCHPAD: u8 = 0xBE;

/// Ask for 12 bits (1/16 °C), whatever the thermometer was left with. It forgets this without power.
pub fn set_up(wire: &mut impl Wire, rom: &Rom) -> Result<(), Error> {
    select(wire, rom)?;
    // The two alarm bytes, which nothing here uses, as the factory leaves them; the resolution.
    wire.write(&[WRITE_SCRATCHPAD, 0x4B, 0x46, 0x7F]);
    Ok(())
}

/// Start a conversion; [`read`] it after [`CONVERSION_MS`].
pub fn start(wire: &mut impl Wire, rom: &Rom) -> Result<(), Error> {
    select(wire, rom)?;
    wire.write(&[CONVERT]);
    Ok(())
}

/// The temperature in hundredths of a degree Celsius.
pub fn read(wire: &mut impl Wire, rom: &Rom) -> Result<i16, Error> {
    select(wire, rom)?;
    wire.write(&[READ_SCRATCHPAD]);
    let mut scratchpad = [0; 9];
    wire.read(&mut scratchpad);
    temperature_centi(&scratchpad).map_err(Error::Data)
}

/// The temperature in a scratchpad, in hundredths of a degree Celsius.
pub fn temperature_centi(scratchpad: &[u8; 9]) -> Result<i16, Invalid> {
    if crc8(scratchpad) != 0 {
        return Err(Invalid::Crc);
    }
    // A line held low reads as zeros, whose CRC fits; the resolution's byte is never 0. And what a
    // thermometer holds from its power-up until it has converted is 85 °C: after a start it means that the
    // supply broke down. Its reserved byte 6 tells that from a real 85 °C.
    if scratchpad[4] == 0 || (scratchpad[0], scratchpad[1], scratchpad[6]) == (0x50, 0x05, 0x0C) {
        return Err(Invalid::Unexpected);
    }
    let sixteenths = i32::from(i16::from_le_bytes([scratchpad[0], scratchpad[1]]));
    Ok((sixteenths * 100 / 16) as i16)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A scratchpad with its CRC.
    fn scratchpad(temperature: u16, byte6: u8) -> [u8; 9] {
        let [low, high] = temperature.to_le_bytes();
        let mut s = [low, high, 0x4B, 0x46, 0x7F, 0xFF, byte6, 0x10, 0];
        s[8] = crc8(&s[..8]);
        s
    }

    /// The data sheet's table of temperatures.
    #[test]
    fn temperature_vectors() {
        for (register, centi) in [
            (0x07D0, 12500),
            (0x0550, 8500),
            (0x0191, 2506),
            (0x00A2, 1012),
            (0x0008, 50),
            (0x0000, 0),
            (0xFFF8, -50),
            (0xFF5E, -1012),
            (0xFE6F, -2506),
            (0xFC90, -5500),
        ] {
            assert_eq!(
                temperature_centi(&scratchpad(register, 0x10)),
                Ok(centi),
                "{register:#06x}"
            );
        }
    }

    #[test]
    fn what_is_not_a_measurement() {
        // A thermometer's scratchpad after its power-up, the way it is found in every one (its CRC is 1C).
        let fresh = [0x50, 0x05, 0x4B, 0x46, 0x7F, 0xFF, 0x0C, 0x10, 0x1C];
        assert_eq!(temperature_centi(&fresh), Err(Invalid::Unexpected));
        assert_eq!(temperature_centi(&[0x00; 9]), Err(Invalid::Unexpected), "shorted");
        assert_eq!(temperature_centi(&[0xFF; 9]), Err(Invalid::Crc), "nobody there");
        let mut damaged = scratchpad(0x0191, 0x10);
        damaged[0] ^= 1;
        assert_eq!(temperature_centi(&damaged), Err(Invalid::Crc));
    }
}
