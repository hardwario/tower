//! What the firmware uses of `embassy_stm32` and `cortex_m`, under the same names and with the same
//! signatures, over the simulated board. Only what the simulated files need is here.

use std::marker::PhantomData;

/// Exclusive ownership of a peripheral, as `embassy_stm32::Peri`.
pub struct Peri<'a, T>(PhantomData<(&'a mut (), T)>);

impl<T> Peri<'static, T> {
    pub fn take() -> Self {
        Self(PhantomData)
    }
}

impl<T> Peri<'_, T> {
    pub fn reborrow(&mut self) -> Peri<'_, T> {
        Peri(PhantomData)
    }
}

pub mod peripherals {
    use super::Peri;

    macro_rules! peripherals {
        ($($name:ident)*) => {$(
            #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
            pub struct $name;
            impl $name {
                /// # Safety
                /// None: there is nothing behind it. (The HAL's is unsafe.)
                #[must_use]
                pub unsafe fn steal() -> Peri<'static, $name> {
                    Peri::take()
                }
            }
        )*};
    }

    peripherals!(PA9 PA10 PA15 PB3 PB4 PB5 PB7 PH1 SPI1 USART1 IWDG DMA1_CH4 DMA1_CH5 DMA1_CH6 DMA1_CH7);

    /// An output pin.
    pub trait Pin {
        /// Its level was set.
        fn set(_high: bool) {}
    }
    impl Pin for PH1 {}
    impl Pin for PB7 {
        fn set(high: bool) {
            crate::device::shutdown(high);
        }
    }
}

pub mod mode {
    pub struct Async;
    pub struct Blocking;
}

pub mod gpio {
    use std::marker::PhantomData;

    use super::Peri;
    use super::peripherals::Pin;

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum Level {
        Low,
        High,
    }

    #[derive(Clone, Copy)]
    pub enum Speed {
        Low,
        VeryHigh,
    }

    pub struct Output<'d> {
        set: fn(bool),
        _pin: PhantomData<&'d mut ()>,
    }

    impl<'d> Output<'d> {
        pub fn new<T: Pin>(_pin: Peri<'d, T>, level: Level, _speed: Speed) -> Self {
            T::set(level == Level::High);
            Self {
                set: T::set,
                _pin: PhantomData,
            }
        }

        pub fn set_high(&mut self) {
            (self.set)(true);
        }

        pub fn set_low(&mut self) {
            (self.set)(false);
        }
    }

    /// An input that is polled: the button's other way (`button::init_polled`).
    pub struct Input<'d>(PhantomData<&'d mut ()>);

    impl Input<'_> {
        #[must_use]
        pub fn is_high(&self) -> bool {
            false
        }
    }
}

pub mod exti {
    use std::future::poll_fn;
    use std::marker::PhantomData;
    use std::task::Poll;

    use crate::device;

    /// An input line with an interrupt: one of [`pins`](crate::link::pins).
    pub struct ExtiInput<'d, M> {
        pin: u8,
        _mode: PhantomData<(&'d mut (), M)>,
    }

    impl<M> ExtiInput<'_, M> {
        pub fn on(pin: u8) -> Self {
            Self {
                pin,
                _mode: PhantomData,
            }
        }

        #[must_use]
        pub fn is_high(&self) -> bool {
            device::pin(self.pin)
        }

        #[must_use]
        pub fn is_low(&self) -> bool {
            !self.is_high()
        }

        pub async fn wait_for_high(&mut self) {
            self.wait_for(true).await;
        }

        pub async fn wait_for_low(&mut self) {
            self.wait_for(false).await;
        }

        async fn wait_for(&mut self, level: bool) {
            poll_fn(|cx| {
                if self.is_high() == level {
                    Poll::Ready(())
                } else {
                    device::wait_pin(self.pin, cx.waker());
                    Poll::Pending
                }
            })
            .await;
        }
    }
}

pub mod flash {
    use std::marker::PhantomData;

    use super::Peri;
    use crate::device;

    pub use super::mode::Blocking;

    pub const EEPROM_SIZE: usize = 6144;

    #[derive(Debug, Copy, Clone, PartialEq, Eq)]
    pub enum Error {
        Size,
        Unaligned,
    }

    pub struct FLASH;

