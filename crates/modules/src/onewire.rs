//! 1-Wire, the bus on one line of the Sensor Module: the two checksums, a device's number, and the
//! search that finds the devices there are. The time slots are a driver's ([`Wire`]).

use core::fmt;

use crate::Invalid;

/// The master's end of the bus, a slot at a time.
pub trait Wire {
    /// The reset pulse: whether a device answered it.
    fn reset(&mut self) -> bool;
    fn write_bit(&mut self, bit: bool);
    fn read_bit(&mut self) -> bool;

    /// Bytes go with their lowest bit first.
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            for i in 0..8 {
                self.write_bit(byte >> i & 1 != 0);
            }
        }
    }

    fn read(&mut self, bytes: &mut [u8]) {
        for byte in bytes {
            *byte = (0..8).fold(0, |byte, i| byte | u8::from(self.read_bit()) << i);
        }
    }
}

/// What went wrong with a device.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// Nothing answers on the bus.
    Absent,
    /// The device answered with something else than it should.
    Data(Invalid),
    /// A DS28E17 did not finish.
    Busy,
    /// A DS28E17 did not get its packet whole, or the part behind it did not take a byte.
    Refused,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Absent => f.write_str("no answer on 1-Wire"),
            Error::Data(e) => write!(f, "1-Wire: {e}"),
            Error::Busy => f.write_str("1-Wire bridge busy"),
            Error::Refused => f.write_str("1-Wire bridge refused"),
        }
    }
}

/// A device's number: the family, 48 bits of its own, and a CRC of both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rom(pub [u8; 8]);

impl Rom {
    /// What kind of device it is.
    pub const fn family(&self) -> u8 {
        self.0[0]
    }
}

impl fmt::Display for Rom {
    /// As the devices' makers and Linux write it: the family, then the number, its highest byte first.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02x}-", self.0[0])?;
        self.0[1..7].iter().rev().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

const MATCH_ROM: u8 = 0x55;
const SEARCH_ROM: u8 = 0xF0;

/// Reset the bus and address one device: what is written next is for it alone.
pub fn select(wire: &mut impl Wire, rom: &Rom) -> Result<(), Error> {
    if !wire.reset() {
        return Err(Error::Absent);
    }
    wire.write(&[MATCH_ROM]);
    wire.write(&rom.0);
    Ok(())
}

/// The search for all devices on the bus, one a pass, always in the same order (Maxim's application
/// note 187). In each pass every device still in it sends its next bit and its complement; where devices
/// differ both read 0, and the master says which of them go on.
pub struct Search {
    rom: [u8; 8],
    /// The last place (1 to 64) where the last pass took the devices with a 0 and left others out; 0
    /// when it left none.
    branch: u8,
    done: bool,
}

impl Search {
    #[expect(clippy::new_without_default, reason = "a search is begun, not defaulted")]
    pub const fn new() -> Self {
        Self {
            rom: [0; 8],
            branch: 0,
            done: false,
        }
    }

