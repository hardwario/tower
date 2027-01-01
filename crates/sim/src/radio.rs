//! The firmware's frame format and SPIRIT1 registers, and AES in place of the module's engine: shared by
//! the boards and the world, which opens the frames it sees.

/// In place of `firmware/src/radio/aes.rs`: the same interface over a software AES-128.
pub mod aes {
    use std::cell::RefCell;

    use aes::Aes128;
    use aes::cipher::{BlockCipherEncrypt, KeyInit};

    thread_local! {
        static LOADED: RefCell<Vec<[u8; 16]>> = const { RefCell::new(Vec::new()) };
    }

    pub struct Aes {
        cipher: Aes128,
    }

    impl Default for Aes {
        fn default() -> Self {
            Self::new()
        }
    }

    impl Aes {
        pub fn new() -> Self {
            Self {
                cipher: Aes128::new(&[0; 16].into()),
            }
        }

        pub fn set_key(&mut self, key: &[u8; 16]) {
            self.cipher = Aes128::new(&(*key).into());
            LOADED.with_borrow_mut(|keys| {
                if !keys.contains(key) {
                    keys.push(*key);
                    crate::device::key_loaded(key);
                }
            });
        }

        pub fn encrypt_block(&mut self, block: &mut [u8; 16]) {
            let mut b = (*block).into();
            self.cipher.encrypt_block(&mut b);
            block.copy_from_slice(&b);
        }
    }
}

#[path = "../../../firmware/src/radio/ccm.rs"]
pub mod ccm;
#[path = "../../../firmware/src/radio/frame.rs"]
pub mod frame;
#[path = "../../../firmware/src/radio/regs.rs"]
pub mod regs;