    pub struct Flash<'d, M>(PhantomData<(&'d mut (), M)>);

    impl<'d> Flash<'d, Blocking> {
        pub fn new_blocking(_flash: Peri<'d, FLASH>) -> Self {
            Self(PhantomData)
        }

        pub fn eeprom_read_slice(&self, offset: u32, out: &mut [u8]) -> Result<(), Error> {
            let offset = offset as usize;
            if offset + out.len() > EEPROM_SIZE {
                return Err(Error::Size);
            }
            device::eeprom_read(offset, out);
            Ok(())
        }

        /// Whole words only: the store writes nothing else (`tower_kv`, "Whole words only").
        pub fn eeprom_write_slice(&mut self, offset: u32, data: &[u8]) -> Result<(), Error> {
            let offset = offset as usize;
            if offset + data.len() > EEPROM_SIZE {
                return Err(Error::Size);
            }
            let (words, rest) = data.as_chunks::<4>();
            if !offset.is_multiple_of(4) || !rest.is_empty() {
                return Err(Error::Unaligned);
            }
            for (i, word) in words.iter().enumerate() {
                device::eeprom_program(offset + 4 * i, *word);
            }
            Ok(())
        }
    }
}

pub mod spi {
    /// The bus does not fail.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Error {}
}

/// The I²C bus with one device on it, the Core Module's thermometer, at 22.5 °C.
pub mod i2c {
    use std::marker::PhantomData;

    use embedded_hal::i2c::{ErrorKind, ErrorType, I2c as I2cTrait, NoAcknowledgeSource, Operation};

    /// The TMP112's address (`tower::tmp112::ADDR_VPLUS`).
    const THERMOMETER: u8 = 0x49;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Error {
        Nack,
    }

    impl embedded_hal::i2c::Error for Error {
        fn kind(&self) -> ErrorKind {
            ErrorKind::NoAcknowledge(NoAcknowledgeSource::Unknown)
        }
    }

    pub struct Master;

    pub struct I2c<'d, M, R> {
        register: u8,
        _mode: PhantomData<(&'d mut (), M, R)>,
    }

    impl<M, R> Default for I2c<'_, M, R> {
        fn default() -> Self {
            Self {
                register: 0,
                _mode: PhantomData,
            }
        }
    }

    impl<M, R> ErrorType for I2c<'_, M, R> {
        type Error = Error;
    }

    impl<M, R> I2cTrait for I2c<'_, M, R> {
        fn transaction(&mut self, address: u8, operations: &mut [Operation<'_>]) -> Result<(), Error> {
            for operation in operations {
                crate::device::advance(100);
                if address != THERMOMETER {
                    return Err(Error::Nack);
                }
                match operation {
                    Operation::Write(bytes) => self.register = bytes.first().copied().unwrap_or(0),
                    Operation::Read(out) => {
                        // The temperature, or the configuration: a conversion is done.
                        let value: [u8; 2] = if self.register == 0 {
                            [0x16, 0x80]
                        } else {
                            [0xE1, 0x80]
                        };
                        for (to, from) in out.iter_mut().zip(value) {
                            *to = from;
                        }
                    }
                }
            }
            Ok(())
        }
    }
}

pub mod dma {
    pub struct InterruptHandler<T>(std::marker::PhantomData<T>);
}

/// The console's UART at 115200 baud.
pub mod usart {
    use std::future::poll_fn;
    use std::marker::PhantomData;
    use std::task::Poll;

    use embassy_time::{Duration, Timer};

    use super::Peri;
    use super::mode::Async;
    use super::peripherals::{DMA1_CH4, DMA1_CH5, PA9, PA10, USART1};
    use crate::device;

    pub struct InterruptHandler<T>(PhantomData<T>);

    #[derive(Default)]
    pub struct Config;

    #[derive(Debug)]
    pub struct Error;

