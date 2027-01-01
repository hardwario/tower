//! tower-radio (`crates/radio`): what a TOWER frame is on the air, hardware-free and `no_std`
//! (docs/firmware/radio.md): the frame's layout and its sealing ([`frame`]), the AES-CCM under it
//! ([`ccm`]) and the nonce that makes it safe ([`nonce`]), its airtime and the EU duty budget, the hop
//! permutation of US 915, and how a sender spreads its retries. It is not the SPIRIT1 radio driver:
//! that is the SDK's `tower::radio`, which re-exports these types.
//!
//! The regulatory arithmetic and the cryptographic construction are here, and not in the firmware, to be
//! tested on the host: the firmware is `no_std` for thumbv6m and has no libtest. So nothing here reads
//! a clock or touches hardware: the token bucket takes the elapsed time as an argument (the firmware's
//! `radio::duty` reads the clock for it), the CCM an [`AesBlock`](ccm::AesBlock).

#![no_std]

pub mod ccm;
pub mod frame;
pub mod nonce;

/// Nominal over-the-air bit rate.
pub const BITRATE: u32 = 19_200;
/// EU 1 % duty over a rolling hour → 36 000 ms of airtime budget.
pub const EU_CAP_MS: u32 = 36_000;
/// EU duty in parts-per-thousand (10‰ = 1 %).
pub const EU_PERMIL: u32 = 10;
/// FHSS per-channel airtime window (FCC §15.247 measures occupancy over 20 s).
pub const FHSS_WINDOW_MS: u32 = 20_000;

/// Time-on-air (ms) of a frame whose FIFO payload is `frame_len` bytes, including
/// the HW-generated preamble (4) + sync (4) + length (1) + CRC (2), see docs/firmware/radio.md. Rounded
/// up so the regulatory budget is never under-counted. `const` so radio timing constants can be
/// derived from it at compile time.
///
/// Total for ANY `frame_len`: the arithmetic is widened to `u64` and saturating, and a result
/// past `u32::MAX` ms clamps to `u32::MAX`. In `u32` a length past ~536 KB would overflow
/// the bit-time product (a panic with overflow checks, a wrap to a tiny airtime without them) and
/// one past `u32::MAX` would be truncated by the cast: both would UNDER-count, the one error this
/// budget must never make.
#[must_use]
pub const fn frame_toa_ms(frame_len: usize) -> u32 {
    let bytes = (frame_len as u64).saturating_add(4 + 4 + 1 + 2);
    let ms = bytes.saturating_mul(8 * 1000).div_ceil(BITRATE as u64);
    if ms > u32::MAX as u64 { u32::MAX } else { ms as u32 }
}

/// Token-bucket duty governor (pure core, no real-time dependency).
///
/// Refill is driven by [`refill_ms`](Self::refill_ms) (elapsed wall-clock passed in) rather
/// than reading a clock, so it is fully deterministic.
pub struct DutyGovernor {
    budget_ms: u32,
    cap_ms: u32,
    permil: u32,
    /// Sub-millisecond refill carry, in *permil-ms* (< 1000). Without it, `refill_ms` truncates
    /// `elapsed·permil/1000` to 0 for any call spaced < `1000/permil` ms apart (100 ms at 1 %)
    /// AND discards that elapsed time, so back-to-back `try_tx` calls refill nothing and starve
    /// TX once the bucket drains. Carrying the remainder makes many short intervals sum to the
    /// same refill as one long interval.
    residue: u32,
}

impl DutyGovernor {
    /// New governor, bucket full, with the given cap and duty (parts-per-thousand).
    pub fn new(cap_ms: u32, permil: u32) -> Self {
        Self {
            budget_ms: cap_ms,
            cap_ms,
            permil,
            residue: 0,
        }
    }

    /// EU governor (1 %, 36 s cap).
    pub fn eu() -> Self {
        Self::new(EU_CAP_MS, EU_PERMIL)
    }

    /// Remaining airtime budget (ms).
    #[must_use]
    pub fn budget_ms(&self) -> u32 {
        self.budget_ms
    }

    /// Add the airtime earned over `elapsed_ms` of wall-clock (capped). Accumulates the
    /// sub-millisecond remainder in `residue` so repeated short intervals sum
    /// exactly to the true refill instead of each truncating to zero (see the field docs).
    pub fn refill_ms(&mut self, elapsed_ms: u32) {
        let total = elapsed_ms
            .saturating_mul(self.permil)
            .saturating_add(self.residue);
        let refill = total / 1000;
        self.residue = total % 1000;
        self.budget_ms = self.budget_ms.saturating_add(refill).min(self.cap_ms);
    }

