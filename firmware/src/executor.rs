//! The SDK's main loop: polls the tasks, and when none has work puts the MCU to sleep, in STOP
//! whenever no peripheral needs a clock. [`app!`](crate::app) runs every app on it.
//!
//! The SDK's own, together with its [`timebase`], in the place of embassy-stm32's executor and
//! low-power support (0.6.0), which get three things wrong on the STM32L0:
//!
//! - **A wake by a pin keeps its event.** After a STOP, embassy clears the RTC's line in `EXTI_PR`
//!   with a read-modify-write, and as the register's bits are cleared by writing ones, that clears
//!   every other pending line too: the edge that ended the STOP (the radio's nIRQ, the button, a
//!   motion) woke the MCU and was then forgotten, and the task waiting for it slept on.
//! - **A wake by a pin runs at full speed.** The MCU leaves STOP on MSI (2.1 MHz) and embassy
//!   restores the clocks only if `PWR_CSR.WUF` is set, which no EXTI line does (RM0367, PWR_CSR):
//!   everything ran 7.6 times slower until the next RTC wake, the time base included. With
//!   `RCC_CFGR.STOPWUCK` set the MCU leaves STOP on HSI16, this SDK's system clock, at once.
//! - **Every STOP is a deep one.** `PWR_CR.LPSDSR` (the low-power regulator) and `ULP` (VREFINT off)
//!   make the µA floor, and embassy's clock init after an RTC wake cleared both.
//!
//! `examples/stop_wake.rs` checks all of it on a board.

use core::marker::PhantomData;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use critical_section::CriticalSection;
use embassy_executor::{Spawner, raw};
use embassy_stm32::pac::pwr::vals::{Mode, Pdds};
use embassy_stm32::pac::rcc::vals::Stopwuck;
use embassy_stm32::pac::{EXTI, PWR, RCC, exti};

use crate::{power, timebase};

/// A task was woken since the last poll (set by [`__pender`]).
static WORK: AtomicBool = AtomicBool::new(false);

/// STOPs since the boot, see [`stops`].
static STOPS: AtomicU32 = AtomicU32::new(0);

/// What a waker calls: there is a task to poll.
#[unsafe(export_name = "__pender")]
fn __pender(_context: *mut ()) {
    WORK.store(true, Ordering::SeqCst);
}

/// How many times the MCU has gone to STOP since the boot. (That it was in one, its clock stopped, is
/// for `examples/stop_wake.rs` to show.)
pub fn stops() -> u32 {
    STOPS.load(Ordering::Relaxed)
}

/// The thread-mode executor; see the module's documentation.
pub struct Executor {
    inner: raw::Executor,
    not_send: PhantomData<*mut ()>,
}

impl Executor {
    /// A new executor (one per firmware).
    #[expect(
        clippy::new_without_default,
        reason = "made once, by the `embassy_executor::main` macro"
    )]
    pub fn new() -> Self {
        Self {
            inner: raw::Executor::new(core::ptr::null_mut()),
            not_send: PhantomData,
        }
    }

    /// Call `init` (it spawns the first task), then run the tasks for good.
    pub fn run(&'static mut self, init: impl FnOnce(Spawner)) -> ! {
        init(self.inner.spawner());
        loop {
            // SAFETY: called from this one place only, in thread mode, never re-entrantly.
            unsafe { self.inner.poll() };
            // With interrupts masked, a wake between the check and the WFI stays pending and ends
            // the WFI at once.
            critical_section::with(|cs| {
                if WORK.load(Ordering::SeqCst) {
                    WORK.store(false, Ordering::SeqCst);
                } else {
                    sleep(cs);
                }
            });
            // The interrupt that ended the sleep runs here.
        }
    }
}

/// Sleep until an interrupt: in STOP, unless a peripheral needs a clock or a timer is due soon.
fn sleep(cs: CriticalSection<'_>) {
    if !power::clock_needed(cs) && timebase::pause(cs) {
        stop();
        timebase::resume(cs);
    } else {
        cortex_m::asm::dsb();
        cortex_m::asm::wfi();
    }
}

/// STOP until an interrupt.
fn stop() {
    RCC.cfgr().modify(|w| w.set_stopwuck(Stopwuck::HSI));
    // Nothing may be pending at the entry (RM0367, "Stop mode entry"): not `WUF`, which the last wake by
    // the RTC set, and no EXTI line. A line nobody waits for is masked (embassy's driver masks it once
    // it fired), but its edges go on setting its bit. One that somebody waits for keeps it: its
    // interrupt ends the WFI below at once.
    let unmasked = EXTI.imr(0).read().0;
    let pending = EXTI.pr(0).read().0;
    EXTI.pr(0).write_value(exti::regs::Lines(pending & !unmasked)); // cleared by ones
    PWR.cr().modify(|w| {
        w.set_cwuf(true);
        w.set_pdds(Pdds::STOP_MODE);
        w.set_lpsdsr(Mode::LOW_POWER_MODE);
        // `ULP`: VREFINT off. `FWU` goes with it: the wake does not wait up to 3 ms for VREFINT,
        // which nothing here needs ([`trng_fill`](crate::board::trng_fill) waits for its own clock).
        // The rev 1.3 board keeps VREFINT: its HSI48 (USB) runs on it and is started after every
        // wake, and `EN_VREFINT` with ULP is not allowed in STOP (RM0367, SYSCFG_CFGR3).
        #[cfg(not(feature = "core-module-r1"))]
        {
            w.set_ulp(true);
            w.set_fwu(true);
        }
    });
    // SAFETY: the one place that uses the System Control Block's sleep bits.
    let mut scb = unsafe { cortex_m::Peripherals::steal() }.SCB;
    scb.set_sleepdeep();
    cortex_m::asm::dsb();
    cortex_m::asm::wfi();
    scb.clear_sleepdeep();
    // Never in a plain Sleep: the low-power regulator does not carry the 16 MHz clock (RM0367, PWR_CR).
    PWR.cr().modify(|w| w.set_lpsdsr(Mode::MAIN_MODE));
    // STOP turns HSI48 off.
    #[cfg(feature = "core-module-r1")]
    RCC.crrcr().modify(|w| w.set_hsi48on(true));
    STOPS.store(STOPS.load(Ordering::Relaxed).wrapping_add(1), Ordering::Relaxed);
}
