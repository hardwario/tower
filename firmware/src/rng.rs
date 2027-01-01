//! Random numbers: the STM32's hardware generator ([`trng_fill`], for keys), and with a fallback for
//! everything that may do without ([`rand_u32`]).

use core::sync::atomic::Ordering::Relaxed;
use core::sync::atomic::{AtomicU8, AtomicU32};

use embassy_stm32::pac::rcc::vals::Clk48sel;
use embassy_stm32::pac::{RCC, RNG, SYSCFG};

/// Which entropy source served [`rand_u32`]; see [`rand_source`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RandSource {
    /// The STM32L0 hardware TRNG (conditioned analog noise).
    Trng,
    /// The non-cryptographic software fallback ([`rand_u32_sw`]); the TRNG failed to come up.
    Fallback,
}

impl RandSource {
    /// Short label (`system status` `rng:` line, the `addr=random` reply).
    pub fn as_str(self) -> &'static str {
        match self {
            RandSource::Trng => "TRNG",
            RandSource::Fallback => "SW fallback",
        }
    }
}

/// Source of the most recent draw ([`rand_u32`], or [`trng_fill`]'s TRNG attempt): 0 = none
/// yet, 1 = TRNG, 2 = fallback / TRNG unavailable.
static RAND_SOURCE: AtomicU8 = AtomicU8::new(0);

/// Which source the most recent [`rand_u32`] used, probing once (one discarded draw) if nothing
/// has drawn yet. Lets a bench check prove the TRNG actually runs (`system status` →
/// `rng: TRNG`) instead of silently living on the fallback.
pub fn rand_source() -> RandSource {
    if RAND_SOURCE.load(Relaxed) == 0 {
        let _ = rand_u32();
    }
    match RAND_SOURCE.load(Relaxed) {
        1 => RandSource::Trng,
        _ => RandSource::Fallback,
    }
}

/// A random `u32` from the STM32L0's hardware **TRNG** (analog-noise entropy source,
/// RM0367 §21), falling back to the non-cryptographic [`rand_u32_sw`] (with a one-time `warn!`
/// and [`rand_source`] reporting it) if the RNG can't be brought up, so the caller always gets a
/// usable non-zero value. No `.await` inside, so it runs to completion without another task
/// racing the RCC.
///
/// One-shot use only (minting a `system settings set addr=random`); the per-packet retransmit
/// backoff in the net layer stays on its own cheap software PRNG. Network addresses are not
/// secrets. Key material never comes from here: OTA pairing draws its X25519 ephemerals with
/// [`trng_fill`], which has no fallback.
pub fn rand_u32() -> u32 {
    match rand_u32_trng() {
        Some(x) => {
            RAND_SOURCE.store(1, Relaxed);
            x
        }
        None => {
            if RAND_SOURCE.load(Relaxed) != 2 {
                log::warn!(target: "rng", "TRNG unavailable, using the non-cryptographic fallback");
            }
            RAND_SOURCE.store(2, Relaxed);
            rand_u32_sw()
        }
    }
}

/// Fill `out` from the hardware **TRNG only** (key material: the OTA-pairing X25519
/// ephemerals). Never falls back to the software PRNG: `false` means the TRNG could not deliver
/// (HSI48 never started, a clock error, a stall, or a failed continuous test) and `out` must not
/// be used. Updates [`rand_source`]. Same bring-up / restore as [`rand_u32`] (see
/// `trng_words`), one bring-up for the whole buffer; no `.await` inside.
pub fn trng_fill(out: &mut [u8]) -> bool {
    let mut ok = true;
    for chunk in out.chunks_mut(16) {
        let mut w = [0u32; 4];
        let n = chunk.len().div_ceil(4);
        ok &= trng_words(&mut w[..n]);
        for (dst, word) in chunk.chunks_mut(4).zip(w) {
            dst.copy_from_slice(&word.to_le_bytes()[..dst.len()]);
        }
        w = [0; 4];
        core::hint::black_box(&w);
        if !ok {
            break;
        }
    }
    if !ok {
        out.fill(0);
    }
    RAND_SOURCE.store(if ok { 1 } else { 2 }, Relaxed);
    ok
}

/// One conditioned word from the hardware RNG (non-zero, for an address), or `None` if it can't
/// be brought up.
fn rand_u32_trng() -> Option<u32> {
    let mut w = [0u32];
    (trng_words(&mut w) && w[0] != 0).then_some(w[0])
}

