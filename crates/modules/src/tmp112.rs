//! Texas Instruments TMP112 (the Core Module's thermometer, the Climate Module's in its first
//! revision): the temperature register's conversion.

/// Temperature in hundredths of a degree Celsius from the temperature register: a signed 8.4
/// fixed-point number in the upper 12 bits.
pub fn temperature_centi(register: [u8; 2]) -> i16 {
    let sixteenths = i32::from(i16::from_be_bytes(register) >> 4);
    (sixteenths * 100 / 16) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The data sheet's table of temperatures.
    #[test]
    fn temperature_vectors() {
        for (register, centi) in [
            (0x7FF0, 12793),
            (0x6400, 10000),
            (0x5000, 8000),
            (0x1900, 2500),
            (0x0040, 25),
            (0x0000, 0),
            (0xFFC0, -25),
            (0xE700, -2500),
            (0xC900, -5500),
        ] {
            assert_eq!(
                temperature_centi(u16::to_be_bytes(register)),
                centi,
                "{register:#06x}"
            );
        }
    }
}
