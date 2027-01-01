//! stop_wake: does the board wake from STOP properly, whatever woke it? (docs/firmware/sdk.md)
//!
//!   just run example stop_wake     # Core Module r2, the USB cable stays in
//!
//! With a cable in, the console's UART keeps the MCU out of STOP, so a bench of cabled boards never
//! sees what a node on batteries does. This one pulls the cable in software: it turns the
//! `VBUS_SENSE` pin (PA12) into an analog one, which reads low, and the console goes down exactly as
//! it does on an unplug. For a second the board then sleeps in STOP and is woken in turns by the
//! timer (the RTC) and by the radio (its interrupt line, EXTI), and after each wake it notes what
//! runs: the system clock, the regulator, and how long a fixed piece of work takes on the crystal.
//! Then the pin is given back, the console returns, and the notes are logged with a verdict.
//!
//! It fails if the board was not in STOP (the SysTick counts the CPU's clock, which goes on in a mere
//! Sleep and stands still in STOP), if a wake leaves it on another clock than HSI16, or if the edge
//! that ended the STOP is lost: the radio's transmit then never reports its end and times out. The
//! last two happened with embassy's executor; `tower::executor` says why. And the time base must
//! agree with the crystal's own count: it is on the same crystal, awake and in STOP.

#![no_std]
#![no_main]

use log::error;
#[cfg(feature = "core-module-r1")]
use tower::{app, board::Board};
#[cfg(not(feature = "core-module-r1"))]
use {
    cortex_m::peripheral::{SYST, syst::SystClkSource},
    embassy_stm32::pac::gpio::vals::Moder,
    embassy_stm32::pac::pwr::vals::Mode,
    embassy_stm32::pac::rcc::vals::Sw,
    embassy_stm32::pac::{GPIOA, PWR, RCC},
    embassy_time::{Duration, Instant, Timer},
    log::info,
    tower::radio::{RfConfig, Spirit1, config},
    tower::{app, board::Board, clock, executor},
};

#[cfg(not(feature = "core-module-r1"))]
const ROUNDS: usize = 5;

/// One wake: what ran right after it.
#[cfg(not(feature = "core-module-r1"))]
#[derive(Clone, Copy, Default)]
struct Note {
    /// How long the board waited for the wake, on the crystal.
    waited_ms: u32,
    /// Of that, how long the CPU's clock ran.
    clocked_ms: u32,
    /// The wait ended with what it waited for, not with a timeout.
    came: bool,
    hsi16: bool,
    low_power_regulator: bool,
    work_ms: u32,
}

/// A wait, measured by the crystal and by the CPU's clock.
#[cfg(not(feature = "core-module-r1"))]
struct Wait {
    began_ms: u64,
    count: u32,
}

#[cfg(not(feature = "core-module-r1"))]
impl Wait {
    fn begin() -> Self {
        Wait {
            began_ms: clock::now_ms(),
            count: SYST::get_current(),
        }
    }

    fn over(self) -> (u32, u32) {
        let cycles = self.count.wrapping_sub(SYST::get_current()) & 0x00FF_FFFF; // it counts down
        ((clock::now_ms() - self.began_ms) as u32, cycles / 16_000)
    }
}

#[cfg(not(feature = "core-module-r1"))]
impl Note {
    fn take(wait: Wait, came: bool) -> Self {
        let (waited_ms, clocked_ms) = wait.over();
        let hsi16 = RCC.cfgr().read().sws() == Sw::HSI;
        let low_power_regulator = PWR.cr().read().lpsdsr() == Mode::LOW_POWER_MODE;
        let t0 = clock::now_ms();
        cortex_m::asm::delay(800_000 / 3); // 50 ms at 16 MHz (measured: 3 cycles a unit on this core)
        Note {
            waited_ms,
            clocked_ms,
            came,
            hsi16,
            low_power_regulator,
            work_ms: (clock::now_ms() - t0) as u32,
        }
    }

