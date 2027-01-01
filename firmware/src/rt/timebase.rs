//! The time base: what embassy's `Instant` and `Timer` run on. TIM22 counts the 32.768 kHz LSE
//! crystal while the MCU is awake, and the RTC, on the same crystal, carries the time across a STOP,
//! in which every other clock stops.
//!
//! This is the SDK's own `embassy-time` driver, in the place of embassy-stm32's (0.6.0), which kept
//! the time across a STOP through the RTC's calendar as a date in floating point: 4 KB of flash in
//! every app, and a wake that lost the interrupt that caused it (see [`executor`](crate::rt::executor)).
//! It differs in two more ways:
//!
//! - **It runs on the crystal all the time** (±20 ppm). A timer on the 16 MHz HSI16 oscillator, the
//!   usual choice, is off by up to 1 %, differently on every board and with the temperature.
//! - **After a STOP the time is the RTC's again**, to its count (1 ms), however many STOPs there were:
//!   to add up what each one took would add up their errors, too.
//!
//! One tick is one period of the crystal (30.5 µs; the `tick-hz-32_768` feature of `embassy-time`).

use core::cell::{Cell, RefCell};
use core::task::Waker;

use critical_section::{CriticalSection, Mutex};
use embassy_stm32::interrupt;
use embassy_stm32::interrupt::InterruptExt;
use embassy_stm32::pac::rtc::vals::Wucksel;
use embassy_stm32::pac::timer::regs::Sr2ch;
use embassy_stm32::pac::{self, EXTI, RCC, exti};
use embassy_time_driver::{Driver, TICK_HZ, time_driver_impl};
use embassy_time_queue_utils::Queue;

use crate::rt::clock;

/// The counter.
const TIM: pac::timer::Tim2ch = pac::TIM22;
const RTC_REGS: pac::rtc::Rtc = pac::RTC;

const _: () = assert!(TICK_HZ == 32_768, "one tick is one period of the LSE crystal");

/// Ticks in one count of the RTC's sub-seconds.
const TICKS_PER_COUNT: u64 = TICK_HZ / clock::COUNTS_PER_SECOND;

/// A wait shorter than this is slept through awake (a plain WFI), in ticks: the RTC's count of the
/// STOP would be off by a good part of it.
const WORTH_A_STOP: u64 = 2 * TICKS_PER_COUNT;

/// The counter's range, in ticks (2 s).
const WRAP: u64 = 1 << 16;

/// TIM22's compare interrupt flag, in `SR`.
const CC1IF: u32 = 1 << 1;

/// The EXTI line of the RTC's wake-up timer (RM0367, "EXTI lines connections").
const RTC_WAKEUP_LINE: usize = 20;

struct Timebase {
    /// The time at which the counter was 0 last (its wrap counts once its interrupt has run).
    base: Mutex<Cell<u64>>,
    /// The RTC's count at time 0.
    origin: Mutex<Cell<u64>>,
    /// When the first timer is due (`u64::MAX`: there is none).
    alarm: Mutex<Cell<u64>>,
    queue: Mutex<RefCell<Queue>>,
}

time_driver_impl!(static TIMEBASE: Timebase = Timebase {
    base: Mutex::new(Cell::new(0)),
    origin: Mutex::new(Cell::new(0)),
    alarm: Mutex::new(Cell::new(u64::MAX)),
    queue: Mutex::new(RefCell::new(Queue::new())),
});

impl Driver for Timebase {
    fn now(&self) -> u64 {
        critical_section::with(|cs| self.read(cs))
    }

    fn schedule_wake(&self, at: u64, waker: &Waker) {
        critical_section::with(|cs| {
            if self.queue.borrow_ref_mut(cs).schedule_wake(at, waker) {
                self.rearm(cs);
            }
        });
    }
}

impl Timebase {
    fn read(&self, cs: CriticalSection<'_>) -> u64 {
        // The counter before the flag: a flag that comes with a counter near its end was raised
        // after the counter was read.
        let count = TIM.cnt().read().cnt();
        let wrapped = TIM.sr().read().uif() && count < (WRAP / 2) as u16;
        self.base.borrow(cs).get() + u64::from(count) + if wrapped { WRAP } else { 0 }
    }

    /// Wake what is due, and set the compare interrupt for what is next.
    fn rearm(&self, cs: CriticalSection<'_>) {
        let mut queue = self.queue.borrow_ref_mut(cs);
        loop {
            let now = self.read(cs);
            let next = queue.next_expiration(now);
            self.alarm.borrow(cs).set(next);
            // Further away than the counter reaches: its wrap comes here again.
            let in_reach = next - now < WRAP;
            if in_reach {
                TIM.ccr(0)
                    .write(|w| w.set_ccr(next.wrapping_sub(self.base.borrow(cs).get()) as u16));
                TIM.sr().write_value(Sr2ch(!CC1IF));
            }
            TIM.dier().modify(|w| w.set_ccie(0, in_reach));
            // The counter may have passed the value before it was set: then it is due now.
            if !in_reach || self.read(cs) < next {
                return;
            }
        }
    }
}

