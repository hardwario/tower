//! The TOWER Sensor Module: terminals for a cable, with pull-ups and a supply that an I/O expander
//! switches (a TCA9534A at `0x3E`), and no sensor of its own.
//!
//! What can be on a terminal ([`Line`]):
//!
//! - **a contact** (a door, a button), [`Line::contact`]: told from the line alone, with the MCU's own
//!   pull-up of about 40 kΩ. A closed contact would draw 75 µA through it all the time, so while it is
//!   closed the pull-up is on for 1 ms in every [`CLOSED_LOOK`] only; while it is open, closing it is an
//!   interrupt.
//! - **pulses** of a meter or a flow sensor, [`Line::count`]: counted in the line's interrupt
//!   ([`tower_modules::pulse`]), so none is lost while the radio or the EEPROM keeps the MCU busy. The
//!   pull-up stays on, which costs nothing between the pulses of a contact that rests open.
//! - **a flood detector** (a Jablotron LD-81), [`SensorModule::is_open`]: it wants more current than
//!   the MCU's pull-up gives, so the module's 4.7 kΩ goes on for [`FLOOD_LOOK`] and off again.
//! - **1-Wire** on terminal B, [`Cable`]: a Soil Sensor and DS18B20 thermometers, found by themselves.
//!
//! The first two need nothing of the module but its terminals.
//!
//! # Wiring
//!
//! Terminal A is header P4 (PA4), B is P5 (PA5). The module's revision 1.1 has five terminals: A, GND, VDD,
//! C, B. Its VDD is switched, and C is tied to GND from the factory. Revision 1.0 has no VDD: there the
//! 1-Wire devices take their supply from terminal A, over its 56 Ω pull-up. The two revisions are told
//! apart by the expander's P0 and P1, which revision 1.1 connects to each other.
//!
//! The expander's outputs are active low: P3 VDD (revision 1.1), P4 and P5 the 56 Ω and the 4.7 kΩ pull-up
//! of A, P6 and P7 the 4.7 kΩ and the 56 Ω one of B. (From the previous generation's SDK, whose order of
//! steps on 1-Wire this follows as well.)

use core::cell::RefCell;
use core::fmt;
use core::task::{Context, Waker};

use critical_section::Mutex;
use embassy_futures::yield_now;
use embassy_stm32::exti::ExtiInput;
use embassy_stm32::gpio::Pull;
use embassy_stm32::i2c::Error as BusError;
use embassy_stm32::mode::Async;
use embassy_stm32::pac::gpio::vals::{Idr, Moder, Ot, Pupdr};
use embassy_stm32::pac::{EXTI, GPIOA};
use embassy_time::{Duration, Instant, Timer};
use tower_modules::onewire::{self, Error, Rom, Search, Wire};
use tower_modules::pulse::Counter;
use tower_modules::{ds18b20, ds28e17, soil};

use crate::board::{EDGE_HOOK, Irqs, SensorPins};
use crate::drivers::tca9534a::Tca9534a;
use crate::i2c::I2cBus;
use crate::rt::clock::delay_us;

/// How often a closed contact is looked at: one that opens is seen this late at the most.
pub const CLOSED_LOOK: Duration = Duration::from_millis(500);
/// How long a flood detector is supplied before its answer is read.
pub const FLOOD_LOOK: Duration = Duration::from_millis(5);
/// How long the MCU's pull-up is on before the line is read: enough for a cable of hundreds of metres.
const PULL_UP: Duration = Duration::from_millis(1);

/// The expander's address. No other TOWER module has it.
const ADDR: u8 = 0x3E;
const LINK_OUT: u8 = 1 << 0;
const LINK_IN: u8 = 1 << 1;
const VDD: u8 = 1 << 3;
const A_56R: u8 = 1 << 4;
const A_4K7: u8 = 1 << 5;
const B_4K7: u8 = 1 << 6;
/// Every output high: everything off.
const OFF: u8 = 0xFF;

/// A terminal that an app can use.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Terminal {
    A,
    B,
}

impl Terminal {
    pub const ALL: [Self; 2] = [Terminal::A, Terminal::B];

    /// Its pin of GPIOA, and its EXTI line.
    const fn pin(self) -> usize {
        4 + self as usize
    }
}

