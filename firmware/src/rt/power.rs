//! USB-presence-gated low power.
//!
//! The SDK's rule: **USB present → full console live** (UART + shell), **USB absent →
//! console torn down so the MCU can STOP** (µA-level idle). On the STM32L0 an *enabled*
//! USART holds STOP off (its clock would stop), so the console cannot simply be left running;
//! it must be dropped when unplugged for the executor to reach STOP.
//!
//! This is implemented **dynamically** by [`console::manager`](crate::console::manager),
//! which owns the console UART + the `VBUS_SENSE` (PA12) `ExtiInput`: while VBUS is
//! high it builds the DMA-backed `Uart` (TX on DMA1_CH4, RX ring on DMA1_CH5) and runs the
//! writer + RX router; on unplug it drops the UART (its clock goes off, and STOP is possible) and
//! waits for USB on the PA12 EXTI edge. EXTI line 12 works in STOP and brings the console up the
//! instant VBUS rises (no reset); a look every 3 s is the fallback for an edge that was missed. There
//! is no separate power task; the gating lives entirely in the console manager, spawned by
//! [`board::Board::take`](crate::board::Board::take).
//!
//! **The rev 1.3 board** (feature `core-module-r1`) keeps the same rule with a different link and
//! a different detector: its console is a USB CDC-ACM port on the STM32's own USB, and with no
//! VBUS line to the MCU the manager finds a host with a ~1.5 µs pulse of the USB D+ pull-up every
//! 3 s while the USB peripheral is off (an RTC wake from STOP). The USB clock holds STOP off only
//! while a host is attached; see `console::usb` for the probe and its limits.
//!
//! **The sleep itself** is the main loop's ([`executor`](crate::rt::executor)): STOP on the low-power
//! regulator (and with VREFINT off, on the r2 board), and a wake by any pin that keeps its event and
//! runs at full speed. It asks here whether a clock is needed (`clock_needed`).
//! A cabled board never gets there, so a bench of cabled boards does not test it;
//! `bench/stop_wake.rs` does, with the cable in.

use core::cell::Cell;

use critical_section::{CriticalSection, Mutex};
use embassy_stm32::pac::RCC;

/// How many [`Awake`] there are.
static AWAKE: Mutex<Cell<u8>> = Mutex::new(Cell::new(0));

/// Keeps the MCU out of STOP while it lives (it still sleeps between interrupts, its clocks on).
/// For a wait whose end a clock brings and [`clock_needed`] cannot see: a DMA transfer over SPI or I2C.
pub struct Awake(());

impl Awake {
    #[expect(
        clippy::new_without_default,
        reason = "it does something, a default should not"
    )]
    pub fn new() -> Self {
        critical_section::with(|cs| AWAKE.borrow(cs).set(AWAKE.borrow(cs).get() + 1));
        Self(())
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        critical_section::with(|cs| AWAKE.borrow(cs).set(AWAKE.borrow(cs).get() - 1));
    }
}

/// Whether something is at work that a STOP would stop: a peripheral that does its work on a clock, for
/// as long as it is enabled (a driver of an app's own is served by this, too), or an [`Awake`]. Not
/// asked: what may stay enabled for good, the SPI and I2C buses, the AES and the CRC unit, whose data
/// the CPU moves (an [`Awake`] is for a DMA that does), and TIM22, the time base, which knows about
/// STOP.
pub(crate) fn clock_needed(cs: CriticalSection<'_>) -> bool {
    let (a, b) = (RCC.apb1enr().read(), RCC.apb2enr().read());
    AWAKE.borrow(cs).get() != 0
        || b.usart1en() // the console, while it is up
        || a.usben() // the rev 1.3 board's, in a session
        || a.tim2en() // the LED strip, for as long as its driver lives
        || a.tim3en()
        || a.tim6en()
        || a.tim7en()
        || b.tim21en()
        || a.usart2en()
        || a.usart4en()
        || a.usart5en()
        || a.lpuart1en()
        || a.lptim1en()
        || RCC.ahbenr().read().rngen()
        || a.dacen()
        || b.adcen()
}

