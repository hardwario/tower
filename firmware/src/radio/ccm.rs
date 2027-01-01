//! AES-128-CCM on the L0's AES engine: the construction (CBC-MAC and CTR, the nonce and tag sizes) is
//! [`tower_radio::ccm`], tested on the host against RFC 3610; this file plugs the engine ([`Aes`]) in as
//! its block cipher.

use super::aes::Aes;
use tower_radio::ccm::AesBlock;

pub use tower_radio::ccm::{NONCE_LEN, TAG_LEN};

/// AES-128-CCM over the hardware engine.
pub type Ccm = tower_radio::ccm::Ccm<HwAes>;

/// The L0's AES engine as an [`AesBlock`]. It loads a key only when the key changes: a seal or an open
/// is many blocks under one key.
#[derive(Default)]
pub struct HwAes {
    aes: Aes,
    loaded_key: Option<[u8; 16]>,
}

impl AesBlock for HwAes {
    fn encrypt_block(&mut self, key: &[u8; 16], block: &mut [u8; 16]) {
        if self.loaded_key.as_ref() != Some(key) {
            self.aes.set_key(key);
            self.loaded_key = Some(*key);
        }
        self.aes.encrypt_block(block);
    }
}
