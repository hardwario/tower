//! In place of `firmware/src/board.rs`: the resources the node runtime and the gateway take.

use embassy_executor::Spawner;
use embassy_stm32::exti::ExtiInput;
use embassy_stm32::flash::Flash;
use embassy_stm32::i2c::{Error, I2c, Master};
use embassy_stm32::mode::{Async, Blocking};
use embassy_stm32::peripherals::{IWDG, PH1};
use embassy_stm32::{Peri, bind_interrupts};
use embedded_hal::i2c::{ErrorType, I2c as I2cTrait, Operation};
use tower_sim::device;
use tower_sim::link::pins;

use crate::i2c::I2cBus;
use crate::radio::RadioPins;
use crate::storage::{Nv, Storage};

bind_interrupts!(
    pub struct Irqs {}
);

type RawI2c = I2c<'static, Blocking, Master>;

/// The shared bus; the crypto chip the SDK's type puts back to sleep is not fitted.
#[derive(Default)]
pub struct GuardedI2c(RawI2c);

impl GuardedI2c {
    pub fn inner_mut(&mut self) -> &mut RawI2c {
        &mut self.0
    }
}

impl ErrorType for GuardedI2c {
    type Error = Error;
}

impl I2cTrait for GuardedI2c {
    fn transaction(&mut self, address: u8, operations: &mut [Operation<'_>]) -> Result<(), Error> {
        self.0.transaction(address, operations)
    }
}

pub fn i2c_recover() {}

pub struct Board {
    pub spawner: Spawner,
    pub led: Peri<'static, PH1>,
    pub button: ExtiInput<'static, Async>,
    pub accel_int: ExtiInput<'static, Async>,
    pub kv: Nv,
    pub iwdg: Peri<'static, IWDG>,
    pub i2c: I2cBus,
    pub radio: RadioPins,
}

impl Board {
    pub fn take(spawner: Spawner) -> Self {
        crate::console::install_logger(log::LevelFilter::Trace);
        let vbus = ExtiInput::on(pins::VBUS);
        let console = crate::console::manager(
            Peri::take(),
            Peri::take(),
            Peri::take(),
            Peri::take(),
            Peri::take(),
            vbus,
        );
        spawner.spawn(console.unwrap());
        Self {
            spawner,
            led: Peri::take(),
            button: ExtiInput::on(pins::BUTTON),
            accel_int: ExtiInput::on(pins::ACCEL),
            kv: Nv::install(Storage::new(Flash::new_blocking(Peri::take()))),
            iwdg: Peri::take(),
            i2c: I2cBus::share(GuardedI2c::default()),
            radio: RadioPins {
                spi: Peri::take(),
                sck: Peri::take(),
                mosi: Peri::take(),
                miso: Peri::take(),
                cs: Peri::take(),
                sdn: Peri::take(),
                irq: ExtiInput::on(pins::RADIO_IRQ),
            },
        }
    }
}

pub fn unique_id_words() -> [u32; 3] {
    device::uid()
}

pub fn unique_id() -> [u8; 12] {
    let mut out = [0; 12];
    for (to, word) in out.as_chunks_mut::<4>().0.iter_mut().zip(unique_id_words()) {
        to.copy_from_slice(&word.to_le_bytes());
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct UniqueId(pub [u32; 3]);

impl UniqueId {
    pub fn read() -> Self {
        Self(unique_id_words())
    }
}

impl core::fmt::Display for UniqueId {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let [a, b, c] = self.0;
        write!(f, "{a:08X}-{b:08X}-{c:08X}")
    }
}

pub fn unique_id32() -> u32 {
    tower_protocol::crc::crc32_ieee(&unique_id()).max(1)
}