    pub struct Uart<'d, M>(PhantomData<(&'d mut (), M)>);
    pub struct UartTx<'d, M>(PhantomData<(&'d mut (), M)>);
    pub struct UartRx<'d, M>(PhantomData<(&'d mut (), M)>);
    pub struct RingBufferedUartRx<'d>(PhantomData<&'d mut ()>);

    /// Of `len` bytes, ten bits each.
    fn wire_time(len: usize) -> Duration {
        Duration::from_micros(len as u64 * 10_000_000 / 115_200)
    }

    impl<'d> Uart<'d, Async> {
        pub fn new<I>(
            _uart: Peri<'d, USART1>,
            _rx: Peri<'d, PA10>,
            _tx: Peri<'d, PA9>,
            _tx_dma: Peri<'d, DMA1_CH4>,
            _rx_dma: Peri<'d, DMA1_CH5>,
            _irqs: I,
            _config: Config,
        ) -> Result<Self, Error> {
            Ok(Self(PhantomData))
        }

        #[must_use]
        pub fn split(self) -> (UartTx<'d, Async>, UartRx<'d, Async>) {
            (UartTx(PhantomData), UartRx(PhantomData))
        }
    }

    impl<'d> UartRx<'d, Async> {
        #[must_use]
        pub fn into_ring_buffered(self, _buffer: &'d mut [u8]) -> RingBufferedUartRx<'d> {
            RingBufferedUartRx(PhantomData)
        }
    }

    impl UartTx<'_, Async> {
        pub async fn write(&mut self, bytes: &[u8]) -> Result<(), Error> {
            device::console_write(bytes);
            Timer::after(wire_time(bytes.len())).await;
            Ok(())
        }

        pub async fn flush(&mut self) -> Result<(), Error> {
            Ok(())
        }
    }

    impl RingBufferedUartRx<'_> {
        pub async fn read(&mut self, out: &mut [u8]) -> Result<usize, Error> {
            poll_fn(|cx| match device::console_read(out, cx.waker()) {
                0 => Poll::Pending,
                n => Poll::Ready(Ok(n)),
            })
            .await
        }
    }
}

pub mod wdg {
    use std::marker::PhantomData;

    use super::Peri;
    use crate::device;

    pub struct IndependentWatchdog<'d, T> {
        timeout: u64,
        _peri: PhantomData<(&'d mut (), T)>,
    }

    impl<'d, T> IndependentWatchdog<'d, T> {
        pub fn new(_peri: Peri<'d, T>, timeout_us: u32) -> Self {
            Self {
                // The clock it runs on may be fast: `firmware/src/watchdog.rs`, "The LSI spreads it".
                timeout: u64::from(timeout_us) * 32 / 56,
                _peri: PhantomData,
            }
        }

        pub fn unleash(&mut self) {
            device::watchdog(Some(self.timeout));
        }

        pub fn pet(&mut self) {
            device::watchdog(None);
        }
    }
}

/// The two registers the simulated files write themselves.
pub mod pac {
    /// The EEPROM's status: no errors.
    pub struct Flash;
    pub const FLASH: Flash = Flash;

    impl Flash {
        #[must_use]
        pub fn sr(&self) -> Sr {
            Sr(0)
        }
    }

    pub struct Sr(pub u32);

    impl Sr {
        pub fn modify(&self, _f: impl FnOnce(&mut Sr)) {}

        #[must_use]
        pub fn read(&self) -> Sr {
            Sr(0)
        }
    }

    pub struct Iwdg;
    pub const IWDG: Iwdg = Iwdg;

    impl Iwdg {
        #[must_use]
        pub fn kr(&self) -> Kr {
            Kr
        }
    }

    pub struct Kr;

    impl Kr {
        pub fn write(&self, f: impl FnOnce(&mut KrWrite)) {
            f(&mut KrWrite);
        }
    }

    pub struct KrWrite;

    impl KrWrite {
        pub fn set_key(&mut self, _key: iwdg::vals::Key) {
            crate::device::watchdog(None);
        }
    }

    pub mod iwdg {
        pub mod vals {
            pub enum Key {
                RESET,
            }
        }
    }
}

/// Of `cortex_m`.
pub mod peripheral {
    #[allow(clippy::upper_case_acronyms)]
    pub struct SCB;

    impl SCB {
        pub fn sys_reset() -> ! {
            crate::device::reset()
        }
    }
}

/// `embassy_stm32::bind_interrupts!`: only the type.
#[macro_export]
macro_rules! bind_interrupts {
    ($(#[$meta:meta])* $vis:vis struct $name:ident { $($binding:tt)* }) => {
        $(#[$meta])*
        $vis struct $name;
    };
}

/// `cortex_m::singleton!`: a value in a static, once.
#[macro_export]
macro_rules! singleton {
    (: $ty:ty = $value:expr) => {{
        static TAKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if TAKEN.swap(true, std::sync::atomic::Ordering::Relaxed) {
            None
        } else {
            let place: &'static mut $ty = Box::leak(Box::new($value));
            Some(place)
        }
    }};
}
