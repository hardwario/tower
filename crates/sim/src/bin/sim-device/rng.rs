//! In place of `firmware/src/rng.rs`: random numbers of the simulated world, the same ones in every run
//! of a seed.

use tower_sim::device;

pub struct RandSource;

impl RandSource {
    pub fn as_str(self) -> &'static str {
        "TRNG"
    }
}

pub fn rand_source() -> RandSource {
    RandSource
}

pub fn rand_u32() -> u32 {
    (device::random() as u32).max(1)
}

pub fn trng_fill(out: &mut [u8]) -> bool {
    for chunk in out.chunks_mut(8) {
        chunk.copy_from_slice(&device::random().to_le_bytes()[..chunk.len()]);
    }
    true
}
