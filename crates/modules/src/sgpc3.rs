//! Sensirion SGPC3 (the VOC-LP Tag): its words on the wire, what identifies it, and the absolute
//! humidity its compensation takes.

use crate::Invalid;
use crate::crc::crc8;

/// A word of the sensor's answer: two bytes, the high one first, and their CRC.
pub fn decode(answer: &[u8; 3]) -> Result<u16, Invalid> {
    if crc8(&answer[..2], 0xFF) != answer[2] {
        return Err(Invalid::Crc);
    }
    Ok(u16::from_be_bytes([answer[0], answer[1]]))
}

/// A command with the word it takes: the sensor wants the word's CRC after it.
pub fn encode(command: [u8; 2], word: u16) -> [u8; 5] {
    let w = word.to_be_bytes();
    [command[0], command[1], w[0], w[1], crc8(&w, 0xFF)]
}

/// Whether a feature set word is that of an SGPC3 with everything the driver uses: product type 1 in
/// the top four bits (the SGP30, at the same address, has 0), and feature set 6 or later in the low
/// byte (the ultra-low-power mode and the continuous start came with it).
pub fn is_supported(feature_set: u16) -> bool {
    feature_set >> 12 == 1 && feature_set & 0x1F >= 6
}

/// Saturated air's water content in 1/256 g/m³, every 5 °C from -20 to 60 °C, by the datasheet's
/// formula: `216.7 * 6.112 * exp(17.62 T / (243.12 + T)) / (273.15 + T)`.
const SATURATED: [u16; 17] = [
    276, 412, 605, 873, 1241, 1739, 2402, 3276, 4414, 5880, 7748, 10105, 13052, 16704, 21193, 26667, 33292,
];
const FIRST: i32 = -2000;
const STEP: i32 = 500;

/// The absolute humidity in the sensor's unit, 1/256 g/m³, of air at `centi` hundredths of a degree
/// Celsius and `deci` tenths of a percent relative humidity. Within 2 % of the formula, less than the
/// humidity sensor's own error. At least 1: 0 switches the compensation off.
pub fn absolute_humidity(centi: i16, deci: u16) -> u16 {
    let last = FIRST + STEP * (SATURATED.len() as i32 - 1);
    let from_first = i32::from(centi).clamp(FIRST, last) - FIRST;
    let i = ((from_first / STEP) as usize).min(SATURATED.len() - 2);
    let (low, high) = (i32::from(SATURATED[i]), i32::from(SATURATED[i + 1]));
    let saturated = low + (high - low) * (from_first - i as i32 * STEP) / STEP;
    ((saturated * i32::from(deci.min(1000)) + 500) / 1000).max(1) as u16
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;

    /// The datasheet's example: the CRC of 0xBEEF is 0x92.
    #[test]
    fn words_carry_their_crc() {
        assert_eq!(decode(&[0xBE, 0xEF, 0x92]), Ok(0xBEEF));
        assert_eq!(decode(&[0xBE, 0xEE, 0x92]), Err(Invalid::Crc));
        // What a sensor that is gone leaves on the bus.
        assert_eq!(decode(&[0xFF, 0xFF, 0xFF]), Err(Invalid::Crc));
        assert_eq!(encode([0x20, 0x61], 0xBEEF), [0x20, 0x61, 0xBE, 0xEF, 0x92]);
        // The ultra-low-power mode's command, and the feature set a VOC-LP Tag answered (both from
        // TOWER Bridge, which reads the tag).
        assert_eq!(encode([0x20, 0x9F], 0), [0x20, 0x9F, 0x00, 0x00, 0x81]);
        assert_eq!(decode(&[0x10, 0x06, 0x49]), Ok(0x1006));
    }

    #[test]
    fn tells_an_sgpc3_from_its_relatives() {
        assert!(is_supported(0x1006));
        assert!(is_supported(0x1007));
        // An SGPC3 from before the ultra-low-power mode, and an SGP30.
        assert!(!is_supported(0x1005));
        assert!(!is_supported(0x0022));
        assert!(!is_supported(0xFFFF));
    }

    #[test]
    fn absolute_humidity_follows_the_formula() {
        let formula = |t: f64, rh: f64| {
            216.7 * (rh / 100.0 * 6.112 * (17.62 * t / (243.12 + t)).exp()) / (273.15 + t) * 256.0
        };
        for centi in (-2000..=6000).step_by(70) {
            for deci in (50..=1000).step_by(50) {
                let got = f64::from(absolute_humidity(centi, deci));
                let want = formula(f64::from(centi) / 100.0, f64::from(deci) / 10.0);
                assert!(
                    (got - want).abs() <= want * 0.02 + 1.0,
                    "{centi} {deci}: {got} for {want}"
                );
            }
        }
        // Room air: 11.5 g/m³.
        assert_eq!(absolute_humidity(2500, 500), 2940);
    }

    #[test]
    fn absolute_humidity_has_no_zero_and_no_edge() {
        assert_eq!(absolute_humidity(2500, 0), 1);
        assert_eq!(absolute_humidity(i16::MIN, 1000), SATURATED[0]);
        assert_eq!(absolute_humidity(i16::MAX, u16::MAX), SATURATED[16]);
        assert_eq!(absolute_humidity(6000, 1000), SATURATED[16]);
    }
}
