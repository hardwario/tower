//! The SDK's `tower::drivers`: the chips a simulated board has.

pub mod atsha204a;
pub mod ws2812;

#[path = "../../../../../../firmware/src/drivers/lis2dh12.rs"]
#[allow(dead_code, unused_imports)]
pub mod lis2dh12;
#[path = "../../../../../../firmware/src/drivers/tmp112.rs"]
#[allow(dead_code, unused_imports)]
pub mod tmp112;