/// The wrap (every 2 s) or the first timer that is due.
#[interrupt]
fn TIM22() {
    critical_section::with(|cs| {
        let flags = TIM.sr().read();
        TIM.sr().write_value(Sr2ch(!flags.0)); // cleared by zeros, ones change nothing
        if flags.uif() {
            let base = TIMEBASE.base.borrow(cs);
            base.set(base.get() + WRAP);
        }
        TIMEBASE.rearm(cs);
    });
}

/// The RTC's wake-up timer ends a STOP, and [`resume`] clears it before its interrupt could run; this
/// is for one that is pending all the same.
#[interrupt]
fn RTC() {
    clear_wakeup_line();
}

fn clear_wakeup_line() {
    // Cleared by a one: a write of this line only. (A read-modify-write clears every other pending
    // line too, the edge that ended the STOP among them.)
    EXTI.pr(0).write_value(exti::regs::Lines(1 << RTC_WAKEUP_LINE));
}

/// Start the time base. Once, after the clocks (LSE, and the RTC on it) run.
pub(crate) fn init() {
    clock::init();
    // The RTC goes on through a reset, and so does its wake-up timer if the reset came in a STOP. Left
    // on, it would keep [`pause`] waiting for good to set it.
    wakeup_off();
    critical_section::with(|_| {
        EXTI.rtsr(0).modify(|w| w.set_line(RTC_WAKEUP_LINE, true));
        EXTI.imr(0).modify(|w| w.set_line(RTC_WAKEUP_LINE, true));

        RCC.apb2enr().modify(|w| w.set_tim22en(true));
        RCC.apb2rstr().modify(|w| w.set_tim22rst(true));
        RCC.apb2rstr().modify(|w| w.set_tim22rst(false));
    });
    // The crystal on the timer's external trigger input (RM0367, TIM22_OR, ETR_RMP), which clocks
    // the counter (external clock mode 2). The prescaler stays 1, the range the whole 16 bits.
    TIM.or().write_value(0b11);
    TIM.smcr().modify(|w| w.set_ece(true));
    TIM.dier().modify(|w| w.set_uie(true));
    critical_section::with(|cs| {
        TIMEBASE.origin.borrow(cs).set(clock::counts());
        TIM.cr1().modify(|w| w.set_cen(true));
    });
    // SAFETY: both handlers are above, and what they use is set up.
    unsafe {
        interrupt::RTC.enable();
        interrupt::TIM22.enable();
    }
}

/// Before a STOP: hand the time over to the RTC, and have its wake-up timer end the STOP when the
/// next timer is due. `false` if that is too soon for a STOP; else [`resume`] has to follow.
pub(crate) fn pause(cs: CriticalSection<'_>) -> bool {
    let alarm = TIMEBASE.alarm.borrow(cs).get();
    let left = alarm.saturating_sub(TIMEBASE.read(cs));
    if left < WORTH_A_STOP {
        return false;
    }
    TIM.cr1().modify(|w| w.set_cen(false));
    if alarm != u64::MAX {
        // Steps of 61 µs for up to 4 s, of 488 µs for up to 32 s. A wait that is longer still
        // wakes for the next piece.
        let (step, count) = match left / 2 {
            n if n <= WRAP => (Wucksel::DIV2, n),
            _ => (Wucksel::DIV16, (left / 16).min(WRAP)),
        };
        clock::rtc_write(|| {
            // Two crystal periods at the most after the last STOP switched it off.
            while !RTC_REGS.isr().read().wutwf() {}
            RTC_REGS.cr().modify(|w| w.set_wucksel(step));
            RTC_REGS.wutr().write(|w| w.set_wut((count - 1) as u16));
            RTC_REGS.cr().modify(|w| {
                w.set_wutie(true);
                w.set_wute(true);
            });
        });
    }
    true
}

/// The RTC's wake-up timer off, and what it raised cleared.
fn wakeup_off() {
    clock::rtc_write(|| {
        // `WUTWF` falls up to two crystal periods after the timer was switched on (RM0367, RTC_ISR). Off
        // before that, when a pin ended the STOP right away, it would still stand from before, and
        // [`pause`] would write a new time that the timer does not take.
        while RTC_REGS.cr().read().wute() && RTC_REGS.isr().read().wutwf() {}
        RTC_REGS.cr().modify(|w| {
            w.set_wutie(false);
            w.set_wute(false);
        });
        RTC_REGS.isr().modify(|w| w.set_wutf(false));
    });
    clear_wakeup_line();
    interrupt::RTC.unpend();
}

/// After the STOP: the wake-up timer off, the time taken from the RTC, and the timers that came due
/// woken.
pub(crate) fn resume(cs: CriticalSection<'_>) {
    wakeup_off();
    let (now, base) = (TIMEBASE.read(cs), TIMEBASE.base.borrow(cs));
    let crystal = clock::counts().saturating_sub(TIMEBASE.origin.borrow(cs).get()) * TICKS_PER_COUNT;
    // The counter stood still, so it is behind, unless a pin ended the STOP within a count: time never
    // goes back.
    let asleep = crystal.saturating_sub(now);
    base.set(base.get() + asleep);
    #[cfg(all(feature = "bench-unplug", not(feature = "core-module-r1")))]
    crate::rt::power::slept(asleep as u32);
    TIM.cr1().modify(|w| w.set_cen(true));
    TIMEBASE.rearm(cs);
}
