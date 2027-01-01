//! What a board's process and the world say to each other, over the process's pipes.
//!
//! The board asks and waits for the [`Reply`], so its code runs in no time, and the world decides when it
//! goes on. What needs no answer it only tells. Times are the world's, in microseconds.

use std::io::{Read, Result, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

/// The program a board runs.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum App {
    /// `firmware/apps/radio_gateway.rs`.
    Gateway,
    /// `firmware/apps/radio_button.rs`: a node that sleeps.
    Button,
    /// A node that listens: the runtime (`tower::taf`) with the kind of `radio_actuator`, whose controls
    /// drive nothing.
    Actuator,
}

/// The board's input lines, a bit each.
pub mod pins {
    /// The SPIRIT1's nIRQ (low: an event).
    pub const RADIO_IRQ: u8 = 1 << 0;
    pub const BUTTON: u8 = 1 << 1;
    /// The USB cable is in.
    pub const VBUS: u8 = 1 << 2;
    pub const ACCEL: u8 = 1 << 3;
}

/// What a board starts with: everything that outlives a reset.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Boot {
    pub app: App,
    pub now: u64,
    pub pins: u8,
    /// The STM32's unique ID.
    pub uid: [u32; 3],
    /// Of the hardware random generator, another one each boot.
    pub seed: u64,
    pub eeprom: Vec<u8>,
    /// How often in a row it was reset within half a minute (`bootguard`'s RAM).
    pub resets: u32,
    /// How far the crystal is off, in parts per billion.
    pub ppb: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Call {
    /// One transfer to the SPIRIT1 that reads; the reply holds what came back.
    Read(Vec<u8>),
    /// One that writes or commands, and the SPIRIT1's shutdown line. No reply: the board goes on, and the
    /// world does it when its time comes.
    Write(Vec<u8>),
    Shutdown(bool),
    /// Program a word of the EEPROM, during which the CPU stands still.
    Program {
        offset: u32,
        word: [u8; 4],
    },
    /// Nothing to do until this time, a change of an input line or a byte on the console; the reply holds
    /// the bytes that came.
    Sleep(Option<u64>),
    /// The board resets itself. No reply: the process is ended.
    Reset {
        watchdog: bool,
    },
    /// The firmware panicked. No reply, as after [`Call::Reset`].
    Panic(String),
    /// Bytes sent on the console. No reply.
    Console(Vec<u8>),
    /// A key the AES engine is loaded with, so the world can open the frames. No reply.
    Key([u8; 16]),
}

impl Call {
    /// Whether the board waits for the reply.
    #[must_use]
    pub fn asks(&self) -> bool {
        matches!(
            self,
            Self::Read(_) | Self::Program { .. } | Self::Sleep(_) | Self::Reset { .. }
        ) || matches!(self, Self::Panic(_))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Request {
    pub at: u64,
    pub call: Call,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Reply {
    pub now: u64,
    pub pins: u8,
    pub data: Vec<u8>,
}

/// Write one message: its length, then itself, in one go.
pub fn send<T: Serialize>(to: &mut impl Write, message: &T) -> Result<()> {
    let mut bytes = vec![0; 4];
    bytes = postcard::to_extend(message, bytes).map_err(std::io::Error::other)?;
    let len = bytes.len() as u32 - 4;
    bytes[..4].copy_from_slice(&len.to_le_bytes());
    to.write_all(&bytes)?;
    to.flush()
}

/// Read one message.
pub fn receive<T: DeserializeOwned>(from: &mut impl Read) -> Result<T> {
    let mut len = [0; 4];
    from.read_exact(&mut len)?;
    let mut bytes = vec![0; u32::from_le_bytes(len) as usize];
    from.read_exact(&mut bytes)?;
    postcard::from_bytes(&bytes).map_err(std::io::Error::other)
}

/// A small generator of random numbers (splitmix64), so that a run can be made again.
#[derive(Clone, Debug)]
pub struct Random(pub u64);

impl Random {
    pub fn draw(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// A number below `n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.draw() % n
    }

    /// True in `percent` of the cases.
    pub fn percent(&mut self, percent: u32) -> bool {
        self.below(100) < u64::from(percent)
    }
}
