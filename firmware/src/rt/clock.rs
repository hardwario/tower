//! Crystal time: milliseconds since long before the boot, for schedules two devices share.
//!
//! The RTC calendar, on the 32.768 kHz LSE crystal (±20 ppm at 25 °C), which runs in STOP and through
//! a warm reset. The time base ([`timebase`](crate::rt::timebase), embassy's `Instant`) counts the same
//! crystal and takes the time of a STOP from here; what this one has on top is that it is one
//! counter, read as it stands: the US 915 hop schedule, which a sleeping node predicts minutes
//! ahead, is anchored in it. Its resolution is the RTC's sub-second counter, 1024 Hz: about 1 ms.

use core::cell::Cell;

use critical_section::Mutex;
use embassy_stm32::pac::RTC;
use embassy_stm32::pac::rtc::vals::Fmt;

/// The rate of [`counts`]. The RTC divides the crystal's 32,768 Hz by [`ASYNC`] to this (the ripple
/// counter's part, the cheaper one: a smaller one costs a little STOP current), then by this to 1 Hz.
pub(crate) const COUNTS_PER_SECOND: u64 = 1024;
const ASYNC: u64 = 32_768 / COUNTS_PER_SECOND;

/// The latest reading, so time never runs backwards (the calendar is never set after boot, but a
/// torn read across a midnight rollover must not move an anchor back a day).
static LAST_MS: Mutex<Cell<u64>> = Mutex::new(Cell::new(0));

/// Set the RTC's prescalers, and have the calendar read straight from its counters (`BYPSHAD`), so it
/// is current right after a STOP. The calendar runs on from where it was.
pub(crate) fn init() {
    rtc_write(|| {
        RTC.isr().modify(|w| w.set_init(true));
        while !RTC.isr().read().initf() {}
        RTC.cr().modify(|w| {
            w.set_bypshad(true);
            w.set_fmt(Fmt::TWENTY_FOUR_HOUR);
        });
        // Two writes, the synchronous one first (RM0367, "Calendar initialization and configuration").
        RTC.prer()
            .modify(|w| w.set_prediv_s((COUNTS_PER_SECOND - 1) as u16));
        RTC.prer().modify(|w| w.set_prediv_a((ASYNC - 1) as u8));
        RTC.isr().modify(|w| w.set_init(false));
    });
    // Its counters run again four crystal periods later, and are not to be read before (the same place).
    delay_us(5 * 1_000_000 / 32_768);
}

/// Write RTC registers, which are write-protected otherwise.
pub(crate) fn rtc_write(write: impl FnOnce()) {
    // The key (RM0367, RTC_WPR); any other value locks them again.
    RTC.wpr().write(|w| w.set_key(0xCA));
    RTC.wpr().write(|w| w.set_key(0x53));
    write();
    RTC.wpr().write(|w| w.set_key(0xFF));
}

/// The crystal's time in counts of [`COUNTS_PER_SECOND`], since the RTC calendar's origin.
pub(crate) fn counts() -> u64 {
    // Read without the shadow registers: a boundary between the reads shows as a changed sub-second
    // count, and the read is repeated.
    let mut ss = RTC.ssr().read().ss();
    let mut at = 0;
    for _ in 0..5 {
        let tr = RTC.tr().read();
        let dr = RTC.dr().read();
        let ss_after = RTC.ssr().read().ss();
        let bcd = |tens: u8, units: u8| u32::from(tens) * 10 + u32::from(units);
        let days = days_since_2000(
            bcd(dr.yt(), dr.yu()),
            bcd(dr.mt() as u8, dr.mu()),
            bcd(dr.dt(), dr.du()),
        );
        // (32 bits last until 2136, the calendar until 2099.)
        let secs =
            ((days * 24 + bcd(tr.ht(), tr.hu())) * 60 + bcd(tr.mnt(), tr.mnu())) * 60 + bcd(tr.st(), tr.su());
        // The sub-second counter counts down.
        let sub = (COUNTS_PER_SECOND - 1).saturating_sub(u64::from(ss));
        at = u64::from(secs) * COUNTS_PER_SECOND + sub;
        if ss == ss_after {
            break;
        }
        ss = ss_after;
    }
    at
}

/// Milliseconds on the crystal since the RTC calendar's origin, about 1 ms apart. Monotonic.
#[must_use]
pub fn now_ms() -> u64 {
    let ms = counts() * 1000 / COUNTS_PER_SECOND;
    critical_section::with(|cs| {
        let last = LAST_MS.borrow(cs);
        let t = ms.max(last.get());
        last.set(t);
        t
    })
}

/// Days from 2000-01-01 to `year` (00..=99 = 2000..=2099) / `month` (1..=12) / `day` (1..=31).
fn days_since_2000(year: u32, month: u32, day: u32) -> u32 {
    const CUM: [u16; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    let leap_days_before = year.div_ceil(4); // 2000 is a leap year, and every 4th after it
    let leap_this = year.is_multiple_of(4) && month > 2;
    let before = u32::from(CUM[(month.clamp(1, 12) - 1) as usize]);
    year * 365 + leap_days_before + before + u32::from(leap_this) + day.max(1) - 1
}

/// Busy-wait at least `us` microseconds, for the timings below embassy's 30 µs tick (chip-select
/// setup and hold times, bit-banged interfaces). Interrupts only lengthen it.
///
/// SYSCLK is HSI16 (16 MHz, see `board::init`), and `cortex_m::asm::delay(n)` runs `1 + n / 2`
/// iterations of a `subs` + taken `bne` loop. On the Core Module an iteration takes **6 cycles**,
/// twice the Cortex-M0+ textbook figure, with the flash at zero wait states and the prefetch on
/// (measured 2026-11-08 with SysTick: `delay(533)` = 1606 cycles, 100.4 µs), so `delay(n)` lasts
/// 3n cycles. Code that passes `asm::delay` a cycle count gets three times that.
#[inline(always)]
pub fn delay_us(us: u32) {
    cortex_m::asm::delay(us * 16 / 3);
}