impl fmt::Display for Terminal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Terminal::A => "A",
            Terminal::B => "B",
        })
    }
}

// ---- the expander --------------------------------------------------------------------------------

/// Which module it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Revision {
    /// Four terminals, none with a supply.
    R1_0,
    /// Five terminals, one of them VDD.
    R1_1,
}

impl fmt::Display for Revision {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Revision::R1_0 => "1.0",
            Revision::R1_1 => "1.1",
        })
    }
}

/// The module's expander, which switches the pull-ups and the supply. A `Copy` handle, like the bus's: each
/// switch reads the expander, changes its lines and writes it back in one transaction.
#[derive(Clone, Copy)]
pub struct SensorModule {
    bus: I2cBus,
    revision: Revision,
}

impl SensorModule {
    /// Look for the module, and switch everything on it off. `None` when nothing answers.
    pub async fn probe(bus: I2cBus) -> Option<Self> {
        let found = bus.raw(|b| {
            let mut expander = Tca9534a::new(b, ADDR);
            // First a read, which changes nothing on another part.
            expander.read_config()?;
            expander.write_output(OFF)?;
            expander.write_config(LINK_IN)?;
            // P1 follows P0 where they are connected; where they are not, it floats.
            for level in [0, LINK_OUT, 0, LINK_OUT] {
                expander.write_output(OFF & !LINK_OUT | level)?;
                if (expander.read_input()? & LINK_IN != 0) != (level != 0) {
                    return Ok(Revision::R1_0);
                }
            }
            Ok::<_, BusError>(Revision::R1_1)
        });
        let module = Self {
            bus,
            revision: found.ok()?,
        };
        // (Revision 1.0's P1 becomes an output: a floating input draws current.)
        module.switch(0, false).await.ok().map(|()| module)
    }

    pub fn revision(&self) -> Revision {
        self.revision
    }

    /// Switch `lines` on or off.
    async fn switch(&self, lines: u8, on: bool) -> Result<(), BusError> {
        let switched = self.bus.raw(|b| {
            let mut expander = Tca9534a::new(b, ADDR);
            let out = expander.read_output()?;
            expander.write_output(if on { out & !lines } else { out | lines })?;
            // Every time: a module that was unplugged for a moment has forgotten it, its pull-ups would
            // stay off, and a flood detector without one reads as water.
            expander.write_config(match self.revision {
                Revision::R1_0 => 0,
                Revision::R1_1 => LINK_IN,
            })
        });
        self.bus.rest().await;
        switched
    }

    /// Whether what is on the terminal is open, seen with the module's 4.7 kΩ pull-up, which is on for
    /// [`FLOOD_LOOK`]. Not to be cancelled: the pull-up would stay on.
    pub async fn is_open(&self, line: &mut Line) -> Result<bool, BusError> {
        let pull_up = match line.terminal {
            Terminal::A => A_4K7,
            Terminal::B => B_4K7,
        };
        line.set(Moder::INPUT, Pupdr::FLOATING);
        let on = self.switch(pull_up, true).await;
        Timer::after(FLOOD_LOOK).await;
        let open = line.is_high();
        let off = self.switch(pull_up, false).await;
        line.rest();
        on.and(off).map(|()| open)
    }

    /// The supply of the 1-Wire devices, with the pull-up of their line.
    async fn supply(&self, on: bool) -> Result<(), BusError> {
        let supply = match self.revision {
            Revision::R1_0 => A_56R,
            Revision::R1_1 => VDD,
        };
        self.switch(supply | B_4K7, on).await
    }
}

// ---- contacts and pulses ---------------------------------------------------------------------------

/// The line of a terminal, at rest (no current, whatever is on it) until it is asked.
pub struct Line {
    input: ExtiInput<'static, Async>,
    terminal: Terminal,
}

impl Line {
    /// Take the two terminals, A and B.
    pub fn new(pins: SensorPins) -> [Self; 2] {
        let mut lines = [
            Self {
                input: ExtiInput::new(pins.a, pins.exti_a, Pull::None, Irqs),
                terminal: Terminal::A,
            },
            Self {
                input: ExtiInput::new(pins.b, pins.exti_b, Pull::None, Irqs),
                terminal: Terminal::B,
            },
        ];
        lines.iter_mut().for_each(Line::rest);
        lines
    }