    fn ok(&self) -> bool {
        self.clocked_ms * 4 < self.waited_ms
            && self.came
            && self.hsi16
            && !self.low_power_regulator
            && (47..=53).contains(&self.work_ms)
    }
}

#[cfg(not(feature = "core-module-r1"))]
async fn run(b: Board) {
    let mut radio = Spirit1::new(
        b.radio_spi,
        b.radio_sck,
        b.radio_mosi,
        b.radio_miso,
        b.radio_cs,
        b.radio_sdn,
        b.radio_irq,
    );
    let _ = radio.exit_shutdown().await;
    // SAFETY: nobody else uses the SysTick (the time base is on TIM22).
    let mut syst = unsafe { cortex_m::Peripherals::steal() }.SYST;
    syst.set_clock_source(SystClkSource::Core);
    syst.set_reload(0x00FF_FFFF); // 1.05 s at 16 MHz to the wrap
    syst.clear_current();
    syst.enable_counter();
    let cfg = RfConfig {
        band: config::Band::DEFAULT,
        channel: 2,
    };
    if let Err(e) = config::apply(&mut radio, &cfg).await {
        error!(target: "stop", "RF config failed: {e}");
    }

    loop {
        info!(target: "stop", "asleep in STOP for a second, the console goes down");
        tower::console::flush().await;
        GPIOA.moder().modify(|w| w.set_moder(12, Moder::ANALOG)); // "unplugged"
        Timer::after_millis(500).await; // the console's debounce and teardown

        let mut timer = [Note::default(); ROUNDS];
        let mut irq = [Note::default(); ROUNDS];
        let (ms0, t0, stops0) = (clock::now_ms(), Instant::now(), executor::stops());
        for i in 0..ROUNDS {
            let wait = Wait::begin();
            Timer::after_millis(60).await;
            timer[i] = Note::take(wait, true);
            // The frame's end pulls nIRQ low: the wake is an EXTI edge, not the RTC.
            let wait = Wait::begin();
            let sent = radio.tx(&[0x5A; 60], false, Duration::from_millis(500)).await;
            irq[i] = Note::take(wait, sent.is_ok());
        }
        let (ms, ticks) = (clock::now_ms() - ms0, t0.elapsed().as_millis());
        let stops = executor::stops().wrapping_sub(stops0);

        GPIOA.moder().modify(|w| w.set_moder(12, Moder::INPUT)); // "plugged in"
        Timer::after_secs(4).await; // the console's look at the pin (every 3 s) and its debounce

        let mut ok = true;
        for (cause, notes) in [("timer", &timer), ("radio", &irq)] {
            for n in notes {
                ok &= n.ok();
                info!(target: "stop", "wake by {} after {} ms{}, the clock on for {}: {}, {} regulator, 50 ms of work in {} ms",
                    cause,
                    n.waited_ms,
                    if n.came { "" } else { " (timeout, the edge was lost)" },
                    n.clocked_ms,
                    if n.hsi16 { "HSI16" } else { "another clock" },
                    if n.low_power_regulator { "low-power" } else { "main" },
                    n.work_ms);
            }
        }
        ok &= ms.abs_diff(ticks) <= 5 && stops as usize >= 2 * ROUNDS;
        info!(target: "stop", "{} STOPs, time base: {} ms, the crystal: {} ms", stops, ticks, ms);
        if ok {
            info!(target: "stop", "every wake kept its event and ran at full speed, all checks PASS");
        } else {
            error!(target: "stop", "no STOP, or a wake that lost its event or ran on another clock, FAIL");
        }
        // The raw frames go out past the SDK's duty governor: this keeps them under 1 % (EN 300 220).
        Timer::after_secs(15).await;
    }
}

/// The rev 1.3 board has no `VBUS_SENSE` line to pull; it finds its host by a probe (`console::usb`).
#[cfg(feature = "core-module-r1")]
async fn run(_b: Board) {
    error!(target: "stop", "this test needs a Core Module r2");
}

app!(run);