    /// Consume `toa_ms` if available; returns whether it was allowed.
    pub fn try_consume(&mut self, toa_ms: u32) -> bool {
        if self.budget_ms >= toa_ms {
            self.budget_ms -= toa_ms;
            true
        } else {
            false
        }
    }
}

/// Channel for slot index `i` (0..`N`) of a cycle under `seed`: a seeded Fisher-Yates
/// shuffle of `0..N` → a perfect permutation (every channel exactly once ⇒ equal use, by
/// construction), deterministic at both ends. `N` is the FHSS channel count (the firmware
/// instantiates it with `config::FHSS_N` = 80).
///
/// The permutation is **fixed across cycles**: it is seeded from `seed` alone, and the cycle
/// has no say in it. This is a §15.247 compliance requirement, not a stylistic
/// choice: a fresh per-cycle shuffle gives *no* minimum spacing across a cycle boundary,
/// so a channel could fall in the last slot of one cycle and the first slot of the next
/// (~300 ms apart) and thus be occupied twice inside a single 20 s averaging window,
/// exceeding the 0.4 s/20 s per-channel limit. With one fixed permutation every channel
/// recurs at the *same* slot offset each cycle, exactly one cycle
/// (`N · FHSS_SLOT_MS` = 24 s > 20 s) apart, so it is tuned at most once per window
/// by construction.
#[must_use]
pub fn hop_channel<const N: usize>(seed: u32, i: u8) -> u8 {
    let mut perm = [0u8; N];
    let mut k = 0usize;
    while k < N {
        perm[k] = k as u8;
        k += 1;
    }
    // xorshift32 seeded from `seed` ONLY (not the cycle): a single fixed permutation, so a
    // channel's successive visits are exactly one 24 s cycle apart (> the 20 s window).
    let mut x = seed;
    if x == 0 {
        x = 0xA5A5_A5A5;
    }
    let mut j = N - 1;
    while j >= 1 {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        let r = (x as usize) % (j + 1);
        perm.swap(j, r);
        j -= 1;
    }
    perm[i as usize]
}

/// How far apart a sender spreads the retries of a confirmed frame ([`retry_backoff_ms`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum RetrySpread {
    /// Room for others: many times the exchange, doubled once. A node's uplinks.
    #[default]
    Wide,
    /// Within 100 ms: for a peer that listens only a moment longer. A gateway's downlinks, sent
    /// into the ~1 s a sleeping node listens after its uplink; the gateway hears nobody while it
    /// waits, and it is the only one of its kind on the channel.
    Quick,
}

/// Exchanges a [`RetrySpread::Wide`] first retry is spread over; the later ones over twice that.
const RETRY_EXCHANGES: u32 = 8;

/// How long (ms) to wait before retry number `retry` (1 is the first) of a confirmed frame whose
/// exchange (the frame, the turnaround, the acknowledgement) takes `exchange_ms`; `rand` is any
/// uniform value.
///
/// Two nodes that send at the same moment (one event seen by both, a mains switch, a gateway that
/// came back) collide, both see no ACK, and both try again. The second try gets through only if
/// they now start at least an exchange apart, so what matters is the spread *in exchanges*, not
/// in milliseconds. A flat 0 to 100 ms, one or two exchanges, let them collide again most of the
/// time: in the model of the tests below only two of five such frames arrived in three tries, with
/// the spread here more than nineteen of twenty. The wait has no lower bound of its own, because
/// it starts only when the ACK window has closed (200 ms).
#[must_use]
pub const fn retry_backoff_ms(spread: RetrySpread, exchange_ms: u32, retry: u8, rand: u32) -> u32 {
    let range = match spread {
        RetrySpread::Quick => 100,
        RetrySpread::Wide => {
            let first = exchange_ms.saturating_mul(RETRY_EXCHANGES);
            if retry <= 1 {
                first
            } else {
                first.saturating_mul(2)
            }
        }
    };
    if range == 0 { 0 } else { rand % range }
}

/// The seed of a node's backoff randomness: different for every address, and for every start of
/// the same node (its counter watermark `start` moves with each), so that two nodes switched on
/// together do not repeat the draw that made them collide the last time. Not secret, never zero
/// (a zero state would stay zero in a xorshift).
#[must_use]
pub const fn backoff_seed(addr: u32, start: u32) -> u32 {
    // Odd, so the product differs for every address.
    let s = addr.wrapping_mul(0x9E37_79B1) ^ start.rotate_left(16);
    if s == 0 { 1 } else { s }
}

#[cfg(test)]
mod tests;