    pub fn terminal(&self) -> Terminal {
        self.terminal
    }

    fn set(&mut self, mode: Moder, pull: Pupdr) {
        let pin = self.terminal.pin();
        critical_section::with(|_| {
            GPIOA.pupdr().modify(|w| w.set_pupdr(pin, pull));
            GPIOA.moder().modify(|w| w.set_moder(pin, mode));
        });
    }

    fn is_high(&self) -> bool {
        self.input.is_high()
    }

    /// Let go of the line, and stop counting on it.
    pub fn rest(&mut self) {
        critical_section::with(|cs| {
            EXTI.imr(0).modify(|w| w.set_line(self.terminal.pin(), false));
            COUNTING.borrow_ref_mut(cs)[self.terminal as usize] = None;
        });
        self.set(Moder::ANALOG, Pupdr::FLOATING);
    }

    /// Whether the line is open, seen with the MCU's pull-up, which is off again after that.
    async fn is_open(&mut self) -> bool {
        self.set(Moder::INPUT, Pupdr::PULL_UP);
        Timer::after(PULL_UP).await;
        let open = self.is_high();
        self.set(Moder::ANALOG, Pupdr::FLOATING);
        open
    }

    /// Wait until the contact is not any more what it `was` (open: `true`) and has been so for `debounce`;
    /// returns what it is. Not knowing what it was (`None`), what it is now. Cancel-safe.
    pub async fn contact(&mut self, was: Option<bool>, debounce: Duration) -> bool {
        match was {
            None => self.is_open().await,
            Some(true) => {
                self.set(Moder::INPUT, Pupdr::PULL_UP);
                Timer::after(PULL_UP).await;
                loop {
                    self.input.wait_for_low().await;
                    Timer::after(debounce).await;
                    if self.input.is_low() {
                        self.set(Moder::ANALOG, Pupdr::FLOATING);
                        return false;
                    }
                }
            }
            Some(false) => loop {
                if self.is_open().await {
                    Timer::after(debounce).await;
                    if self.is_open().await {
                        return true;
                    }
                }
                Timer::after(CLOSED_LOOK).await;
            },
        }
    }

    /// Count the line's pulses (it is closed for the length of each) from `from` on, until
    /// [`rest`](Self::rest): a pulse, and the line after it, have to hold for `debounce`. The count is
    /// [`pulses`]'s.
    pub async fn count(&mut self, from: u32, debounce: Duration) {
        self.set(Moder::INPUT, Pupdr::PULL_UP);
        Timer::after(PULL_UP).await;
        critical_section::with(|cs| {
            EDGE_HOOK.borrow(cs).set(Some(on_edge));
            COUNTING.borrow_ref_mut(cs)[self.terminal as usize] = Some(Counting {
                counter: Counter::new(from, self.is_high(), Instant::now().as_ticks()),
                debounce: debounce.as_ticks(),
            });
            // Both edges, from now on; who wakes up by them is the interrupt alone.
            self.input
                .poll_for_any_edge(&mut Context::from_waker(Waker::noop()));
        });
    }
}

struct Counting {
    counter: Counter,
    debounce: u64,
}

/// The terminals that count.
static COUNTING: Mutex<RefCell<[Option<Counting>; 2]>> = Mutex::new(RefCell::new([None, None]));

/// In the interrupt of the lines, after embassy's handler, which masked the lines that had an edge.
fn on_edge() {
    critical_section::with(|cs| {
        let mut counting = COUNTING.borrow_ref_mut(cs);
        for (terminal, counting) in Terminal::ALL.into_iter().zip(counting.iter_mut()) {
            if let Some(Counting { counter, debounce }) = counting
                && !EXTI.imr(0).read().line(terminal.pin())
            {
                // The line before its level: an edge after the level was read comes here again.
                EXTI.imr(0).modify(|w| w.set_line(terminal.pin(), true));
                let high = GPIOA.idr().read().idr(terminal.pin()) == Idr::HIGH;
                counter.edge(high, Instant::now().as_ticks(), *debounce);
            }
        }
    });
}

/// The pulses counted on `terminal`; `None` while it does not count.
pub fn pulses(terminal: Terminal) -> Option<u32> {
    critical_section::with(|cs| {
        let mut counting = COUNTING.borrow_ref_mut(cs);
        let Counting { counter, debounce } = counting[terminal as usize].as_mut()?;
        Some(counter.count(Instant::now().as_ticks(), *debounce))
    })
}

