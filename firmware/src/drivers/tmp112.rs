//! Texas Instruments TMP112 thermometer driver (the Core Module's; the Climate Module's in its first
//! revision, the Temperature Tag), HAL-independent over [`embedded_hal::i2c::I2c`], with an async
//! [`measure`](Tmp112::measure) on the board's bus.
//!
//! One-shot: the sensor is told to convert once and is in shutdown (~1 µA) otherwise.

use embassy_stm32::i2c::Error;
use embassy_time::Timer;
use embedded_hal::i2c::I2c;
use tower_modules::tmp112::temperature_centi;

use crate::i2c::I2cBus;

/// The address on the Climate Module and the Temperature Tag (ADD0 to ground).
pub const ADDR_GND: u8 = 0x48;
/// The Core Module's (ADD0 to V+).
pub const ADDR_VPLUS: u8 = 0x49;
/// ADD0 to SDA.
pub const ADDR_SDA: u8 = 0x4A;
/// ADD0 to SCL.
pub const ADDR_SCL: u8 = 0x4B;

// Pointer-register addresses.
const REG_TEMP: u8 = 0x00;
const REG_CONFIG: u8 = 0x01;

// Configuration register, high byte.
const CFG_OS: u8 = 0x80; // one-shot start / conversion-ready flag
const CFG_SD: u8 = 0x01; // shutdown mode
const CFG_BASE_HI: u8 = 0x60; // R1=R0=1 (12-bit converter), all other bits 0
// Configuration register, low byte: the reset default (CR = 4 Hz, normal mode).
// Irrelevant while shut down; kept so a register read-back matches the datasheet.
const CFG_LO: u8 = 0xA0;

/// A conversion takes 26 ms (typical; 35 ms at the most): the result is looked for this long after
/// [`trigger`](Tmp112::trigger), in milliseconds, not before (see [`ready`](Tmp112::ready)).
pub const CONVERSION_MS: u64 = 27;
/// Then a few more times, as the CPU works for every look.
const POLL_MS: u64 = 3;
const POLL_TRIES: usize = 8;

/// A TMP112 on an I²C bus.
pub struct Tmp112<I2C> {
    i2c: I2C,
    addr: u8,
}

impl<I2C: I2c> Tmp112<I2C> {
    /// The TMP112 at `addr` (one of the `ADDR_*`).
    pub fn new(i2c: I2C, addr: u8) -> Self {
        Self { i2c, addr }
    }

    /// Shut it down, so that it converts on demand only ([`trigger`](Self::trigger) leaves it shut down
    /// as well). After its power comes up it converts four times a second on its own.
    pub fn shutdown(&mut self) -> Result<(), I2C::Error> {
        self.write_config(CFG_BASE_HI | CFG_SD)
    }

    /// Start one conversion (OS=1, SD=1), after which it is in shutdown again by itself.
    pub fn trigger(&mut self) -> Result<(), I2C::Error> {
        self.write_config(CFG_BASE_HI | CFG_SD | CFG_OS)
    }

    /// Whether the conversion has finished. Ask [`CONVERSION_MS`] after the trigger at the earliest: the
    /// OS bit reads 1 right after that and drops to 0 only once the conversion is under way, so a look
    /// before could take the last sample for the new one.
    pub fn ready(&mut self) -> Result<bool, I2C::Error> {
        let mut cfg = [0u8; 2];
        self.i2c.write_read(self.addr, &[REG_CONFIG], &mut cfg)?;
        Ok(cfg[0] & CFG_OS != 0)
    }

    /// The temperature of the last conversion, in hundredths of a degree Celsius.
    pub fn read(&mut self) -> Result<i16, I2C::Error> {
        let mut b = [0u8; 2];
        self.i2c.write_read(self.addr, &[REG_TEMP], &mut b)?;
        Ok(temperature_centi(b))
    }

    fn write_config(&mut self, hi: u8) -> Result<(), I2C::Error> {
        self.i2c.write(self.addr, &[REG_CONFIG, hi, CFG_LO])
    }
}

impl Tmp112<I2cBus> {
    /// Measure once: the temperature in hundredths of a degree Celsius. The CPU is awake for 2 ms of it:
    /// the ATSHA204A is put back to sleep once after each burst of traffic, its wake delay slept through
    /// ([`I2cBus::rest`]), and not waited for after each transaction (11 ms).
    pub async fn measure(&mut self) -> Result<i16, Error> {
        let (bus, addr) = (self.i2c, self.addr);
        let triggered = bus.raw(|b| Tmp112::new(b, addr).trigger());
        bus.rest().await;
        triggered?;
        Timer::after_millis(CONVERSION_MS).await;
        let mut tries = 1;
        let sample = loop {
            let sample = bus.raw(|b| {
                let mut thermometer = Tmp112::new(b, addr);
                match thermometer.ready() {
                    Ok(false) if tries < POLL_TRIES => None,
                    Ok(_) => Some(thermometer.read()),
                    Err(e) => Some(Err(e)),
                }
            });
            if let Some(sample) = sample {
                break sample;
            }
            tries += 1;
            Timer::after_millis(POLL_MS).await;
        };
        bus.rest().await;
        sample
    }
}
