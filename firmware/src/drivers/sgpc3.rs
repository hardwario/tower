//! Sensirion SGPC3 gas sensor driver (the VOC-LP Tag), HAL-independent over
//! [`embedded_hal::i2c::I2c`].
//!
//! The sensor gives the total of volatile organic compounds (TVOC) in parts per billion. It knows no
//! fresh air: its own algorithm follows the signal and takes the cleanest air of the past as its
//! baseline, for which it has to be asked in even steps, every [`PERIOD_S`] in the ultra-low-power mode
//! (65 µA on average by the datasheet, nearly all of it 40 ms of its hot plate at 49 mA), every 2 s in
//! the other one (1 mA). The order after a power-up is the datasheet's: the mode, the
//! [start](Command::Start), then the measurements.
//!
//! A [`Command`] is written, and its answer, where it has one, read after the time it takes
//! ([`Command::ms`]); the sensor does not answer its address meanwhile. What the words mean is
//! [`tower_modules::sgpc3`]'s.

use embedded_hal::i2c::I2c;
use tower_modules::Invalid;
use tower_modules::sgpc3 as codec;

/// The one address it has (the SGP30 has it too: [`Command::Features`] tells them apart).
pub const ADDR: u8 = 0x58;
/// The ultra-low-power mode's measurements are this far apart, and no other time.
pub const PERIOD_S: u64 = 30;

/// What the sensor is told or asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Asks which sensor it is ([`codec::is_supported`]).
    Features,
    /// Asks where its algorithm has the baseline, for [`Command::SetBaseline`] after the next start; 0
    /// while it has none (about the first hour).
    Baseline,
    /// Asks for a measurement: the TVOC in ppb.
    Tvoc,
    /// The ultra-low-power mode, before the start.
    UltraLowPower,
    /// Start over: the baseline is forgotten, and the hot plate stays on (49 mA) until the first
    /// measurement is asked for, which shortens the hours the sensor needs to settle.
    Start,
    /// After a start: go on with the baseline that was read before it.
    SetBaseline(u16),
    /// The air's absolute humidity ([`codec::absolute_humidity`]), which the following measurements are
    /// compensated with; 0 for no compensation.
    SetHumidity(u16),
}

impl Command {
    /// The command's second byte (the first is `0x20`), and the word that goes with it.
    const fn code(self) -> (u8, Option<u16>) {
        match self {
            Command::Features => (0x2F, None),
            Command::Baseline => (0x15, None),
            Command::Tvoc => (0x08, None),
            Command::UltraLowPower => (0x9F, Some(0)),
            Command::Start => (0xAE, None),
            Command::SetBaseline(word) => (0x1E, Some(word)),
            Command::SetHumidity(word) => (0x61, Some(word)),
        }
    }

    /// How long it takes at the most, in milliseconds.
    pub const fn ms(self) -> u64 {
        match self {
            Command::Tvoc => 50,
            _ => 10,
        }
    }

    /// Whether the sensor answers it with a word.
    pub const fn has_answer(self) -> bool {
        matches!(self, Command::Features | Command::Baseline | Command::Tvoc)
    }
}

/// An answer that could not be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error<E> {
    /// The bus transfer failed (a NACK while the sensor is still busy, or no sensor).
    Bus(E),
    /// The sensor answered, but the CRC does not match.
    Data(Invalid),
}

/// An SGPC3 on an I²C bus.
pub struct Sgpc3<I2C> {
    i2c: I2C,
}

impl<I2C: I2c> Sgpc3<I2C> {
    pub fn new(i2c: I2C) -> Self {
        Self { i2c }
    }

    /// Send a command; the next one, or [`answer`](Self::answer), after [`Command::ms`].
    pub fn send(&mut self, command: Command) -> Result<(), I2C::Error> {
        let (code, word) = command.code();
        let frame = codec::encode([0x20, code], word.unwrap_or(0));
        self.i2c
            .write(ADDR, if word.is_some() { &frame } else { &frame[..2] })
    }

    /// The answer to the command sent last.
    pub fn answer(&mut self) -> Result<u16, Error<I2C::Error>> {
        let mut answer = [0u8; 3];
        self.i2c.read(ADDR, &mut answer).map_err(Error::Bus)?;
        codec::decode(&answer).map_err(Error::Data)
    }
}