/// Go on counting on `terminal` from `count`, if it counts.
pub fn set_pulses(terminal: Terminal, count: u32) {
    critical_section::with(|cs| {
        if let Some(Counting { counter, debounce }) = &mut COUNTING.borrow_ref_mut(cs)[terminal as usize] {
            counter.set(count, Instant::now().as_ticks(), *debounce);
        }
    });
}

// ---- 1-Wire ------------------------------------------------------------------------------------------

/// How many DS18B20 thermometers a cable may have.
pub const PROBES: usize = 3;
/// Searches of the bus before one that a disturbance broke is given up.
const SEARCHES: usize = 3;

/// What is on terminal B's 1-Wire, and its supply. That stays on as long as something is there: a Soil
/// Sensor and thermometers that wait for the next measurement draw a few µA.
///
/// Terminal B's [`Line`] has to be at rest meanwhile, and on revision 1.0 terminal A's too, which is the
/// supply there.
pub struct Cable {
    /// The module, while it supplies the cable.
    module: Option<SensorModule>,
    pub soil: Option<Rom>,
    /// The thermometers by their places, which they keep ([`onewire::place`]): in the order of their numbers
    /// the first time.
    pub probes: [Option<Rom>; PROBES],
}

/// One measurement of everything on a [`Cable`]; [`Error::Absent`] where there is nothing.
pub struct Measured {
    pub soil: Result<soil::Reading, Error>,
    /// The temperatures of [`Cable::probes`], in hundredths of a degree Celsius.
    pub probes: [Result<i16, Error>; PROBES],
}

impl Cable {
    pub const fn new() -> Self {
        Self {
            module: None,
            soil: None,
            probes: [None; PROBES],
        }
    }

    /// Whether the cable is supplied: something was found on it.
    pub fn is_on(&self) -> bool {
        self.module.is_some()
    }

    /// Switch the supply on and see what is there; nothing, and the supply is off again. Takes about 0.8 s.
    pub async fn find(&mut self, module: SensorModule) {
        if module.supply(true).await.is_err() {
            return;
        }
        self.module = Some(module);
        Slots::claim();
        Timer::after_millis(soil::POWER_UP_MS.into()).await;
        if !self.search().await {
            self.off().await;
        }
    }

    /// See whether there is something new on a supplied cable. Returns whether there is anything at all.
    pub async fn search(&mut self) -> bool {
        for _ in 0..SEARCHES {
            match self.search_once().await {
                Ok(found) => return found,
                Err(e) => log::warn!(target: "sensor", "1-Wire search: {e}"),
            }
        }
        false
    }

    async fn search_once(&mut self) -> Result<bool, Error> {
        let wire = &mut Slots;
        let mut soil = None;
        let mut probes = heapless::Vec::<Rom, { PROBES + 1 }>::new();
        let mut search = Search::new();
        // (About 14 ms each, without a break.)
        while let Some(rom) = search.next(wire)? {
            match rom.family() {
                soil::FAMILY if soil.is_none() => {
                    soil::set_up(wire, &rom)?;
                    soil = Some(rom);
                }
                ds18b20::FAMILY if !probes.is_full() => {
                    ds18b20::set_up(wire, &rom)?;
                    let _ = probes.push(rom);
                }
                _ => log::warn!(target: "sensor", "1-Wire device {rom} not used"),
            }
            yield_now().await;
        }
        let found = soil.is_some() || !probes.is_empty();
        self.soil = soil.or(self.soil);
        if !onewire::place(&mut self.probes, &probes) {
            log::warn!(target: "sensor", "more than {PROBES} thermometers, the others are not used");
        }
        self.sleep();
        Ok(found)
    }

