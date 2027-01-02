//! Maxim DS28E17, a bridge from 1-Wire to I²C: the I²C parts of the Soil Sensor sit behind one.
//!
//! A packet (a command, the I²C address, the number of bytes, the bytes, a CRC) goes to the bridge whole;
//! it reads as busy until the I²C transfer is done, then says how it went. What it reads comes without a
//! CRC: who cannot take a wrong bit reads twice.

use crate::Invalid;
use crate::onewire::{Error, Rom, Wire, crc16, select};

/// Its family in a device's number.
pub const FAMILY: u8 = 0x19;

const WRITE: u8 = 0x4B;
const READ: u8 = 0x87;
const WRITE_READ: u8 = 0x2D;
const SLEEP: u8 = 0x1E;
/// Addresses all devices at once.
const SKIP_ROM: u8 = 0xCC;

/// How many times the bridge is asked whether it is done, a slot each: about 20 ms. The longest transfer
/// here takes under 1 ms at its 100 kHz.
const BUSY_SLOTS: u32 = 300;

/// Write `bytes` to the I²C part at `address`.
pub fn write(wire: &mut impl Wire, rom: &Rom, address: u8, bytes: &[u8]) -> Result<(), Error> {
    transfer(
        wire,
        rom,
        &[WRITE, address << 1, bytes.len() as u8],
        bytes,
        &mut [],
    )
}

/// Read from the I²C part at `address`.
pub fn read(wire: &mut impl Wire, rom: &Rom, address: u8, bytes: &mut [u8]) -> Result<(), Error> {
    transfer(
        wire,
        rom,
        &[READ, address << 1 | 1, bytes.len() as u8],
        &[],
        bytes,
    )
}

/// Read the register `register` of the I²C part at `address`.
pub fn read_register(
    wire: &mut impl Wire,
    rom: &Rom,
    address: u8,
    register: u8,
    bytes: &mut [u8],
) -> Result<(), Error> {
    let packet = [WRITE_READ, address << 1, 1, register, bytes.len() as u8];
    transfer(wire, rom, &packet, &[], bytes)
}

/// Put every bridge on the bus to sleep. Each reset of the bus wakes them all, whoever it is for, so this is
/// the last thing to do on a bus that has one; other devices do not know the command.
pub fn sleep(wire: &mut impl Wire) {
    if wire.reset() {
        wire.write(&[SKIP_ROM, SLEEP]);
    }
}

fn transfer(
    wire: &mut impl Wire,
    rom: &Rom,
    head: &[u8],
    tail: &[u8],
    answer: &mut [u8],
) -> Result<(), Error> {
    // A reset ends its sleep; the next one is the first it may answer.
    wire.reset();
    select(wire, rom)?;
    wire.write(head);
    wire.write(tail);
    wire.write(&(!crc16(crc16(0, head), tail)).to_le_bytes());
    if (0..BUSY_SLOTS).all(|_| wire.read_bit()) {
        return Err(Error::Busy);
    }
    // How the packet and the address fared, and, where something was written, which byte was not taken.
    let mut status = [0; 2];
    let status = &mut status[..if head[0] == READ { 1 } else { 2 }];
    wire.read(status);
    if status.iter().any(|s| *s != 0) {
        // Ones all over: the bridge is gone, and the "not busy" before was a disturbance.
        return Err(match status[0] {
            0xFF => Error::Data(Invalid::Short),
            _ => Error::Refused,
        });
    }
    wire.read(answer);
    Ok(())
}
