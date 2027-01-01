//! The Core Module's ATSHA204A crypto chip, which the SDK only ever puts back to sleep: it shares the
//! I²C2 bus with the sensors, and any traffic there can wake it.

use core::sync::atomic::AtomicBool;
use core::sync::atomic::Ordering::Relaxed;

use embassy_time::Duration;
use embedded_hal::i2c::{ErrorType, I2c, Operation};

/// Its address. Word address `0x01` is Sleep.
const ADDR: u8 = 0x64;

/// Put the on-board **ATSHA204A** crypto (I²C 0x64) back to Sleep (word address `0x01`,
/// idle ~30 nA). Awake it draws far more (up to ~200 µA idle), enough to dwarf the µA
/// STOP-mode floor. **Assume any I²C transaction on the shared bus can wake it**, so it
/// must be re-slept after *every* other transaction; the [`Guard`] bus wrapper does
/// this automatically, so most code never calls this directly. NACK handling (incl. the
/// just-woken case) is [`sleep_retry`]'s.
///
/// Also **learns whether the chip is fitted**: [`Board::take`](crate::board::Board::take) calls this right
/// after bus traffic that is guaranteed to wake a fitted ATSHA (the TMP112 pointer write holds SDA low ~80
/// µs), so a Sleep that is NACKed even after the wake delay means "no ATSHA on this board variant", and the
/// [`Guard`] then skips the delayed retry (and its ~3 ms busy-wait).
pub fn sleep<B: I2c>(i2c: &mut B) {
    let acked = sleep_retry(i2c, true);
    FITTED.store(acked, Relaxed);
}

/// Whether an ATSHA204A answered the last explicit [`sleep`] (boot); `true` until then,
/// so an unknown board errs on the side of the retry.
static FITTED: AtomicBool = AtomicBool::new(true);

/// ATSHA204A wake-to-command delay (datasheet t_WHI = 2.5 ms) plus margin.
pub(crate) const WAKE_DELAY: Duration = Duration::from_millis(3);

/// Whether the board has an ATSHA204A (as learned at boot by [`sleep`]).
pub(crate) fn fitted() -> bool {
    FITTED.load(Relaxed)
}

/// One ATSHA204A Sleep attempt, no retry: whether it was ACKed. The shared bus
/// ([`I2cBus::rest`](crate::i2c::I2cBus::rest)) waits out the wake delay asynchronously between
/// two of these instead of the [`Guard`]'s busy-wait.
pub(crate) fn sleep_once<B: I2c>(bus: &mut B) -> bool {
    bus.write(ADDR, &[0x01]).is_ok()
}

/// Send the ATSHA204A Sleep command, retrying **once after ~3 ms** if it is NACKed.
///
/// Why the retry: the ATSHA wakes on SDA held low for ≥ 60 µs (t_WLO), and ordinary traffic
/// does that. At 100 kHz a `0x00` byte plus its ACK holds SDA low ~90 µs (the TMP112's pointer
/// `0x00` before every temperature read, the boot LIS2DH12 `CTRL_REG1 = 0x00` write). A chip just
/// woken that way ignores the bus for t_WHI = 2.5 ms, so a Sleep sent ~100 µs later is NACKed
/// (indistinguishable from "already asleep"), and the chip idles awake until its own ~1.3 s
/// watchdog (I_IDLE is hundreds of µA: at 1 read/min that is ~4 µA average, the whole 5.1 µA STOP
/// floor again). Retrying after t_WHI lands the Sleep on a listening chip.
///
/// Cost: a ~3 ms busy-wait after every NACKed attempt, i.e. after most guarded transactions, since
/// an asleep chip NACKs too (a NACKed address phase never wakes it: the address byte `0xC8` has
/// no long zero run and no data byte follows). Boards without the chip skip it (`retry = false`,
/// see [`sleep`]). Returns whether either attempt was ACKed (= a chip is fitted).
/// **Needs a PPK2 trace to confirm** the wake + recovered µA on hardware (bench TODO).
fn sleep_retry<B: I2c>(bus: &mut B, retry: bool) -> bool {
    use embedded_hal::i2c::{Error as _, ErrorKind};
    match bus.write(ADDR, &[0x01]) {
        Ok(()) => true,
        Err(e) if retry && matches!(e.kind(), ErrorKind::NoAcknowledge(_)) => {
            embassy_time::block_for(WAKE_DELAY);
            bus.write(ADDR, &[0x01]).is_ok()
        }
        Err(_) => false,
    }
}

/// I²C bus wrapper that re-sleeps the on-board **ATSHA204A** (0x64) after **every**
/// transaction to another device. The ATSHA shares the I²C2 bus and, conservatively,
/// *any* traffic can wake it into ~200 µA idle (its watchdog only auto-sleeps it ~1.3 s
/// after a wake), which would dwarf the µA STOP-mode floor. Wrapping the bus makes the
/// "re-sleep after each transaction" policy automatic, so the sensor drivers and apps
/// can't forget it. Transactions addressed to the ATSHA itself are passed through
/// untouched, so a deliberate crypto sequence still manages its own wake/sleep. The
/// re-sleep retries once after the chip's wake delay ([`sleep_retry`]), adding a
/// ~3 ms busy-wait to each guarded transaction on boards where the chip is fitted.
///
/// It implements [`embedded_hal::i2c::I2c`], so it drops in wherever a raw bus went.
pub struct Guard<T> {
    inner: T,
}

impl<T> Guard<T> {
    /// Wrap `inner` so every non-ATSHA transaction is followed by an ATSHA sleep.
    pub fn new(inner: T) -> Self {
        Self { inner }
    }

    /// The raw (unguarded) bus, borrowed: traffic through it does not re-sleep the ATSHA.
    pub(crate) fn inner_mut(&mut self) -> &mut T {
        &mut self.inner
    }
}

impl<T: ErrorType> ErrorType for Guard<T> {
    type Error = T::Error;
}

impl<T: I2c> I2c for Guard<T> {
    fn transaction(&mut self, address: u8, operations: &mut [Operation<'_>]) -> Result<(), Self::Error> {
        crate::board::i2c_recover();
        let r = self.inner.transaction(address, operations);
        // Re-sleep the ATSHA after traffic to any *other* device. Issued on `inner`
        // directly (never recurses through the guard); a NACK gets one delayed retry (the chip
        // may have just been woken by this very transaction), then is ignored.
        if address != ADDR {
            let fitted = FITTED.load(Relaxed);
            let _ = sleep_retry(&mut self.inner, fitted);
        }
        r
    }
}