    /// Measure with everything at once: 0.8 s with a thermometer, 0.25 s with a Soil Sensor alone.
    pub async fn measure(&mut self) -> Measured {
        let wire = &mut Slots;
        let mut out = Measured {
            soil: Err(Error::Absent),
            probes: [Err(Error::Absent); PROBES],
        };
        let mut started = [Err(Error::Absent); PROBES];
        for (rom, started) in self.probes.iter().zip(&mut started) {
            if let Some(rom) = rom {
                *started = ds18b20::start(wire, rom);
                yield_now().await;
            }
        }
        let soil = self.soil.map(|rom| soil::start(wire, &rom).map(|()| rom));
        self.sleep();
        Timer::after_millis(match started.iter().any(Result::is_ok) {
            true => ds18b20::CONVERSION_MS.into(),
            false => soil::MEASURE_MS.into(),
        })
        .await;
        for ((rom, started), out) in self.probes.iter().zip(started).zip(&mut out.probes) {
            if let Some(rom) = rom {
                *out = started.and_then(|()| ds18b20::read(wire, rom));
                yield_now().await;
            }
        }
        if let Some(started) = soil {
            out.soil = started.and_then(|rom| soil::finish(wire, &rom));
        }
        self.sleep();
        out
    }

    /// The Soil Sensor's bridge to sleep: the last thing on the bus, whoever was talked to.
    fn sleep(&mut self) {
        if self.soil.is_some() {
            ds28e17::sleep(&mut Slots);
        }
    }

    /// Switch the supply off. The devices keep their places.
    pub async fn off(&mut self) {
        if let Some(module) = self.module.take() {
            Slots::rest();
            if module.supply(false).await.is_err() {
                log::warn!(target: "sensor", "1-Wire supply not switched off (I2C error)");
            }
        }
    }
}

impl Default for Cable {
    fn default() -> Self {
        Self::new()
    }
}

/// 1-Wire's time slots on terminal B, an open-drain output: a slot starts with the line pulled low, and who
/// lets it go first says what the bit is. The short part of each is a critical section of 62 µs at the
/// most; an interrupt between two slots only lengthens the pause, which may take as long as it likes.
struct Slots;

const B: usize = Terminal::B.pin();

impl Slots {
    /// Terminal B's pin as the bus's output, the line let go.
    fn claim() {
        Self::release();
        critical_section::with(|_| {
            GPIOA.pupdr().modify(|w| w.set_pupdr(B, Pupdr::FLOATING));
            GPIOA.otyper().modify(|w| w.set_ot(B, Ot::OPEN_DRAIN));
            GPIOA.moder().modify(|w| w.set_moder(B, Moder::OUTPUT));
        });
    }

    fn rest() {
        critical_section::with(|_| {
            GPIOA.moder().modify(|w| w.set_moder(B, Moder::ANALOG));
            GPIOA.otyper().modify(|w| w.set_ot(B, Ot::PUSH_PULL));
        });
    }

    #[inline(always)]
    fn low() {
        GPIOA.bsrr().write(|w| w.set_br(B, true));
    }

    #[inline(always)]
    fn release() {
        GPIOA.bsrr().write(|w| w.set_bs(B, true));
    }

    #[inline(always)]
    fn is_high() -> bool {
        GPIOA.idr().read().idr(B) == Idr::HIGH
    }
}

impl Wire for Slots {
    fn reset(&mut self) -> bool {
        // A line that does not come up by itself is shorted, or has no supply.
        let up = (0..100).any(|_| {
            delay_us(2);
            Self::is_high()
        });
        if !up {
            return false;
        }
        Self::low();
        delay_us(500); // 480 at the least
        let present = critical_section::with(|_| {
            Self::release();
            // A device waits for 15 to 60 µs, then pulls the line low for 60 to 240 µs.
            delay_us(62);
            (0..4).any(|_| {
                delay_us(3);
                !Self::is_high()
            })
        });
        delay_us(420); // the slot after the release takes 480 at the least
        present
    }

    fn write_bit(&mut self, bit: bool) {
        // A 1 is low for 1 to 15 µs, a 0 for 60 to 120 µs.
        if bit {
            critical_section::with(|_| {
                Self::low();
                delay_us(3);
                Self::release();
            });
            delay_us(62);
        } else {
            critical_section::with(|_| {
                Self::low();
                delay_us(62);
                Self::release();
            });
            delay_us(10);
        }
    }

    fn read_bit(&mut self) -> bool {
        // The bit is there until 15 µs after the slot began.
        let bit = critical_section::with(|_| {
            Self::low();
            delay_us(3);
            Self::release();
            delay_us(8);
            Self::is_high()
        });
        delay_us(55);
        bit
    }
}
