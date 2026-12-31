//! edge_i2c_stuck: does the shared I²C bus come back when a part on it holds a line low?
//!
//! A slave that was cut off in the middle of a byte (a glitch on SCL, a connector pushed in while
//! the bus was busy) drives a 0 and waits for clocks that never come. Nothing can be sent then: the
//! blocking transfer waits for its timeout, and without a recovery every later one does, too, until
//! the next power cycle. The SDK ends a transfer after 25 ms and frees the bus before the next one
//! (`board::i2c_recover`).
//!
//! No wire needed: the test brings the Core Module's own thermometer into that state. It drives the
//! two pins by hand, addresses the TMP112 for a read and stops clocking at the first 0 the part
//! sends. Then it reads the thermometer as any app does and counts what that costs.
//!
//!   just run example edge_i2c_stuck
//!
//! Expected: 20 rounds, no read lost, and `all checks PASS`.

#![no_std]
#![no_main]

use embassy_stm32::pac;
use embassy_time::{Duration, Instant, Timer, block_for};
use log::{error, info};
use tower::tmp112::{self, Tmp112};
use tower::{app, board::Board, i2c::I2cBus};

const ROUNDS: u32 = 20;
/// PB10 and PB11.
const SCL: usize = 10;
const SDA: usize = 11;

/// Half a clock period, at about 50 kHz.
const HALF: Duration = Duration::from_micros(10);

/// Let a line go (high, by its pull-up), or hold it low.
fn line(pin: usize, high: bool) {
    pac::GPIOB.bsrr().write(|w| {
        if high {
            w.set_bs(pin, true);
        } else {
            w.set_br(pin, true);
        }
    });
    block_for(HALF);
}

fn sda() -> bool {
    pac::GPIOB.idr().read().idr(SDA) == pac::gpio::vals::Idr::HIGH
}

fn mode(mode: pac::gpio::vals::Moder) {
    critical_section::with(|_| {
        pac::GPIOB.moder().modify(|w| {
            w.set_moder(SCL, mode);
            w.set_moder(SDA, mode);
        });
    });
}

/// Address the TMP112 for a read and stop clocking while it drives a 0. Whether SDA is held low now.
/// The pins stay open-drain, as the I²C driver set them.
fn jam() -> bool {
    line(SCL, true);
    line(SDA, true);
    mode(pac::gpio::vals::Moder::OUTPUT);
    line(SDA, false); // START
    line(SCL, false);
    let address = tmp112::ADDR_VPLUS << 1 | 1;
    for bit in (0..8).rev() {
        line(SDA, address >> bit & 1 != 0);
        line(SCL, true);
        line(SCL, false);
    }
    // Its ACK, then the temperature, high byte first: a 0 comes with the first bits (below 64 °C).
    line(SDA, true);
    line(SCL, true);
    let acked = !sda();
    line(SCL, false);
    for _ in 0..8 {
        line(SCL, true);
        if !sda() {
            break;
        }
        line(SCL, false);
    }
    let held = acked && !sda();
    mode(pac::gpio::vals::Moder::ALTERNATE);
    held
}

async fn run(b: Board) {
    let bus = I2cBus::share(b.tmp112.release());
    let mut thermometer = Tmp112::new(bus, tmp112::ADDR_VPLUS);
    let mut worst = Duration::from_ticks(0);
    let (mut held, mut lost, mut failed) = (0, 0, 0);
    for round in 1..=ROUNDS {
        if thermometer.oneshot().await.is_err() {
            error!(target: "i2c", "round {round}: the thermometer does not answer before the test");
            failed += 1;
        }
        held += u32::from(jam());
        // As an app does it: a read that fails is an error, the next one is tried.
        let start = Instant::now();
        let mut tries = 1;
        while thermometer.oneshot().await.is_err() && tries < 4 {
            tries += 1;
        }
        let took = start.elapsed();
        worst = worst.max(took);
        lost += tries - 1;
        if tries > 1 {
            failed += 1;
        }
        info!(target: "i2c", "round {round}: read at try {tries}, after {} ms", took.as_millis());
        Timer::after_millis(20).await;
    }
    info!(
        target: "i2c",
        "{held} of {ROUNDS} rounds held SDA low; {lost} reads lost, {} ms at the longest",
        worst.as_millis()
    );
    if held == ROUNDS && failed == 0 {
        info!(target: "i2c", "the bus came back every time, all checks PASS");
    } else {
        error!(target: "i2c", "{failed} rounds with an error, {held} of {ROUNDS} held, FAIL");
    }
    loop {
        Timer::after_secs(60).await;
    }
}

app!(run);