/// Fill `out` with conditioned words from the hardware RNG; `false` if it can't be brought up
/// or a word fails the continuous test.
///
/// The L0's RNG is clocked from **HSI48**, and HSI48 only starts with the VREFINT reference routed
/// to it (`SYSCFG_CFGR3.ENREF_HSI48`, which needs the SYSCFG clock). On the rev 1.3 board
/// embassy's clock init has already done that (`init_hsi48`, for the USB console), on the r2 board
/// nothing has (see [`board::init`](crate::board::init)). So this function does the whole sequence itself,
/// and snapshots + **restores** everything it touches (the SYSCFG clock, the `CFGR3` reference bits, HSI48
/// on/off, the `CLK48SEL` mux, the RNG clock): forcing HSI48 off would fight embassy's clock state, and
/// leaving `EN_VREFINT` set would keep VREFINT on in STOP. After a STOP that VREFINT slept through
/// (`PWR_CR.ULP`, see [`executor`](crate::rt::executor)) it takes up to 3 ms to come back; the wait for
/// HSI48 below covers that.
///
/// **Continuous test** (the FIPS 140-2 style "stuck output" check): a word equal to the one before
/// it fails the whole draw. A healthy source repeats a 32-bit word with probability 2⁻³², and a
/// stuck one must never feed a key.
fn trng_words(out: &mut [u32]) -> bool {
    let syscfg_was_on = RCC.apb2enr().read().syscfgen();
    RCC.apb2enr().modify(|w| w.set_syscfgen(true));
    let cfgr3_was = SYSCFG.cfgr3().read();
    SYSCFG.cfgr3().modify(|w| {
        w.set_enref_hsi48(true);
        w.set_en_vrefint(true);
    });
    let hsi48_was_on = RCC.crrcr().read().hsi48on();
    let clk48_was = RCC.ccipr().read().clk48sel();
    RCC.crrcr().modify(|w| w.set_hsi48on(true));

    let mut ok = false;
    // Bounded wait for HSI48 (it also covers the VREFINT start-up when the reference was off).
    let mut spins = 0u32;
    let mut ready = true;
    while !RCC.crrcr().read().hsi48rdy() {
        spins += 1;
        if spins > 100_000 {
            ready = false;
            break;
        }
    }
    if ready {
        RCC.ccipr().modify(|w| w.set_clk48sel(Clk48sel::HSI48));
        RCC.ahbenr().modify(|w| w.set_rngen(true));
        RNG.cr().write(|w| w.set_rngen(true)); // rngen=1, ie=0, ced=0 (clock-check on)

        // Wait for each conditioned word. A seed error (SEIS) means "clear it, toss a word,
        // retry"; a clock error (CEIS), a stall or a repeated word gives up (→ `false`).
        let mut prev: Option<u32> = None;
        let mut filled = 0;
        'read: for _ in 0..64 + out.len() {
            spins = 0;
            loop {
                let sr = RNG.sr().read();
                if sr.ceis() {
                    break 'read;
                }
                if sr.seis() {
                    RNG.sr().modify(|w| w.set_seis(false));
                    let _ = RNG.dr().read();
                    prev = None; // the continuous test restarts after a reseed
                    break; // retry the outer loop
                }
                if sr.drdy() {
                    let w = RNG.dr().read();
                    if prev == Some(w) {
                        break 'read; // stuck output: fail the whole draw
                    }
                    prev = Some(w);
                    out[filled] = w;
                    filled += 1;
                    if filled == out.len() {
                        ok = true;
                        break 'read;
                    }
                    break; // next word
                }
                spins += 1;
                if spins > 100_000 {
                    break 'read;
                }
            }
        }
        RNG.cr().write(|w| w.set_rngen(false));
        RCC.ahbenr().modify(|w| w.set_rngen(false));
    }

    // Hand the clock tree back exactly as found (embassy's view of it stays true).
    RCC.ccipr().modify(|w| w.set_clk48sel(clk48_was));
    if !hsi48_was_on {
        RCC.crrcr().modify(|w| w.set_hsi48on(false));
    }
    SYSCFG.cfgr3().modify(|w| {
        w.set_enref_hsi48(cfgr3_was.enref_hsi48());
        w.set_en_vrefint(cfgr3_was.en_vrefint());
    });
    if !syscfg_was_on {
        RCC.apb2enr().modify(|w| w.set_syscfgen(false));
    }
    if !ok {
        out.fill(0);
    }
    ok
}

/// Software fallback for [`rand_u32`], **not cryptographic**. Mixes the chip UID, the
/// uptime tick, and a rolling internal state, then runs one xorshift step (host-tested in
/// [`tower_shell::xorshift32_nonzero`], which forces the seed non-zero). Used only if
/// the hardware TRNG is somehow unavailable (reported by [`rand_source`]); successive calls
/// (and different units) diverge.
fn rand_u32_sw() -> u32 {
    static STATE: AtomicU32 = AtomicU32::new(0);
    let seed =
        STATE.load(Relaxed) ^ crate::board::unique_id32() ^ (embassy_time::Instant::now().as_ticks() as u32);
    let x = tower_shell::xorshift32_nonzero(seed);
    STATE.store(x, Relaxed);
    x
}