#[cfg(all(feature = "bench-unplug", not(feature = "core-module-r1")))]
pub use bench::unplug;
#[cfg(all(feature = "bench-unplug", not(feature = "core-module-r1")))]
pub(crate) use bench::{replug_when_due, slept};

/// The bench's cable puller (feature `bench-unplug`).
#[cfg(all(feature = "bench-unplug", not(feature = "core-module-r1")))]
mod bench {
    use core::sync::atomic::{AtomicU32, Ordering};

    use embassy_stm32::pac::GPIOA;
    use embassy_stm32::pac::gpio::vals::Moder;
    use embassy_time::Instant;

    /// `VBUS_SENSE`, PA12.
    const VBUS_SENSE: usize = 12;

    /// The uptime, in seconds, at which the cable is back (0: it is in).
    static BACK_AT: AtomicU32 = AtomicU32::new(0);
    /// When the cable went out: the STOPs so far, and how far the crystal's clock is ahead of the
    /// time base, in milliseconds (modulo 2^32).
    static STOPS: AtomicU32 = AtomicU32::new(0);
    static AHEAD: AtomicU32 = AtomicU32::new(0);
    static OUT_AT: AtomicU32 = AtomicU32::new(0);
    /// The time spent in STOP since then, in ticks.
    static ASLEEP: AtomicU32 = AtomicU32::new(0);

    /// `ticks` more were spent in STOP.
    pub(crate) fn slept(ticks: u32) {
        ASLEEP.store(
            ASLEEP.load(Ordering::Relaxed).wrapping_add(ticks),
            Ordering::Relaxed,
        );
    }

    fn ahead() -> u32 {
        (crate::rt::clock::now_ms() as u32).wrapping_sub(Instant::now().as_millis() as u32)
    }

    fn uptime() -> u32 {
        Instant::now().as_secs() as u32
    }

    /// Behave as if the USB cable were out for `secs` seconds: as an analog pin `VBUS_SENSE` reads
    /// low, so the console goes down and the board sleeps in STOP like on batteries.
    pub fn unplug(secs: u32) {
        BACK_AT.store(uptime() + secs.max(1), Ordering::Relaxed);
        STOPS.store(crate::rt::executor::stops(), Ordering::Relaxed);
        AHEAD.store(ahead(), Ordering::Relaxed);
        OUT_AT.store(Instant::now().as_ticks() as u32, Ordering::Relaxed);
        ASLEEP.store(0, Ordering::Relaxed);
        GPIOA.moder().modify(|w| w.set_moder(VBUS_SENSE, Moder::ANALOG));
    }

    /// Called on every poll of the unplugged console manager.
    pub(crate) fn replug_when_due() {
        let back_at = BACK_AT.load(Ordering::Relaxed);
        if back_at != 0 && uptime() >= back_at {
            BACK_AT.store(0, Ordering::Relaxed);
            GPIOA.moder().modify(|w| w.set_moder(VBUS_SENSE, Moder::INPUT));
            let out = (Instant::now().as_ticks() as u32).wrapping_sub(OUT_AT.load(Ordering::Relaxed));
            let awake = out.wrapping_sub(ASLEEP.load(Ordering::Relaxed));
            log::info!(
                target: "power",
                "plugged in again: awake for {} ms of {} s, {} STOPs, the time base is {} ms off the crystal",
                u64::from(awake) * 1000 / embassy_time::TICK_HZ,
                u64::from(out) / embassy_time::TICK_HZ,
                crate::rt::executor::stops().wrapping_sub(STOPS.load(Ordering::Relaxed)),
                ahead().wrapping_sub(AHEAD.load(Ordering::Relaxed)).cast_signed()
            );
        }
    }
}
