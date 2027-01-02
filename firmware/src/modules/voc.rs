//! The TOWER VOC-LP Tag: a Sensirion SGPC3, the total of volatile organic compounds in the air.
//!
//! **Even steps.** The sensor is asked every 30 s ([`due`](VocTag::due)), whatever else the node does
//! and however rarely it reports: its algorithm counts on that. It costs 65 µA on average by the
//! datasheet, more than everything else of a climate node together.
//!
//! **The value** is relative to the cleanest air of the past hours, which the sensor takes as its
//! baseline. After a power-up it needs hours to settle (about 5 h, and a day for the accuracy the
//! datasheet gives), even with the accelerated start the driver gives it: the hot plate on for
//! [`WARM_UP`], about 2.5 mAh, once. A node that only started again (a new firmware, a reboot) finds the
//! sensor powered and with its baseline, and goes on with it.
//!
//! **Humidity** changes the signal, so every measurement is compensated with the air's absolute humidity
//! when there is a humidity sensor.
//!
//! ```ignore
//! if let Some(mut voc) = VocTag::probe(bus).await {
//!     loop {
//!         Timer::at(voc.due()).await;
//!         let ppb = voc.measure(Some((2150, 453))).await?; // 21.50 °C, 45.3 %
//!         info!("{:?} ppb", ppb);
//!     }
//! }
//! ```

use core::fmt;

use embassy_time::{Duration, Instant, Timer};
use tower_modules::Invalid;
use tower_modules::sgpc3 as codec;

use crate::drivers::sgpc3::{self, Command, Sgpc3};
use crate::i2c::I2cBus;

/// How long a sensor that was without power is heated before its first measurement, as its maker
/// recommends for this mode.
pub const WARM_UP: Duration = Duration::from_secs(180);
/// How long after the first measurement an answer of 0 is the algorithm still starting, not clean air
/// (seen on a tag by TOWER Bridge, which reads the same sensor in the same mode).
const STARTING: Duration = Duration::from_secs(300);
/// The time between two measurements.
const PERIOD: Duration = Duration::from_secs(sgpc3::PERIOD_S);
/// Margin on the time a command takes.
const MARGIN_MS: u64 = 2;
/// Failed measurements in a row after which the tag counts as gone.
const GIVE_UP: u8 = 3;

/// A measurement that failed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// An I²C transfer failed (the tag is not there, or the bus is stuck).
    Bus,
    /// The sensor's answer was not what it should be.
    Data(Invalid),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Bus => f.write_str("I2C error"),
            Error::Data(e) => write!(f, "SGPC3: {e}"),
        }
    }
}

/// The VOC-LP Tag on the board's I²C bus.
pub struct VocTag {
    bus: I2cBus,
    due: Instant,
    /// Until then the sensor answers 0 without having measured anything.
    starting: Instant,
    failures: u8,
}

impl VocTag {
    /// Look for the tag and start it. `None` when it does not answer as an SGPC3.
    pub async fn probe(bus: I2cBus) -> Option<Self> {
        let found = Self::set_up(bus).await;
        bus.rest().await;
        let due = Instant::now() + found.ok()??;
        Some(Self {
            bus,
            due,
            starting: due + STARTING,
            failures: 0,
        })
    }

    /// The datasheet's order after a power-up. How long the first measurement has to wait, or `None` for
    /// another sensor at this address.
    async fn set_up(bus: I2cBus) -> Result<Option<Duration>, Error> {
        if !codec::is_supported(run(bus, Command::Features).await?) {
            return Ok(None);
        }
        // What a sensor that stayed powered knows; one that did not has nothing to say yet.
        let baseline = run(bus, Command::Baseline).await.unwrap_or(0);
        let steps = [
            Command::UltraLowPower,
            Command::Start,
            Command::SetBaseline(baseline),
        ];
        let (steps, wait) = match baseline {
            0 => (&steps[..2], WARM_UP),
            _ => (&steps[..], Duration::MIN),
        };
        for &step in steps {
            run(bus, step).await?;
        }
        Ok(Some(wait))
    }

    /// Whether the tag failed too many measurements in a row to still be there: drop it and
    /// [`probe`](Self::probe) again.
    pub fn gone(&self) -> bool {
        self.failures >= GIVE_UP
    }

    /// When the next [`measure`](Self::measure) is due.
    pub fn due(&self) -> Instant {
        self.due
    }

    /// Measure: the TVOC in ppb, `None` while the sensor is still starting (it answers 0 to the first
    /// measurement, and may for minutes). Takes about 65 ms, the MCU asleep for most of it. `air` is the temperature and the relative humidity (hundredths of a degree
    /// Celsius, tenths of a percent) the value is compensated with; without them it is not.
    pub async fn measure(&mut self, air: Option<(i16, u16)>) -> Result<Option<u16>, Error> {
        let now = Instant::now();
        // From when it was due, so that the steps stay even; not two at once after a long wait.
        self.due = (self.due + PERIOD).max(now + PERIOD / 2);
        let result = self.cycle(air).await;
        self.bus.rest().await;
        match result {
            Ok(ppb) => {
                self.failures = 0;
                Ok((ppb != 0 || now >= self.starting).then_some(ppb))
            }
            Err(e) => {
                self.failures = self.failures.saturating_add(1);
                Err(e)
            }
        }
    }

    async fn cycle(&self, air: Option<(i16, u16)>) -> Result<u16, Error> {
        // 0 switches the compensation off.
        let humidity = air.map_or(0, |(centi, deci)| codec::absolute_humidity(centi, deci));
        run(self.bus, Command::SetHumidity(humidity)).await?;
        run(self.bus, Command::Tvoc).await
    }
}

/// Send a command, give the sensor the time it takes, and read its answer; 0 for a command without one.
async fn run(bus: I2cBus, command: Command) -> Result<u16, Error> {
    bus.raw(|b| Sgpc3::new(b).send(command)).map_err(|_| Error::Bus)?;
    Timer::after_millis(command.ms() + MARGIN_MS).await;
    if !command.has_answer() {
        return Ok(0);
    }
    bus.raw(|b| Sgpc3::new(b).answer()).map_err(|e| match e {
        sgpc3::Error::Bus(_) => Error::Bus,
        sgpc3::Error::Data(e) => Error::Data(e),
    })
}
