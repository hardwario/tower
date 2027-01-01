//! In place of `firmware/src/board.rs`: the resources the node runtime and the gateway take.

use embassy_executor::Spawner;
use embassy_stm32::exti::ExtiInput;
use embassy_stm32::flash::Flash;
use embassy_stm32::gpio::{Level, Output, Speed};
use embassy_stm32::i2c::{Error, I2c, Master};
use embassy_stm32::mode::{Async, Blocking};
use embassy_stm32::peripherals::{IWDG, PA15, PB3, PB4, PB5, PB7, PH1, SPI1};
use embassy_stm32::{Peri, bind_interrupts};
use embassy_time::Duration;
use embedded_hal::i2c::{ErrorType, I2c as I2cTrait, Operation};
use tower_sim::device;
use tower_sim::link::pins;

use crate::storage::{Nv, Storage};
use crate::tmp112::{self, Tmp112};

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

pub const ATSHA_WAKE_DELAY: Duration = Duration::from_millis(3);

pub fn atsha_fitted() -> bool {
    false
}

pub fn atsha_sleep_once<B: I2cTrait>(_bus: &mut B) -> bool {
    true
}

pub struct Board {
    pub spawner: Spawner,
    pub tmp112: Tmp112<GuardedI2c>,
    pub led: Peri<'static, PH1>,
    pub button: ExtiInput<'static, Async>,
    pub accel_int: ExtiInput<'static, Async>,
    pub kv: Nv,
    pub iwdg: Peri<'static, IWDG>,
    pub radio_sdn: Peri<'static, PB7>,
    pub radio_cs: Peri<'static, PA15>,
    pub radio_spi: Peri<'static, SPI1>,
    pub radio_sck: Peri<'static, PB3>,
    pub radio_mosi: Peri<'static, PB5>,
    pub radio_miso: Peri<'static, PB4>,
    pub radio_irq: ExtiInput<'static, Async>,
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
            tmp112: Tmp112::new(GuardedI2c::default(), tmp112::ADDR_VPLUS),
            led: Peri::take(),
            button: ExtiInput::on(pins::BUTTON),
            accel_int: ExtiInput::on(pins::ACCEL),
            kv: Nv::install(Storage::new(Flash::new_blocking(Peri::take()))),
            iwdg: Peri::take(),
            radio_sdn: Peri::take(),
            radio_cs: Peri::take(),
            radio_spi: Peri::take(),
            radio_sck: Peri::take(),
            radio_mosi: Peri::take(),
            radio_miso: Peri::take(),
            radio_irq: ExtiInput::on(pins::RADIO_IRQ),
        }
    }

    pub async fn boot_indicator(&mut self) {
        let mut led = Output::new(self.led.reborrow(), Level::Low, Speed::Low);
        embassy_time::Timer::after_millis(500).await;
        led.set_high();
        embassy_time::Timer::after_millis(2000).await;
        led.set_low();
        embassy_time::Timer::after_millis(500).await;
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

pub struct RandSource;

impl RandSource {
    pub fn as_str(self) -> &'static str {
        "TRNG"
    }
}

pub fn rand_source() -> RandSource {
    RandSource
}

pub fn rand_u32() -> u32 {
    (device::random() as u32).max(1)
}

pub fn trng_fill(out: &mut [u8]) -> bool {
    for chunk in out.chunks_mut(8) {
        chunk.copy_from_slice(&device::random().to_le_bytes()[..chunk.len()]);
    }
    true
}