    /// The next device; `None` when there are no more. After an error the search is over: begin a new one.
    pub fn next(&mut self, wire: &mut impl Wire) -> Result<Option<Rom>, Error> {
        if core::mem::replace(&mut self.done, true) || !wire.reset() {
            return Ok(None);
        }
        wire.write(&[SEARCH_ROM]);
        let mut branch = 0;
        for place in 1..=64u8 {
            let (byte, mask) = (usize::from((place - 1) / 8), 1 << ((place - 1) % 8));
            let one = match (wire.read_bit(), wire.read_bit()) {
                // Nobody is left: a device was unplugged, or a bit was read wrong.
                (true, true) => return Err(Error::Data(Invalid::Short)),
                (false, false) => {
                    let one = match place {
                        _ if place < self.branch => self.rom[byte] & mask != 0,
                        _ => place == self.branch,
                    };
                    if !one {
                        branch = place;
                    }
                    one
                }
                (bit, _) => bit,
            };
            wire.write_bit(one);
            if one {
                self.rom[byte] |= mask;
            } else {
                self.rom[byte] &= !mask;
            }
        }
        // A line held low reads as a device of zeros, whose CRC fits.
        if self.rom[0] == 0 {
            return Err(Error::Data(Invalid::Unexpected));
        }
        if crc8(&self.rom) != 0 {
            return Err(Error::Data(Invalid::Crc));
        }
        self.branch = branch;
        self.done = branch == 0;
        Ok(Some(Rom(self.rom)))
    }
}

/// Give the devices that a search `found` their places, the numbers that they are known by; `false` when one
/// has none left. A device keeps its place also while it is not found: a thermometer must not take the name
/// of another one because that is unplugged. A new device takes the place of one that is not there, as it
/// most likely replaces it, before a free one.
pub fn place(places: &mut [Option<Rom>], found: &[Rom]) -> bool {
    let mut all = true;
    for rom in found {
        if places.contains(&Some(*rom)) {
            continue;
        }
        let gone = places.iter().position(|p| p.is_some_and(|p| !found.contains(&p)));
        match gone.or_else(|| places.iter().position(Option::is_none)) {
            Some(i) => places[i] = Some(*rom),
            None => all = false,
        }
    }
    all
}

/// 1-Wire's CRC-8 (x^8 + x^5 + x^4 + 1, the lowest bit first, from 0): 0 over data with its CRC.
pub fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |crc, byte| {
        (0..8).fold(crc ^ byte, |crc, _| {
            crc >> 1 ^ if crc & 1 != 0 { 0x8C } else { 0 }
        })
    })
}

/// 1-Wire's CRC-16 (x^16 + x^15 + x^2 + 1, the lowest bit first, from 0), on from `crc`. On the bus it is
/// inverted.
pub fn crc16(crc: u16, data: &[u8]) -> u16 {
    data.iter().fold(crc, |crc, byte| {
        (0..8).fold(crc ^ u16::from(*byte), |crc, _| {
            crc >> 1 ^ if crc & 1 != 0 { 0xA001 } else { 0 }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_keeps_its_place() {
        let rom = |n| Rom([0x28, n, 0, 0, 0, 0, 0, 0]);
        let mut places = [None; 3];
        assert!(place(&mut places, &[rom(1), rom(5)]));
        assert_eq!(places, [Some(rom(1)), Some(rom(5)), None]);
        // The first one is unplugged for a while; then there is one more, whose number is lower.
        assert!(place(&mut places, &[rom(5)]));
        assert!(place(&mut places, &[rom(0), rom(1), rom(5)]));
        assert_eq!(places, [Some(rom(1)), Some(rom(5)), Some(rom(0))]);
        // One is replaced.
        assert!(place(&mut places, &[rom(0), rom(1), rom(9)]));
        assert_eq!(places, [Some(rom(1)), Some(rom(9)), Some(rom(0))]);
        // One too many.
        assert!(!place(&mut places, &[rom(0), rom(1), rom(2), rom(9)]));
        assert_eq!(places, [Some(rom(1)), Some(rom(9)), Some(rom(0))]);
    }

    #[test]
    fn checksums() {
        // Maxim's application note 27: the ROM 02 1C B8 01 00 00 00 has the CRC A2.
        assert_eq!(crc8(&[0x02, 0x1C, 0xB8, 0x01, 0x00, 0x00, 0x00]), 0xA2);
        assert_eq!(crc8(&[0x02, 0x1C, 0xB8, 0x01, 0x00, 0x00, 0x00, 0xA2]), 0);
        // CRC-16/ARC's check value.
        assert_eq!(crc16(0, b"123456789"), 0xBB3D);
        assert_eq!(crc16(crc16(0, b"1234"), b"56789"), 0xBB3D);
    }

    #[test]
    fn a_number_reads_as_linux_writes_it() {
        extern crate std;
        use std::string::ToString;
        let rom = Rom([0x28, 0xFF, 0x64, 0x1E, 0x8C, 0x16, 0x03, 0x5A]);
        assert_eq!(rom.to_string(), "28-03168c1e64ff");
    }
}
