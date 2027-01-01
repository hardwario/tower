//! In place of `firmware/src/drivers/ws2812.rs`: no LED strip.

pub fn yield_to_nvm() {}

pub fn streaming() -> bool {
    false
}
